// SPDX-License-Identifier: GPL-3.0-only
//! Themes: light, dark or high contrast, an accent colour, a font scale and a density.
//!
//! A theme is plain data: every widget reads its colours and sizes from here, so a new
//! theme repaints the whole window at once ([`crate::Ui::set_theme`]). Settings arrive
//! as text, one `key = value` a line, the same lines Tatami writes:
//!
//! ```text
//! theme = dark          # light, dark, auto, high-contrast
//! accent = #e5487a
//! scale = 1.25          # text and controls together
//! density = compact     # compact, comfortable, spacious
//! language = de
//! ```

/// A straight-alpha colour, `0xAARRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub u32);

impl Color {
    pub const TRANSPARENT: Color = Color(0);
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self { Color(0xFF00_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32) }
    pub const fn hex(rgb: u32) -> Self { Color(0xFF00_0000 | rgb) }
    pub const fn a(self) -> u8 { (self.0 >> 24) as u8 }
    pub const fn r(self) -> u8 { (self.0 >> 16) as u8 }
    pub const fn g(self) -> u8 { (self.0 >> 8) as u8 }
    pub const fn b(self) -> u8 { self.0 as u8 }
    pub const fn with_alpha(self, a: u8) -> Self { Color(self.0 & 0x00FF_FFFF | (a as u32) << 24) }
    /// `self` mixed toward `other` by `t` (0..1).
    pub fn mix(self, other: Color, t: f32) -> Color {
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t + 0.5) as u8;
        Color((m(self.a(), other.a()) as u32) << 24 | (m(self.r(), other.r()) as u32) << 16 | (m(self.g(), other.g()) as u32) << 8 | m(self.b(), other.b()) as u32)
    }
    /// Relative luminance (WCAG), 0..1.
    pub fn luminance(self) -> f32 {
        let lin = |c: u8| { let c = c as f32 / 255.0; if c <= 0.03928 { c / 12.92 } else { libm::powf((c + 0.055) / 1.055, 2.4) } };
        0.2126 * lin(self.r()) + 0.7152 * lin(self.g()) + 0.0722 * lin(self.b())
    }
    /// WCAG contrast ratio between two colours (1..21).
    pub fn contrast(self, other: Color) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    /// `#rrggbb` or `#rgb`.
    pub fn parse(text: &str) -> Option<Color> {
        let h = text.trim().strip_prefix('#')?;
        let v = u32::from_str_radix(h, 16).ok()?;
        match h.len() {
            6 => Some(Color::hex(v)),
            3 => Some(Color::rgb(((v >> 8) & 0xF) as u8 * 17, ((v >> 4) & 0xF) as u8 * 17, (v & 0xF) as u8 * 17)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Light, Dark, HighContrast }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Density { Compact, Comfortable, Spacious }

/// Curated system theme presets (Omarchy / macOS inspired), each guaranteed to meet
/// WCAG AA text contrast across window, surface, field, control, accent, and danger roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemePreset {
    /// Deep OLED-friendly charcoal with SexOS rose accent.
    Noir,
    /// Warm crisp light mode with ink text and deep cobalt accent.
    Alabaster,
    /// Arctic bluish-slate dark theme inspired by Nord.
    Nord,
    /// Deep indigo night theme inspired by Tokyo Night.
    TokyoNight,
    /// Muted plum-charcoal dark theme inspired by Rosé Pine.
    RosePine,
}

impl ThemePreset {
    pub const ALL: &'static [ThemePreset] = &[
        ThemePreset::Noir,
        ThemePreset::Alabaster,
        ThemePreset::Nord,
        ThemePreset::TokyoNight,
        ThemePreset::RosePine,
    ];

    /// Looks up a preset by name (case-insensitive; accepts hyphenated, spaced, or compact forms).
    pub fn from_name(name: &str) -> Option<ThemePreset> {
        let mut norm = alloc::string::String::with_capacity(name.len());
        for c in name.trim().chars() {
            if c.is_ascii_alphanumeric() {
                norm.push(c.to_ascii_lowercase());
            }
        }
        match norm.as_str() {
            "noir" => Some(Self::Noir),
            "alabaster" | "light" => Some(Self::Alabaster),
            "nord" => Some(Self::Nord),
            "tokyonight" => Some(Self::TokyoNight),
            "rosepine" => Some(Self::RosePine),
            _ => None,
        }
    }

    /// Canonical slug for config files (`spindle.conf`, `spindle.rc`, Settings).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Noir => "noir",
            Self::Alabaster => "alabaster",
            Self::Nord => "nord",
            Self::TokyoNight => "tokyo-night",
            Self::RosePine => "rose-pine",
        }
    }

    /// Human-readable display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Noir => "Noir",
            Self::Alabaster => "Alabaster",
            Self::Nord => "Nord",
            Self::TokyoNight => "Tokyo Night",
            Self::RosePine => "Rose Pine",
        }
    }

    /// Light or Dark base mode for this preset.
    pub const fn mode(self) -> Mode {
        match self {
            Self::Alabaster => Mode::Light,
            Self::Noir | Self::Nord | Self::TokyoNight | Self::RosePine => Mode::Dark,
        }
    }

    /// Full curated [`Palette`] for this preset.
    pub fn palette(self) -> Palette {
        match self {
            Self::Noir => Palette {
                window: Color::hex(0x0B0C10),
                surface: Color::hex(0x14161D),
                field: Color::hex(0x0F1117),
                control: Color::hex(0x1E212B),
                control_hover: Color::hex(0x272B38),
                control_pressed: Color::hex(0x171A22),
                border: Color::hex(0x2E3342),
                text: Color::hex(0xF3F4F6),
                text_dim: Color::hex(0x9CA3AF),
                text_disabled: Color::hex(0x6B7280),
                accent: Color::hex(0xE11D48),
                on_accent: Color::hex(0xFFFFFF),
                selection: Color::hex(0xE11D48).with_alpha(0x44),
                focus: Color::hex(0xFB7185),
                danger: Color::hex(0xDC2626),
                on_danger: Color::hex(0xFFFFFF),
                shadow: Color::hex(0x000000).with_alpha(0x70),
                scrim: Color::hex(0x000000).with_alpha(0x88),
            },
            Self::Alabaster => Palette {
                window: Color::hex(0xF7F7F5),
                surface: Color::hex(0xFFFFFF),
                field: Color::hex(0xF1F2EE),
                control: Color::hex(0xE6E8E2),
                control_hover: Color::hex(0xDADCD5),
                control_pressed: Color::hex(0xCFD2C9),
                border: Color::hex(0xC5C8BF),
                text: Color::hex(0x18191B),
                text_dim: Color::hex(0x4B5563),
                text_disabled: Color::hex(0x767D87),
                accent: Color::hex(0x1D4ED8),
                on_accent: Color::hex(0xFFFFFF),
                selection: Color::hex(0x1D4ED8).with_alpha(0x2E),
                focus: Color::hex(0x2563EB),
                danger: Color::hex(0xB91C1C),
                on_danger: Color::hex(0xFFFFFF),
                shadow: Color::hex(0x000000).with_alpha(0x22),
                scrim: Color::hex(0x0F172A).with_alpha(0x48),
            },
            Self::Nord => Palette {
                window: Color::hex(0x2E3440),
                surface: Color::hex(0x3B4252),
                field: Color::hex(0x292E39),
                control: Color::hex(0x434C5E),
                control_hover: Color::hex(0x4C566A),
                control_pressed: Color::hex(0x363D4B),
                border: Color::hex(0x4C566A),
                text: Color::hex(0xECEFF4),
                text_dim: Color::hex(0xC6D0E0),
                text_disabled: Color::hex(0x8894A8),
                accent: Color::hex(0x88C0D0),
                on_accent: Color::hex(0x1E222A),
                selection: Color::hex(0x88C0D0).with_alpha(0x3D),
                focus: Color::hex(0x8FBCBB),
                danger: Color::hex(0xD47780),
                on_danger: Color::hex(0x12151B),
                shadow: Color::hex(0x000000).with_alpha(0x55),
                scrim: Color::hex(0x1A1E26).with_alpha(0x78),
            },
            Self::TokyoNight => Palette {
                window: Color::hex(0x1A1B26),
                surface: Color::hex(0x24283B),
                field: Color::hex(0x16161E),
                control: Color::hex(0x292E42),
                control_hover: Color::hex(0x343B58),
                control_pressed: Color::hex(0x1F2335),
                border: Color::hex(0x3B4261),
                text: Color::hex(0xE0E6FF),
                text_dim: Color::hex(0x9AA5CE),
                text_disabled: Color::hex(0x6E78A3),
                accent: Color::hex(0x7AA2F7),
                on_accent: Color::hex(0x11131C),
                selection: Color::hex(0x7AA2F7).with_alpha(0x3D),
                focus: Color::hex(0xBB9AF7),
                danger: Color::hex(0xF7768E),
                on_danger: Color::hex(0x14151E),
                shadow: Color::hex(0x000000).with_alpha(0x66),
                scrim: Color::hex(0x0E0F16).with_alpha(0x80),
            },
            Self::RosePine => Palette {
                window: Color::hex(0x191724),
                surface: Color::hex(0x1F1D2E),
                field: Color::hex(0x14121E),
                control: Color::hex(0x26233A),
                control_hover: Color::hex(0x312E49),
                control_pressed: Color::hex(0x1D1B2B),
                border: Color::hex(0x403D52),
                text: Color::hex(0xE0DEF4),
                text_dim: Color::hex(0xA6A1C0),
                text_disabled: Color::hex(0x76728E),
                accent: Color::hex(0xEBBCBA),
                on_accent: Color::hex(0x191724),
                selection: Color::hex(0xEBBCBA).with_alpha(0x38),
                focus: Color::hex(0xC4A7E7),
                danger: Color::hex(0xEB6F92),
                on_danger: Color::hex(0x191724),
                shadow: Color::hex(0x000000).with_alpha(0x66),
                scrim: Color::hex(0x100E18).with_alpha(0x80),
            },
        }
    }

    /// Builds a full [`Theme`] using this preset's mode, palette, and accent.
    pub fn theme(self) -> Theme {
        let p = self.palette();
        Theme {
            mode: self.mode(),
            palette: p,
            scale: 1.0,
            density: Density::Comfortable,
            font_size: 14.0,
            radius: 6.0,
            accent: p.accent,
            app_accent: None,
        }
    }
}

/// Every colour a widget uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// The window background.
    pub window: Color,
    /// Raised surfaces: cards, menus, dialogs, the tab strip.
    pub surface: Color,
    /// Text fields, list backgrounds, sunken areas.
    pub field: Color,
    /// Buttons at rest.
    pub control: Color,
    pub control_hover: Color,
    pub control_pressed: Color,
    pub border: Color,
    pub text: Color,
    pub text_dim: Color,
    pub text_disabled: Color,
    pub accent: Color,
    /// Text on the accent colour.
    pub on_accent: Color,
    pub selection: Color,
    pub focus: Color,
    pub danger: Color,
    pub on_danger: Color,
    pub shadow: Color,
    pub scrim: Color,
}

/// The theme every widget reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub mode: Mode,
    pub palette: Palette,
    /// Device pixels per layout unit: 1 on ordinary screens, 2 on HiDPI, or any
    /// in-between factor the person chose. Text and controls grow together.
    pub scale: f32,
    pub density: Density,
    /// Body text size in layout units.
    pub font_size: f32,
    pub radius: f32,
    /// What the settings asked for; `Mode::Light` and `Mode::Dark` follow it with "auto".
    pub accent: Color,
    /// The program's own colour (docs/BRAND.md, App colours), used as the accent
    /// while Settings keeps the default ("multicolour", as on macOS); a colour the
    /// person picks in Settings wins.
    pub app_accent: Option<Color>,
}

impl Default for Theme {
    fn default() -> Self { Theme::new(Mode::Light, DEFAULT_ACCENT) }
}

/// SexOS pink.
pub const DEFAULT_ACCENT: Color = Color::hex(sex_theme::DEFAULT_ACCENT);

impl Theme {
    pub fn new(mode: Mode, accent: Color) -> Theme {
        Theme { mode, palette: palette(mode, accent), scale: 1.0, density: Density::Comfortable, font_size: 14.0, radius: 6.0, accent, app_accent: None }
    }
    pub fn light() -> Theme { Theme::new(Mode::Light, DEFAULT_ACCENT) }
    pub fn dark() -> Theme { Theme::new(Mode::Dark, DEFAULT_ACCENT) }
    pub fn high_contrast() -> Theme { Theme::new(Mode::HighContrast, DEFAULT_ACCENT) }
    pub fn preset(preset: ThemePreset) -> Theme { preset.theme() }
    pub fn from_preset_name(name: &str) -> Option<Theme> { ThemePreset::from_name(name).map(ThemePreset::theme) }

    /// The theme Settings describes: `appearance.theme` (0 light, 1 dark, 2 high
    /// contrast) and `appearance.accent` (`0xRRGGBB`), keeping scale and density.
    pub fn with_settings(mut self, theme: i32, accent: i32) -> Theme {
        self.mode = sex_theme::Mode::from_setting(theme).into();
        let picked = accent as u32 & 0xFF_FFFF;
        self.accent = match self.app_accent {
            Some(a) if picked == sex_theme::DEFAULT_ACCENT => a,
            _ => Color::hex(picked),
        };
        self.palette = palette(self.mode, self.accent);
        self
    }
    /// Program `name`'s own colour (`sex_theme::app_accent`) as its accent while
    /// Settings keeps the default accent. Unknown names change nothing.
    pub fn for_app(mut self, name: &str) -> Theme {
        if let Some(c) = sex_theme::app_accent(name) {
            self.app_accent = Some(Color::hex(c));
            self = self.with_accent(Color::hex(c));
        }
        self
    }
    pub fn with_accent(mut self, accent: Color) -> Theme { self.accent = accent; self.palette = palette(self.mode, accent); self }
    pub fn with_scale(mut self, scale: f32) -> Theme { self.scale = scale.clamp(0.5, 4.0); self }
    pub fn with_density(mut self, density: Density) -> Theme { self.density = density; self }

    /// Height of buttons, fields and list rows, in layout units.
    pub fn control_height(&self) -> f32 {
        match self.density { Density::Compact => 26.0, Density::Comfortable => 32.0, Density::Spacious => 40.0 }
    }
    pub fn row_height(&self) -> f32 {
        match self.density { Density::Compact => 22.0, Density::Comfortable => 28.0, Density::Spacious => 34.0 }
    }
    /// The usual gap between controls.
    pub fn spacing(&self) -> f32 {
        match self.density { Density::Compact => 4.0, Density::Comfortable => 8.0, Density::Spacious => 12.0 }
    }
    pub fn padding(&self) -> f32 { self.spacing() + 4.0 }
    /// Focus rings and borders are wider in high contrast.
    pub fn border_width(&self) -> f32 { if self.mode == Mode::HighContrast { 2.0 } else { 1.0 } }

    /// The theme the settings text describes, on top of `self`. Unknown keys are
    /// ignored, so newer settings never break older programs. Returns the language, if
    /// the text names one.
    pub fn apply_settings(&mut self, text: &str) -> Option<alloc::string::String> {
        let mut language = None;
        let mut mode = self.mode;
        let mut accent = self.accent;
        let mut preset_picked: Option<ThemePreset> = None;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("");
            let Some((k, v)) = line.split_once('=') else {
                // `#` starts a comment, so colours come back here with their `#`.
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "preset" => if let Some(p) = ThemePreset::from_name(v) { preset_picked = Some(p); },
                "theme" | "mode" => match v {
                    "dark" => { mode = Mode::Dark; preset_picked = None; }
                    "high-contrast" | "contrast" => { mode = Mode::HighContrast; preset_picked = None; }
                    "light" | "auto" => { mode = Mode::Light; preset_picked = None; }
                    other => if let Some(p) = ThemePreset::from_name(other) {
                        preset_picked = Some(p);
                    } else {
                        mode = Mode::Light;
                        preset_picked = None;
                    },
                },
                "scale" | "font-scale" => if let Ok(s) = v.parse::<f32>() { self.scale = s.clamp(0.5, 4.0) },
                "density" => self.density = match v { "compact" => Density::Compact, "spacious" => Density::Spacious, _ => Density::Comfortable },
                "language" | "locale" => language = Some(v.into()),
                _ => {}
            }
        }
        // Colours carry `#`, which the comment rule above cut: read them separately.
        let mut explicit_accent = false;
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == "accent" {
                    if let Some(c) = Color::parse(v.split_whitespace().next().unwrap_or("")) {
                        accent = c;
                        explicit_accent = true;
                    }
                }
            }
        }
        if let Some(p) = preset_picked {
            let mut pal = p.palette();
            self.mode = p.mode();
            if explicit_accent {
                pal.accent = accent;
                pal.focus = accent;
                pal.selection = accent.with_alpha(0x3D);
                pal.on_accent = if Color::hex(0xFFFFFF).contrast(accent) >= Color::hex(0x111111).contrast(accent) {
                    Color::hex(0xFFFFFF)
                } else {
                    Color::hex(0x111111)
                };
            }
            self.accent = pal.accent;
            self.palette = pal;
        } else {
            self.mode = mode;
            self.accent = accent;
            self.palette = palette(mode, accent);
        }
        language
    }
}

/// The palette from the shared theme tokens (`sex_theme`), so Weft and programs
/// that draw their own pixels show the same colours.
fn palette(mode: Mode, accent: Color) -> Palette {
    let t = sex_theme::tokens(mode.into(), accent.0 & 0xFF_FFFF);
    let c = Color;
    Palette {
        window: c(t.window), surface: c(t.surface), field: c(t.field),
        control: c(t.control), control_hover: c(t.control_hover), control_pressed: c(t.control_pressed),
        border: c(t.border), text: c(t.text), text_dim: c(t.text_dim), text_disabled: c(t.text_disabled),
        accent: c(t.accent), on_accent: c(t.on_accent), selection: c(t.selection), focus: c(t.focus),
        danger: c(t.danger), on_danger: c(t.on_danger), shadow: c(t.shadow), scrim: c(t.scrim),
    }
}

impl From<Mode> for sex_theme::Mode {
    fn from(m: Mode) -> Self { match m { Mode::Light => Self::Light, Mode::Dark => Self::Dark, Mode::HighContrast => Self::HighContrast } }
}
impl From<sex_theme::Mode> for Mode {
    fn from(m: sex_theme::Mode) -> Self { match m { sex_theme::Mode::Light => Self::Light, sex_theme::Mode::Dark => Self::Dark, sex_theme::Mode::HighContrast => Self::HighContrast } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn apps_use_their_own_colour_until_the_person_picks_one() {
        let loom = Color::hex(sex_theme::app_accent("loom").unwrap());
        let t = Theme::light().for_app("loom");
        assert_eq!(t.accent, loom);
        // Settings at the default accent ("multicolour"): the app keeps its colour.
        let t = t.with_settings(1, sex_theme::DEFAULT_ACCENT as i32);
        assert_eq!((t.mode, t.accent), (Mode::Dark, loom));
        // A colour the person picked wins.
        assert_eq!(t.clone().with_settings(1, 0x3584E4).accent, Color::hex(0x3584E4));
        // Programs without a colour of their own follow Settings as before.
        assert_eq!(Theme::light().for_app("nonesuch").with_settings(0, sex_theme::DEFAULT_ACCENT as i32).accent, DEFAULT_ACCENT);
    }
    #[test]
    fn settings_text_sets_everything() {
        let mut t = Theme::default();
        let lang = t.apply_settings("theme = dark\naccent = #3584e4  # blue\nscale = 1.5\ndensity = compact\nlanguage = de\nunknown = 1\n");
        assert_eq!(t.mode, Mode::Dark);
        assert_eq!(t.accent, Color::hex(0x3584E4));
        assert_eq!(t.scale, 1.5);
        assert_eq!(t.density, Density::Compact);
        assert_eq!(lang.as_deref(), Some("de"));
    }
    #[test]
    fn settings_values_pick_the_shared_tokens() {
        let t = Theme::light().with_scale(1.5).with_settings(1, 0x3584E4);
        assert_eq!(t.mode, Mode::Dark);
        assert_eq!(t.scale, 1.5);
        let tokens = sex_theme::tokens(sex_theme::Mode::Dark, 0x3584E4);
        assert_eq!(t.palette.window.0, tokens.window);
        assert_eq!(t.palette.accent.0, tokens.accent);
        // Defaults in Settings are the old Weft default.
        assert_eq!(Theme::dark().with_settings(0, sex_theme::DEFAULT_ACCENT as i32), Theme::light());
    }
    #[test]
    fn body_text_meets_wcag_aa_in_every_mode() {
        for t in [Theme::light(), Theme::dark(), Theme::high_contrast()] {
            let p = t.palette;
            assert!(p.text.contrast(p.window) >= 7.0, "{:?}", t.mode);
            assert!(p.text.contrast(p.surface) >= 7.0, "{:?}", t.mode);
            assert!(p.text.contrast(p.control) >= 4.5, "{:?}", t.mode);
            assert!(p.text_dim.contrast(p.window) >= 4.5, "{:?}", t.mode);
            assert!(p.on_accent.contrast(p.accent) >= 4.5, "{:?}", t.mode);
        }
    }
    #[test]
    fn curated_presets_lookup_and_wcag_aa_contrast() {
        assert_eq!(ThemePreset::from_name("noir"), Some(ThemePreset::Noir));
        assert_eq!(ThemePreset::from_name("Alabaster"), Some(ThemePreset::Alabaster));
        assert_eq!(ThemePreset::from_name("NORD"), Some(ThemePreset::Nord));
        assert_eq!(ThemePreset::from_name("Tokyo Night"), Some(ThemePreset::TokyoNight));
        assert_eq!(ThemePreset::from_name("tokyo-night"), Some(ThemePreset::TokyoNight));
        assert_eq!(ThemePreset::from_name("Rose Pine"), Some(ThemePreset::RosePine));
        assert_eq!(ThemePreset::from_name("rose-pine"), Some(ThemePreset::RosePine));
        assert_eq!(ThemePreset::from_name("unknown"), None);

        assert_eq!(ThemePreset::Alabaster.mode(), Mode::Light);
        assert_eq!(ThemePreset::Noir.mode(), Mode::Dark);

        for &preset in ThemePreset::ALL {
            let t = Theme::preset(preset);
            let p = t.palette;
            assert!(p.text.contrast(p.window) >= 7.0, "{:?} text/window = {:.2}", preset, p.text.contrast(p.window));
            assert!(p.text.contrast(p.surface) >= 7.0, "{:?} text/surface = {:.2}", preset, p.text.contrast(p.surface));
            assert!(p.text.contrast(p.field) >= 7.0, "{:?} text/field = {:.2}", preset, p.text.contrast(p.field));
            assert!(p.text.contrast(p.control) >= 4.5, "{:?} text/control = {:.2}", preset, p.text.contrast(p.control));
            assert!(p.text_dim.contrast(p.window) >= 4.5, "{:?} text_dim/window = {:.2}", preset, p.text_dim.contrast(p.window));
            assert!(p.text_dim.contrast(p.surface) >= 4.5, "{:?} text_dim/surface = {:.2}", preset, p.text_dim.contrast(p.surface));
            assert!(p.on_accent.contrast(p.accent) >= 4.5, "{:?} on_accent/accent = {:.2}", preset, p.on_accent.contrast(p.accent));
            assert!(p.on_danger.contrast(p.danger) >= 4.5, "{:?} on_danger/danger = {:.2}", preset, p.on_danger.contrast(p.danger));
            assert_eq!(ThemePreset::from_name(preset.name()), Some(preset));
            assert_eq!(ThemePreset::from_name(preset.label()), Some(preset));
        }

        // Settings text can select presets directly.
        let mut t = Theme::default();
        t.apply_settings("preset = tokyo-night\n");
        assert_eq!(t.palette, ThemePreset::TokyoNight.palette());
        assert_eq!(t.mode, Mode::Dark);
    }
}
