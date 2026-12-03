// SPDX-License-Identifier: GPL-3.0-only
//! Unified SexOS Design System tokens and WCAG 2.1 contrast verifier.
//!
//! Provides semantic color roles, spacing, corner radii, elevation shadows, and a
//! typographic ramp for 5 curated built-in [`ThemePreset`]s:
//! - [`ThemePreset::Noir`] — deep OLED charcoal with SexOS rose accent
//! - [`ThemePreset::Obsidian`] — slate graphite dark theme with electric indigo accent
//! - [`ThemePreset::LinenLight`] — warm paper light theme with deep cobalt accent
//! - [`ThemePreset::HighContrast`] — pure black/white WCAG AAA (>= 7.0:1) accessibility theme
//! - [`ThemePreset::SunsetWarm`] — warm dusk espresso theme with amber-coral accent
//!
//! Every preset is verified against WCAG 2.1 relative luminance and contrast ratio rules
//! (`>= 4.5:1` AA across all 5 presets, and `>= 7.0:1` AAA for [`ThemePreset::HighContrast`]).

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec::Vec;

use crate::theme::Color;

/// WCAG 2.1 Level AA minimum contrast ratio for normal-sized text.
pub const WCAG_AA_NORMAL_TEXT: f32 = 4.5;
/// WCAG 2.1 Level AA minimum contrast ratio for large text (>= 18pt / 14pt bold) and UI graphics.
pub const WCAG_AA_LARGE_TEXT: f32 = 3.0;
/// WCAG 2.1 Level AAA minimum contrast ratio for normal-sized text.
pub const WCAG_AAA_NORMAL_TEXT: f32 = 7.0;
/// WCAG 2.1 Level AAA minimum contrast ratio for large text.
pub const WCAG_AAA_LARGE_TEXT: f32 = 4.5;

/// Built-in SexOS Design System theme presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemePreset {
    /// Deep OLED-friendly charcoal with SexOS rose accent.
    Noir,
    /// Cool dark slate graphite with electric indigo accent.
    Obsidian,
    /// Warm crisp linen light theme with deep cobalt accent.
    LinenLight,
    /// Pure black & white maximum-legibility theme meeting WCAG AAA (>= 7.0:1).
    HighContrast,
    /// Warm dusk espresso theme with amber-coral accent.
    SunsetWarm,
}

impl ThemePreset {
    /// All 5 built-in SexOS Design System presets.
    pub const ALL: &'static [ThemePreset] = &[
        ThemePreset::Noir,
        ThemePreset::Obsidian,
        ThemePreset::LinenLight,
        ThemePreset::HighContrast,
        ThemePreset::SunsetWarm,
    ];

    /// Canonical lowercase slug for configuration files and CLI flags.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Noir => "noir",
            Self::Obsidian => "obsidian",
            Self::LinenLight => "linen-light",
            Self::HighContrast => "high-contrast",
            Self::SunsetWarm => "sunset-warm",
        }
    }

    /// Human-readable display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Noir => "Noir",
            Self::Obsidian => "Obsidian",
            Self::LinenLight => "Linen Light",
            Self::HighContrast => "High Contrast",
            Self::SunsetWarm => "Sunset Warm",
        }
    }

    /// Parses a preset name (case-insensitive; ignores hyphens, underscores, and spaces).
    pub fn from_name(name: &str) -> Option<Self> {
        let mut norm = String::with_capacity(name.len());
        for c in name.trim().chars() {
            if c.is_ascii_alphanumeric() {
                norm.push(c.to_ascii_lowercase());
            }
        }
        match norm.as_str() {
            "noir" => Some(Self::Noir),
            "obsidian" => Some(Self::Obsidian),
            "linenlight" | "linen" | "light" => Some(Self::LinenLight),
            "highcontrast" | "hc" | "aaa" => Some(Self::HighContrast),
            "sunsetwarm" | "sunset" | "warm" => Some(Self::SunsetWarm),
            _ => None,
        }
    }

    /// Returns `true` for dark-background themes.
    pub const fn is_dark(self) -> bool {
        !matches!(self, Self::LinenLight)
    }

    /// Returns `true` for [`ThemePreset::HighContrast`].
    pub const fn is_high_contrast(self) -> bool {
        matches!(self, Self::HighContrast)
    }

    /// Builds the complete [`DesignTokens`] bundle for this preset.
    pub fn tokens(self) -> DesignTokens {
        DesignTokens::from_preset(self)
    }
}

/// Semantic color roles for surfaces, typography, accents, borders, and feedback states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorTokens {
    // Surfaces
    /// Root window / desktop canvas background.
    pub bg_canvas: Color,
    /// Primary container surface (cards, panels, sidebars).
    pub bg_surface: Color,
    /// Elevated overlay surface (dialogs, popovers, command bar).
    pub bg_elevated: Color,
    /// Subtle hover / grouped container background.
    pub bg_subtle: Color,
    /// Editable field / input background.
    pub bg_field: Color,

    // Typography
    /// Primary body and heading text.
    pub text_primary: Color,
    /// Secondary labels and supporting copy.
    pub text_secondary: Color,
    /// Muted captions, timestamps, and metadata (still meets AA >= 4.5:1).
    pub text_muted: Color,
    /// Inverse text for contrasting badges or inverted surfaces.
    pub text_inverse: Color,

    // Accent & interaction
    /// Primary interactive accent fill.
    pub accent_primary: Color,
    /// Hover state for primary accent.
    pub accent_hover: Color,
    /// Pressed / active state for primary accent.
    pub accent_active: Color,
    /// Foreground text/icon color rendered on top of `accent_*` fills.
    pub on_accent: Color,
    /// Keyboard focus ring stroke color.
    pub focus_ring: Color,
    /// Text selection highlight fill.
    pub selection_bg: Color,

    // Borders
    /// Hairline dividers and subtle separators.
    pub border_subtle: Color,
    /// Standard control and card outlines.
    pub border_default: Color,
    /// Emphasized active/focused control borders.
    pub border_strong: Color,

    // Semantic status roles
    /// Positive / success badge or banner fill.
    pub status_success: Color,
    /// Foreground text/icon color on `status_success`.
    pub on_success: Color,
    /// Warning / caution badge or banner fill.
    pub status_warning: Color,
    /// Foreground text/icon color on `status_warning`.
    pub on_warning: Color,
    /// Error / destructive action fill.
    pub status_danger: Color,
    /// Foreground text/icon color on `status_danger`.
    pub on_danger: Color,
    /// Informational notice fill.
    pub status_info: Color,
    /// Foreground text/icon color on `status_info`.
    pub on_info: Color,
}

impl ColorTokens {
    /// Returns the curated [`ColorTokens`] for `preset`.
    pub const fn for_preset(preset: ThemePreset) -> Self {
        match preset {
            ThemePreset::Noir => Self::noir(),
            ThemePreset::Obsidian => Self::obsidian(),
            ThemePreset::LinenLight => Self::linen_light(),
            ThemePreset::HighContrast => Self::high_contrast(),
            ThemePreset::SunsetWarm => Self::sunset_warm(),
        }
    }

    const fn noir() -> Self {
        Self {
            bg_canvas: Color::hex(0x0B0C10),
            bg_surface: Color::hex(0x13151C),
            bg_elevated: Color::hex(0x1C1F29),
            bg_subtle: Color::hex(0x171A23),
            bg_field: Color::hex(0x0F1117),

            text_primary: Color::hex(0xF5F7FA),
            text_secondary: Color::hex(0xC6CBD6),
            text_muted: Color::hex(0x9BA2B2),
            text_inverse: Color::hex(0x0B0C10),

            accent_primary: Color::hex(0xF05288),
            accent_hover: Color::hex(0xF7729F),
            accent_active: Color::hex(0xE03E75),
            on_accent: Color::hex(0x0B0C10),
            focus_ring: Color::hex(0xFF7AA8),
            selection_bg: Color::hex(0x4A1D33),

            border_subtle: Color::hex(0x232735),
            border_default: Color::hex(0x343A4E),
            border_strong: Color::hex(0x555E7A),

            status_success: Color::hex(0x34D399),
            on_success: Color::hex(0x052016),
            status_warning: Color::hex(0xFBBF24),
            on_warning: Color::hex(0x1F1502),
            status_danger: Color::hex(0xF87171),
            on_danger: Color::hex(0x1F0707),
            status_info: Color::hex(0x60A5FA),
            on_info: Color::hex(0x06162E),
        }
    }

    const fn obsidian() -> Self {
        Self {
            bg_canvas: Color::hex(0x101319),
            bg_surface: Color::hex(0x181C24),
            bg_elevated: Color::hex(0x222733),
            bg_subtle: Color::hex(0x1D222D),
            bg_field: Color::hex(0x13171F),

            text_primary: Color::hex(0xEEF2F7),
            text_secondary: Color::hex(0xC2CAD8),
            text_muted: Color::hex(0x9EA8BA),
            text_inverse: Color::hex(0x101319),

            accent_primary: Color::hex(0x818CF8),
            accent_hover: Color::hex(0x9BA4FA),
            accent_active: Color::hex(0x6E7AF2),
            on_accent: Color::hex(0x0D1024),
            focus_ring: Color::hex(0xA5B4FC),
            selection_bg: Color::hex(0x2B3158),

            border_subtle: Color::hex(0x262C3A),
            border_default: Color::hex(0x384154),
            border_strong: Color::hex(0x586582),

            status_success: Color::hex(0x4ADE80),
            on_success: Color::hex(0x062111),
            status_warning: Color::hex(0xFACC15),
            on_warning: Color::hex(0x1C1502),
            status_danger: Color::hex(0xFB7185),
            on_danger: Color::hex(0x24060B),
            status_info: Color::hex(0x38BDF8),
            on_info: Color::hex(0x041A29),
        }
    }

    const fn linen_light() -> Self {
        Self {
            bg_canvas: Color::hex(0xFAF8F5),
            bg_surface: Color::hex(0xFFFFFF),
            bg_elevated: Color::hex(0xF3EFE9),
            bg_subtle: Color::hex(0xEFEAE2),
            bg_field: Color::hex(0xFFFFFF),

            text_primary: Color::hex(0x1A1816),
            text_secondary: Color::hex(0x423E3A),
            text_muted: Color::hex(0x5B5650),
            text_inverse: Color::hex(0xFFFFFF),

            accent_primary: Color::hex(0x1D4ED8),
            accent_hover: Color::hex(0x1E40AF),
            accent_active: Color::hex(0x1E3A8A),
            on_accent: Color::hex(0xFFFFFF),
            focus_ring: Color::hex(0x1D4ED8),
            selection_bg: Color::hex(0xDBEAFE),

            border_subtle: Color::hex(0xE5DFD6),
            border_default: Color::hex(0xC9C0B4),
            border_strong: Color::hex(0x8C8275),

            status_success: Color::hex(0x15803D),
            on_success: Color::hex(0xFFFFFF),
            status_warning: Color::hex(0x9A3412),
            on_warning: Color::hex(0xFFFFFF),
            status_danger: Color::hex(0xB91C1C),
            on_danger: Color::hex(0xFFFFFF),
            status_info: Color::hex(0x0369A1),
            on_info: Color::hex(0xFFFFFF),
        }
    }

    const fn high_contrast() -> Self {
        Self {
            bg_canvas: Color::hex(0x000000),
            bg_surface: Color::hex(0x0A0A0A),
            bg_elevated: Color::hex(0x141414),
            bg_subtle: Color::hex(0x111111),
            bg_field: Color::hex(0x000000),

            text_primary: Color::hex(0xFFFFFF),
            text_secondary: Color::hex(0xF0F0F0),
            text_muted: Color::hex(0xD4D4D4),
            text_inverse: Color::hex(0x000000),

            accent_primary: Color::hex(0xFFE600),
            accent_hover: Color::hex(0xFFF04D),
            accent_active: Color::hex(0xFFD000),
            on_accent: Color::hex(0x000000),
            focus_ring: Color::hex(0xFFE600),
            selection_bg: Color::hex(0x1E3A8A),

            border_subtle: Color::hex(0x737373),
            border_default: Color::hex(0xB8B8B8),
            border_strong: Color::hex(0xFFFFFF),

            status_success: Color::hex(0x6EE7B7),
            on_success: Color::hex(0x000000),
            status_warning: Color::hex(0xFDE047),
            on_warning: Color::hex(0x000000),
            status_danger: Color::hex(0xFCA5A5),
            on_danger: Color::hex(0x000000),
            status_info: Color::hex(0x93C5FD),
            on_info: Color::hex(0x000000),
        }
    }

    const fn sunset_warm() -> Self {
        Self {
            bg_canvas: Color::hex(0x171114),
            bg_surface: Color::hex(0x21191E),
            bg_elevated: Color::hex(0x2B2127),
            bg_subtle: Color::hex(0x261D22),
            bg_field: Color::hex(0x1B1418),

            text_primary: Color::hex(0xFDF4EC),
            text_secondary: Color::hex(0xDBC9BD),
            text_muted: Color::hex(0xB6A196),
            text_inverse: Color::hex(0x171114),

            accent_primary: Color::hex(0xFB923C),
            accent_hover: Color::hex(0xFDBA74),
            accent_active: Color::hex(0xF97316),
            on_accent: Color::hex(0x1A0C04),
            focus_ring: Color::hex(0xFDBA74),
            selection_bg: Color::hex(0x4D2A1A),

            border_subtle: Color::hex(0x362930),
            border_default: Color::hex(0x4D3C45),
            border_strong: Color::hex(0x755D69),

            status_success: Color::hex(0x4ADE80),
            on_success: Color::hex(0x072110),
            status_warning: Color::hex(0xFCD34D),
            on_warning: Color::hex(0x1F1502),
            status_danger: Color::hex(0xFB7185),
            on_danger: Color::hex(0x24060B),
            status_info: Color::hex(0x7DD3FC),
            on_info: Color::hex(0x061B29),
        }
    }
}

/// Spatial rhythm scale in logical pixels (4px base grid).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpacingScale {
    pub none: f32,
    pub xxs: f32,
    pub xs: f32,
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub xl: f32,
    pub xxl: f32,
    pub xxxl: f32,
}

impl SpacingScale {
    /// Standard 4px-grid spacing scale.
    pub const DEFAULT: Self = Self {
        none: 0.0,
        xxs: 2.0,
        xs: 4.0,
        sm: 8.0,
        md: 12.0,
        lg: 16.0,
        xl: 24.0,
        xxl: 32.0,
        xxxl: 48.0,
    };

    /// Returns a copy scaled by `factor` (clamped to `[0.5, 4.0]`).
    pub fn scaled(self, factor: f32) -> Self {
        let s = if factor.is_finite() {
            factor.clamp(0.5, 4.0)
        } else {
            1.0
        };
        Self {
            none: self.none * s,
            xxs: self.xxs * s,
            xs: self.xs * s,
            sm: self.sm * s,
            md: self.md * s,
            lg: self.lg * s,
            xl: self.xl * s,
            xxl: self.xxl * s,
            xxxl: self.xxxl * s,
        }
    }
}

impl Default for SpacingScale {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Corner radius scale in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadiusScale {
    pub none: f32,
    pub xs: f32,
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub xl: f32,
    pub pill: f32,
}

impl RadiusScale {
    /// Standard SexOS corner radius scale.
    pub const DEFAULT: Self = Self {
        none: 0.0,
        xs: 2.0,
        sm: 4.0,
        md: 8.0,
        lg: 12.0,
        xl: 16.0,
        pill: 9999.0,
    };

    /// Returns a copy scaled by `factor` (preserving `pill`).
    pub fn scaled(self, factor: f32) -> Self {
        let s = if factor.is_finite() {
            factor.clamp(0.5, 4.0)
        } else {
            1.0
        };
        Self {
            none: self.none * s,
            xs: self.xs * s,
            sm: self.sm * s,
            md: self.md * s,
            lg: self.lg * s,
            xl: self.xl * s,
            pill: self.pill,
        }
    }
}

impl Default for RadiusScale {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Single drop-shadow specification for an elevation layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowSpec {
    pub offset_y: f32,
    pub blur_radius: f32,
    pub spread: f32,
    pub color: Color,
}

impl ShadowSpec {
    pub const NONE: Self = Self {
        offset_y: 0.0,
        blur_radius: 0.0,
        spread: 0.0,
        color: Color::TRANSPARENT,
    };

    pub const fn new(offset_y: f32, blur_radius: f32, spread: f32, color: Color) -> Self {
        Self {
            offset_y,
            blur_radius,
            spread,
            color,
        }
    }
}

/// Five-tier elevation shadow system (canvas -> card -> popover -> modal -> floating toast).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ElevationTokens {
    pub level0: ShadowSpec,
    pub level1: ShadowSpec,
    pub level2: ShadowSpec,
    pub level3: ShadowSpec,
    pub level4: ShadowSpec,
}

impl ElevationTokens {
    /// Elevation shadows tuned for dark themes.
    pub const fn dark() -> Self {
        Self {
            level0: ShadowSpec::NONE,
            level1: ShadowSpec::new(1.0, 3.0, 0.0, Color(0x5500_0000)),
            level2: ShadowSpec::new(4.0, 12.0, 0.0, Color(0x7700_0000)),
            level3: ShadowSpec::new(12.0, 28.0, -2.0, Color(0x9900_0000)),
            level4: ShadowSpec::new(20.0, 44.0, -4.0, Color(0xBB00_0000)),
        }
    }

    /// Elevation shadows tuned for light themes.
    pub const fn light() -> Self {
        Self {
            level0: ShadowSpec::NONE,
            level1: ShadowSpec::new(1.0, 2.0, 0.0, Color(0x1600_0000)),
            level2: ShadowSpec::new(4.0, 10.0, -1.0, Color(0x2200_0000)),
            level3: ShadowSpec::new(10.0, 24.0, -2.0, Color(0x2E00_0000)),
            level4: ShadowSpec::new(18.0, 38.0, -4.0, Color(0x3B00_0000)),
        }
    }

    /// Flat elevation for HighContrast (relies on crisp high-contrast borders instead of blur).
    pub const fn high_contrast() -> Self {
        Self {
            level0: ShadowSpec::NONE,
            level1: ShadowSpec::NONE,
            level2: ShadowSpec::NONE,
            level3: ShadowSpec::NONE,
            level4: ShadowSpec::NONE,
        }
    }
}

/// Metrics for a single typographic role.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeStyle {
    pub size: f32,
    pub line_height: f32,
    pub weight: u16,
    pub letter_spacing: f32,
}

impl TypeStyle {
    pub const fn new(size: f32, line_height: f32, weight: u16, letter_spacing: f32) -> Self {
        Self {
            size,
            line_height,
            weight,
            letter_spacing,
        }
    }

    pub fn scaled(self, factor: f32) -> Self {
        let s = if factor.is_finite() {
            factor.clamp(0.5, 4.0)
        } else {
            1.0
        };
        Self {
            size: self.size * s,
            line_height: self.line_height * s,
            weight: self.weight,
            letter_spacing: self.letter_spacing * s,
        }
    }
}

/// Complete semantic typographic ramp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeRamp {
    pub display: TypeStyle,
    pub title_lg: TypeStyle,
    pub title: TypeStyle,
    pub heading: TypeStyle,
    pub body: TypeStyle,
    pub body_sm: TypeStyle,
    pub caption: TypeStyle,
    pub code: TypeStyle,
}

impl TypeRamp {
    /// Default SexOS type ramp (14px base body size).
    pub const DEFAULT: Self = Self {
        display: TypeStyle::new(32.0, 40.0, 700, -0.5),
        title_lg: TypeStyle::new(24.0, 32.0, 650, -0.3),
        title: TypeStyle::new(18.0, 26.0, 600, -0.15),
        heading: TypeStyle::new(15.0, 22.0, 600, 0.0),
        body: TypeStyle::new(14.0, 20.0, 400, 0.0),
        body_sm: TypeStyle::new(12.5, 18.0, 400, 0.0),
        caption: TypeStyle::new(11.0, 16.0, 500, 0.15),
        code: TypeStyle::new(13.0, 19.0, 400, 0.0),
    };

    /// Returns a copy of the type ramp scaled by `factor`.
    pub fn scaled(self, factor: f32) -> Self {
        Self {
            display: self.display.scaled(factor),
            title_lg: self.title_lg.scaled(factor),
            title: self.title.scaled(factor),
            heading: self.heading.scaled(factor),
            body: self.body.scaled(factor),
            body_sm: self.body_sm.scaled(factor),
            caption: self.caption.scaled(factor),
            code: self.code.scaled(factor),
        }
    }
}

impl Default for TypeRamp {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A single contrast check failure reported by [`DesignTokens::contrast_failures`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContrastFailure {
    pub pair: &'static str,
    pub ratio: f32,
    pub required: f32,
}

/// Complete SexOS Design System token bundle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesignTokens {
    pub preset: ThemePreset,
    pub colors: ColorTokens,
    pub spacing: SpacingScale,
    pub radii: RadiusScale,
    pub elevation: ElevationTokens,
    pub typography: TypeRamp,
    /// Stroke width of the animated keyboard focus ring in logical pixels.
    pub focus_ring_width: f32,
    /// Outward offset of the focus ring from the focused widget's bounds.
    pub focus_ring_offset: f32,
}

impl DesignTokens {
    /// Constructs the full design token set for `preset`.
    pub const fn from_preset(preset: ThemePreset) -> Self {
        let elevation = match preset {
            ThemePreset::LinenLight => ElevationTokens::light(),
            ThemePreset::HighContrast => ElevationTokens::high_contrast(),
            ThemePreset::Noir | ThemePreset::Obsidian | ThemePreset::SunsetWarm => {
                ElevationTokens::dark()
            }
        };
        let focus_ring_width = match preset {
            ThemePreset::HighContrast => 3.0,
            _ => 2.0,
        };
        Self {
            preset,
            colors: ColorTokens::for_preset(preset),
            spacing: SpacingScale::DEFAULT,
            radii: RadiusScale::DEFAULT,
            elevation,
            typography: TypeRamp::DEFAULT,
            focus_ring_width,
            focus_ring_offset: 2.0,
        }
    }

    /// Returns a scaled copy of the tokens (e.g. for 1.25x or 1.5x user font/UI scaling).
    pub fn scaled(self, factor: f32) -> Self {
        let s = if factor.is_finite() {
            factor.clamp(0.5, 4.0)
        } else {
            1.0
        };
        Self {
            preset: self.preset,
            colors: self.colors,
            spacing: self.spacing.scaled(s),
            radii: self.radii.scaled(s),
            elevation: self.elevation,
            typography: self.typography.scaled(s),
            focus_ring_width: self.focus_ring_width * s,
            focus_ring_offset: self.focus_ring_offset * s,
        }
    }

    /// Audits all semantic foreground/background color pairs against `min_ratio` and
    /// returns any pairs that fall short.
    pub fn contrast_failures(&self, min_ratio: f32) -> Vec<ContrastFailure> {
        let c = &self.colors;
        let pairs: [(&'static str, Color, Color); 22] = [
            ("text_primary / bg_canvas", c.text_primary, c.bg_canvas),
            ("text_primary / bg_surface", c.text_primary, c.bg_surface),
            ("text_primary / bg_elevated", c.text_primary, c.bg_elevated),
            ("text_primary / bg_subtle", c.text_primary, c.bg_subtle),
            ("text_primary / bg_field", c.text_primary, c.bg_field),
            ("text_secondary / bg_canvas", c.text_secondary, c.bg_canvas),
            ("text_secondary / bg_surface", c.text_secondary, c.bg_surface),
            ("text_secondary / bg_elevated", c.text_secondary, c.bg_elevated),
            ("text_secondary / bg_field", c.text_secondary, c.bg_field),
            ("text_muted / bg_canvas", c.text_muted, c.bg_canvas),
            ("text_muted / bg_surface", c.text_muted, c.bg_surface),
            ("text_muted / bg_elevated", c.text_muted, c.bg_elevated),
            ("on_accent / accent_primary", c.on_accent, c.accent_primary),
            ("on_accent / accent_hover", c.on_accent, c.accent_hover),
            ("on_accent / accent_active", c.on_accent, c.accent_active),
            ("on_success / status_success", c.on_success, c.status_success),
            ("on_warning / status_warning", c.on_warning, c.status_warning),
            ("on_danger / status_danger", c.on_danger, c.status_danger),
            ("on_info / status_info", c.on_info, c.status_info),
            ("focus_ring / bg_canvas", c.focus_ring, c.bg_canvas),
            ("focus_ring / bg_surface", c.focus_ring, c.bg_surface),
            ("focus_ring / bg_elevated", c.focus_ring, c.bg_elevated),
        ];

        let mut failures = Vec::new();
        for (pair, fg, bg) in pairs {
            let ratio = contrast_ratio(fg, bg);
            if ratio < min_ratio {
                failures.push(ContrastFailure {
                    pair,
                    ratio,
                    required: min_ratio,
                });
            }
        }
        failures
    }

    /// Returns `true` if every semantic text, status, accent, and focus-ring pair
    /// meets WCAG 2.1 Level AA (`>= 4.5:1`).
    pub fn verify_wcag_aa(&self) -> bool {
        self.contrast_failures(WCAG_AA_NORMAL_TEXT).is_empty()
    }

    /// Returns `true` if every semantic text, status, accent, and focus-ring pair
    /// meets WCAG 2.1 Level AAA (`>= 7.0:1`).
    pub fn verify_wcag_aaa(&self) -> bool {
        self.contrast_failures(WCAG_AAA_NORMAL_TEXT).is_empty()
    }
}

/// Alpha-composites `fg` over `bg` using straight-alpha source-over blending.
pub fn composite_over(fg: Color, bg: Color) -> Color {
    let a = fg.a();
    if a == 255 {
        return fg;
    }
    if a == 0 {
        return bg;
    }
    let alpha = a as f64 / 255.0;
    let inv = 1.0 - alpha;
    let blend = |f: u8, b: u8| -> u8 {
        let v = (f as f64) * alpha + (b as f64) * inv + 0.5;
        if v <= 0.0 {
            0
        } else if v >= 255.0 {
            255
        } else {
            v as u8
        }
    };
    Color::rgb(
        blend(fg.r(), bg.r()),
        blend(fg.g(), bg.g()),
        blend(fg.b(), bg.b()),
    )
}

/// Computes the WCAG 2.1 relative luminance of an sRGB color in `[0.0, 1.0]`.
///
/// Uses the WCAG 2.1 sRGB linearization threshold `0.04045`.
pub fn relative_luminance(color: Color) -> f32 {
    let linearize = |channel: u8| -> f64 {
        let c = channel as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            libm::pow((c + 0.055) / 1.055, 2.4)
        }
    };
    let r = linearize(color.r());
    let g = linearize(color.g());
    let b = linearize(color.b());
    (0.2126 * r + 0.7152 * g + 0.0722 * b) as f32
}

/// Computes the WCAG 2.1 contrast ratio `(L1 + 0.05) / (L2 + 0.05)` in `[1.0, 21.0]`.
///
/// Semi-transparent foregrounds are composited over `bg` before computing luminance.
pub fn contrast_ratio(fg: Color, bg: Color) -> f32 {
    let effective_fg = if fg.a() < 255 {
        composite_over(fg, bg)
    } else {
        fg
    };
    let l1 = relative_luminance(effective_fg) as f64;
    let l2 = relative_luminance(bg) as f64;
    let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    ((lighter + 0.05) / (darker + 0.05)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wcag_relative_luminance_and_contrast_ratio_reference_values() {
        let black = Color::hex(0x000000);
        let white = Color::hex(0xFFFFFF);
        assert!((relative_luminance(black) - 0.0).abs() < 1e-6);
        assert!((relative_luminance(white) - 1.0).abs() < 1e-6);
        assert!((contrast_ratio(white, black) - 21.0).abs() < 1e-4);
        assert!((contrast_ratio(black, white) - 21.0).abs() < 1e-4);
        assert!((contrast_ratio(white, white) - 1.0).abs() < 1e-6);

        // Semi-transparent white (50% alpha) over black composites to ~#808080 (~5.3:1).
        let semi_white = white.with_alpha(128);
        let ratio = contrast_ratio(semi_white, black);
        assert!(ratio > 4.5 && ratio < 6.0, "unexpected composited ratio: {ratio}");
    }

    #[test]
    fn all_five_builtin_themes_meet_wcag_aa_contrast() {
        assert_eq!(ThemePreset::ALL.len(), 5);
        for &preset in ThemePreset::ALL {
            let tokens = DesignTokens::from_preset(preset);
            let failures = tokens.contrast_failures(WCAG_AA_NORMAL_TEXT);
            assert!(
                failures.is_empty(),
                "preset {preset:?} failed WCAG AA (>= 4.5:1): {failures:?}"
            );
            assert!(tokens.verify_wcag_aa(), "preset {preset:?} verify_wcag_aa failed");
        }
    }

    #[test]
    fn high_contrast_preset_meets_wcag_aaa_contrast() {
        let tokens = DesignTokens::from_preset(ThemePreset::HighContrast);
        let failures = tokens.contrast_failures(WCAG_AAA_NORMAL_TEXT);
        assert!(
            failures.is_empty(),
            "HighContrast failed WCAG AAA (>= 7.0:1): {failures:?}"
        );
        assert!(tokens.verify_wcag_aaa());
        assert!(ThemePreset::HighContrast.is_high_contrast());
        assert!(ThemePreset::HighContrast.is_dark());
        assert!(!ThemePreset::LinenLight.is_dark());
    }

    #[test]
    fn preset_lookup_and_scaling_preserve_monotonic_scales() {
        for &preset in ThemePreset::ALL {
            assert_eq!(ThemePreset::from_name(preset.name()), Some(preset));
            assert_eq!(ThemePreset::from_name(preset.label()), Some(preset));
        }
        assert_eq!(ThemePreset::from_name("unknown-theme"), None);

        let base = ThemePreset::Noir.tokens();
        assert!(base.spacing.xs < base.spacing.sm);
        assert!(base.spacing.sm < base.spacing.md);
        assert!(base.spacing.md < base.spacing.lg);
        assert!(base.radii.sm < base.radii.md);
        assert!(base.radii.md < base.radii.lg);
        assert!(base.typography.caption.size < base.typography.body.size);
        assert!(base.typography.body.size < base.typography.display.size);

        let scaled = base.scaled(1.5);
        assert!((scaled.spacing.lg - 24.0).abs() < 1e-5);
        assert!((scaled.typography.body.size - 21.0).abs() < 1e-5);
        assert_eq!(scaled.radii.pill, base.radii.pill);
        assert!((scaled.focus_ring_width - 3.0).abs() < 1e-5);
    }

    #[test]
    fn contrast_verifier_detects_low_contrast_regression() {
        let mut bad = ThemePreset::Noir.tokens();
        bad.colors.text_muted = Color::hex(0x20232C); // far too dark on #0B0C10
        assert!(!bad.verify_wcag_aa());
        let failures = bad.contrast_failures(WCAG_AA_NORMAL_TEXT);
        assert!(failures.iter().any(|f| f.pair == "text_muted / bg_canvas"));
    }
}
