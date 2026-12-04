// SPDX-License-Identifier: GPL-3.0-only
//! OS-wide accessibility configuration model for Tatami Settings.
//!
//! Pure `no_std` + `alloc` module (host-tested via `scripts/settings_host_gate.sh`
//! and `rustc --edition 2021 --test apps/settings/src/a11y_settings.rs`).
//!
//! Covers UI font scaling (`75%..=200%` clamped), high-contrast mode, reduced-motion,
//! colorblind simulation/compensation filters, cursor scaling, sticky/slow/bounce
//! keyboard assist timing, and screen-reader verbosity.

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Minimum supported UI font scale percentage (75%).
pub const FONT_SCALE_MIN: u16 = 75;
/// Maximum supported UI font scale percentage (200%).
pub const FONT_SCALE_MAX: u16 = 200;
/// Default UI font scale percentage (100%).
pub const FONT_SCALE_DEFAULT: u16 = 100;

/// Minimum supported pointer/cursor scale percentage (100%).
pub const CURSOR_SCALE_MIN: u16 = 100;
/// Maximum supported pointer/cursor scale percentage (400%).
pub const CURSOR_SCALE_MAX: u16 = 400;
/// Default pointer/cursor scale percentage (100%).
pub const CURSOR_SCALE_DEFAULT: u16 = 100;

/// Maximum sticky-keys latch timeout in milliseconds (0 = hold until next key).
pub const STICKY_TIMEOUT_MAX_MS: u32 = 10_000;
/// Default sticky-keys latch timeout in milliseconds.
pub const STICKY_TIMEOUT_DEFAULT_MS: u32 = 3_000;

/// Maximum slow-keys acceptance delay in milliseconds.
pub const SLOW_KEYS_DELAY_MAX_MS: u32 = 2_000;
/// Default slow-keys acceptance delay in milliseconds.
pub const SLOW_KEYS_DELAY_DEFAULT_MS: u32 = 300;

/// Maximum bounce-keys debounce window in milliseconds.
pub const BOUNCE_KEYS_DEBOUNCE_MAX_MS: u32 = 2_000;
/// Default bounce-keys debounce window in milliseconds.
pub const BOUNCE_KEYS_DEBOUNCE_DEFAULT_MS: u32 = 250;

/// Colorblind simulation / compensation display filter mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColorFilterMode {
    #[default]
    None,
    Protanopia,
    Deuteranopia,
    Tritanopia,
    Monochrome,
}

impl ColorFilterMode {
    pub const ALL: [ColorFilterMode; 5] = [
        ColorFilterMode::None,
        ColorFilterMode::Protanopia,
        ColorFilterMode::Deuteranopia,
        ColorFilterMode::Tritanopia,
        ColorFilterMode::Monochrome,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ColorFilterMode::None => "none",
            ColorFilterMode::Protanopia => "protanopia",
            ColorFilterMode::Deuteranopia => "deuteranopia",
            ColorFilterMode::Tritanopia => "tritanopia",
            ColorFilterMode::Monochrome => "monochrome",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            ColorFilterMode::None => "None",
            ColorFilterMode::Protanopia => "Protanopia (Red-Weak)",
            ColorFilterMode::Deuteranopia => "Deuteranopia (Green-Weak)",
            ColorFilterMode::Tritanopia => "Tritanopia (Blue-Weak)",
            ColorFilterMode::Monochrome => "Monochrome",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("off") {
            Some(ColorFilterMode::None)
        } else if s.eq_ignore_ascii_case("protanopia") {
            Some(ColorFilterMode::Protanopia)
        } else if s.eq_ignore_ascii_case("deuteranopia") {
            Some(ColorFilterMode::Deuteranopia)
        } else if s.eq_ignore_ascii_case("tritanopia") {
            Some(ColorFilterMode::Tritanopia)
        } else if s.eq_ignore_ascii_case("monochrome") || s.eq_ignore_ascii_case("grayscale") {
            Some(ColorFilterMode::Monochrome)
        } else {
            None
        }
    }

    pub const fn is_active(self) -> bool {
        !matches!(self, ColorFilterMode::None)
    }

    /// 3x3 linear RGB transform matrix (scaled in fixed-point /1000) for deterministic
    /// `no_std` colorblind compensation/simulation without libm dependencies.
    pub const fn matrix_permille(self) -> [[i32; 3]; 3] {
        match self {
            ColorFilterMode::None => [
                [1000, 0, 0],
                [0, 1000, 0],
                [0, 0, 1000],
            ],
            ColorFilterMode::Protanopia => [
                [567, 433, 0],
                [558, 442, 0],
                [0, 242, 758],
            ],
            ColorFilterMode::Deuteranopia => [
                [625, 375, 0],
                [700, 300, 0],
                [0, 300, 700],
            ],
            ColorFilterMode::Tritanopia => [
                [950, 50, 0],
                [0, 433, 567],
                [0, 475, 525],
            ],
            ColorFilterMode::Monochrome => [
                [299, 587, 114],
                [299, 587, 114],
                [299, 587, 114],
            ],
        }
    }

    /// Applies the filter matrix to an 8-bit RGB triple with clamped integer rounding.
    pub const fn apply_rgb(self, r: u8, g: u8, b: u8) -> (u8, u8, u8) {
        let m = self.matrix_permille();
        let ri = r as i32;
        let gi = g as i32;
        let bi = b as i32;
        let out_r = (m[0][0] * ri + m[0][1] * gi + m[0][2] * bi + 500) / 1000;
        let out_g = (m[1][0] * ri + m[1][1] * gi + m[1][2] * bi + 500) / 1000;
        let out_b = (m[2][0] * ri + m[2][1] * gi + m[2][2] * bi + 500) / 1000;
        (clamp_u8(out_r), clamp_u8(out_g), clamp_u8(out_b))
    }
}

const fn clamp_u8(v: i32) -> u8 {
    if v < 0 {
        0
    } else if v > 255 {
        255
    } else {
        v as u8
    }
}

/// Screen-reader speech verbosity level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ScreenReaderVerbosity {
    #[default]
    Off,
    Terse,
    Normal,
    Verbose,
}

impl ScreenReaderVerbosity {
    pub const ALL: [ScreenReaderVerbosity; 4] = [
        ScreenReaderVerbosity::Off,
        ScreenReaderVerbosity::Terse,
        ScreenReaderVerbosity::Normal,
        ScreenReaderVerbosity::Verbose,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ScreenReaderVerbosity::Off => "off",
            ScreenReaderVerbosity::Terse => "terse",
            ScreenReaderVerbosity::Normal => "normal",
            ScreenReaderVerbosity::Verbose => "verbose",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            ScreenReaderVerbosity::Off => "Off",
            ScreenReaderVerbosity::Terse => "Terse",
            ScreenReaderVerbosity::Normal => "Normal",
            ScreenReaderVerbosity::Verbose => "Verbose",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.eq_ignore_ascii_case("off") || s.eq_ignore_ascii_case("none") {
            Some(ScreenReaderVerbosity::Off)
        } else if s.eq_ignore_ascii_case("terse") || s.eq_ignore_ascii_case("brief") {
            Some(ScreenReaderVerbosity::Terse)
        } else if s.eq_ignore_ascii_case("normal") || s.eq_ignore_ascii_case("standard") {
            Some(ScreenReaderVerbosity::Normal)
        } else if s.eq_ignore_ascii_case("verbose") || s.eq_ignore_ascii_case("detailed") {
            Some(ScreenReaderVerbosity::Verbose)
        } else {
            None
        }
    }

    pub const fn is_enabled(self) -> bool {
        !matches!(self, ScreenReaderVerbosity::Off)
    }
}

/// Sticky, slow, and bounce keyboard assist timing parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyboardAssistTiming {
    pub sticky_keys_enabled: bool,
    /// Latch timeout in milliseconds (`0..=10_000`; 0 keeps modifier latched until next key).
    pub sticky_latch_timeout_ms: u32,
    pub slow_keys_enabled: bool,
    /// Required key-hold duration in milliseconds (`0..=2_000`) before key acceptance.
    pub slow_keys_delay_ms: u32,
    pub bounce_keys_enabled: bool,
    /// Debounce window in milliseconds (`0..=2_000`) ignoring rapid duplicate presses.
    pub bounce_keys_debounce_ms: u32,
}

impl KeyboardAssistTiming {
    pub const fn standard() -> Self {
        Self {
            sticky_keys_enabled: false,
            sticky_latch_timeout_ms: STICKY_TIMEOUT_DEFAULT_MS,
            slow_keys_enabled: false,
            slow_keys_delay_ms: SLOW_KEYS_DELAY_DEFAULT_MS,
            bounce_keys_enabled: false,
            bounce_keys_debounce_ms: BOUNCE_KEYS_DEBOUNCE_DEFAULT_MS,
        }
    }

    pub const fn clamped(self) -> Self {
        Self {
            sticky_keys_enabled: self.sticky_keys_enabled,
            sticky_latch_timeout_ms: if self.sticky_latch_timeout_ms > STICKY_TIMEOUT_MAX_MS {
                STICKY_TIMEOUT_MAX_MS
            } else {
                self.sticky_latch_timeout_ms
            },
            slow_keys_enabled: self.slow_keys_enabled,
            slow_keys_delay_ms: if self.slow_keys_delay_ms > SLOW_KEYS_DELAY_MAX_MS {
                SLOW_KEYS_DELAY_MAX_MS
            } else {
                self.slow_keys_delay_ms
            },
            bounce_keys_enabled: self.bounce_keys_enabled,
            bounce_keys_debounce_ms: if self.bounce_keys_debounce_ms > BOUNCE_KEYS_DEBOUNCE_MAX_MS {
                BOUNCE_KEYS_DEBOUNCE_MAX_MS
            } else {
                self.bounce_keys_debounce_ms
            },
        }
    }
}

impl Default for KeyboardAssistTiming {
    fn default() -> Self {
        Self::standard()
    }
}

/// Validation error reported when checking an unclamped `A11yConfig`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum A11yValidationError {
    FontScaleOutOfRange(u16),
    CursorScaleOutOfRange(u16),
    StickyTimeoutOutOfRange(u32),
    SlowKeysDelayOutOfRange(u32),
    BounceKeysDebounceOutOfRange(u32),
}

/// OS-wide accessibility configuration model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct A11yConfig {
    /// UI font scale percentage, clamped to `75..=200`.
    pub font_scale_pct: u16,
    /// High-contrast surface and border palette override.
    pub high_contrast: bool,
    /// Suppresses non-essential transitions and compositor spring animations.
    pub reduced_motion: bool,
    /// System-wide colorblind simulation/compensation filter mode.
    pub color_filter: ColorFilterMode,
    /// Pointer cursor scale percentage, clamped to `100..=400`.
    pub cursor_scale_pct: u16,
    /// Sticky, slow, and bounce keyboard assist timing.
    pub keyboard: KeyboardAssistTiming,
    /// Screen-reader announcement verbosity level.
    pub screen_reader: ScreenReaderVerbosity,
}

impl A11yConfig {
    pub const fn standard() -> Self {
        Self {
            font_scale_pct: FONT_SCALE_DEFAULT,
            high_contrast: false,
            reduced_motion: false,
            color_filter: ColorFilterMode::None,
            cursor_scale_pct: CURSOR_SCALE_DEFAULT,
            keyboard: KeyboardAssistTiming::standard(),
            screen_reader: ScreenReaderVerbosity::Off,
        }
    }

    pub const fn high_contrast_preset() -> Self {
        Self {
            font_scale_pct: 125,
            high_contrast: true,
            reduced_motion: true,
            color_filter: ColorFilterMode::None,
            cursor_scale_pct: 150,
            keyboard: KeyboardAssistTiming::standard(),
            screen_reader: ScreenReaderVerbosity::Normal,
        }
    }

    /// Clamps a raw UI font scale percentage into `75%..=200%`.
    pub const fn clamp_font_scale(pct: u16) -> u16 {
        if pct < FONT_SCALE_MIN {
            FONT_SCALE_MIN
        } else if pct > FONT_SCALE_MAX {
            FONT_SCALE_MAX
        } else {
            pct
        }
    }

    /// Clamps a raw cursor scale percentage into `100%..=400%`.
    pub const fn clamp_cursor_scale(pct: u16) -> u16 {
        if pct < CURSOR_SCALE_MIN {
            CURSOR_SCALE_MIN
        } else if pct > CURSOR_SCALE_MAX {
            CURSOR_SCALE_MAX
        } else {
            pct
        }
    }

    /// Sets `font_scale_pct` clamped to `75%..=200%` and returns the effective value.
    pub fn set_font_scale_pct(&mut self, pct: u16) -> u16 {
        self.font_scale_pct = Self::clamp_font_scale(pct);
        self.font_scale_pct
    }

    /// Steps `font_scale_pct` by `delta` percentage points, clamped to `75%..=200%`.
    pub fn step_font_scale(&mut self, delta: i16) -> u16 {
        let next = (self.font_scale_pct as i32 + delta as i32).clamp(FONT_SCALE_MIN as i32, FONT_SCALE_MAX as i32) as u16;
        self.font_scale_pct = next;
        next
    }

    /// Sets `cursor_scale_pct` clamped to `100%..=400%` and returns the effective value.
    pub fn set_cursor_scale_pct(&mut self, pct: u16) -> u16 {
        self.cursor_scale_pct = Self::clamp_cursor_scale(pct);
        self.cursor_scale_pct
    }

    /// Configures sticky keys with clamped latch timeout.
    pub fn set_sticky_keys(&mut self, enabled: bool, latch_timeout_ms: u32) {
        self.keyboard.sticky_keys_enabled = enabled;
        self.keyboard.sticky_latch_timeout_ms = latch_timeout_ms.min(STICKY_TIMEOUT_MAX_MS);
    }

    /// Configures slow keys with clamped acceptance delay.
    pub fn set_slow_keys(&mut self, enabled: bool, delay_ms: u32) {
        self.keyboard.slow_keys_enabled = enabled;
        self.keyboard.slow_keys_delay_ms = delay_ms.min(SLOW_KEYS_DELAY_MAX_MS);
    }

    /// Configures bounce keys with clamped debounce window.
    pub fn set_bounce_keys(&mut self, enabled: bool, debounce_ms: u32) {
        self.keyboard.bounce_keys_enabled = enabled;
        self.keyboard.bounce_keys_debounce_ms = debounce_ms.min(BOUNCE_KEYS_DEBOUNCE_MAX_MS);
    }

    /// Returns a copy with all numeric bounds strictly clamped.
    pub const fn clamped(self) -> Self {
        Self {
            font_scale_pct: Self::clamp_font_scale(self.font_scale_pct),
            high_contrast: self.high_contrast,
            reduced_motion: self.reduced_motion,
            color_filter: self.color_filter,
            cursor_scale_pct: Self::clamp_cursor_scale(self.cursor_scale_pct),
            keyboard: self.keyboard.clamped(),
            screen_reader: self.screen_reader,
        }
    }

    /// Validates all numeric fields against their canonical bounds without mutating `self`.
    pub fn validate(&self) -> Result<(), Vec<A11yValidationError>> {
        let mut errs = Vec::new();
        if !(FONT_SCALE_MIN..=FONT_SCALE_MAX).contains(&self.font_scale_pct) {
            errs.push(A11yValidationError::FontScaleOutOfRange(self.font_scale_pct));
        }
        if !(CURSOR_SCALE_MIN..=CURSOR_SCALE_MAX).contains(&self.cursor_scale_pct) {
            errs.push(A11yValidationError::CursorScaleOutOfRange(self.cursor_scale_pct));
        }
        if self.keyboard.sticky_latch_timeout_ms > STICKY_TIMEOUT_MAX_MS {
            errs.push(A11yValidationError::StickyTimeoutOutOfRange(
                self.keyboard.sticky_latch_timeout_ms,
            ));
        }
        if self.keyboard.slow_keys_delay_ms > SLOW_KEYS_DELAY_MAX_MS {
            errs.push(A11yValidationError::SlowKeysDelayOutOfRange(
                self.keyboard.slow_keys_delay_ms,
            ));
        }
        if self.keyboard.bounce_keys_debounce_ms > BOUNCE_KEYS_DEBOUNCE_MAX_MS {
            errs.push(A11yValidationError::BounceKeysDebounceOutOfRange(
                self.keyboard.bounce_keys_debounce_ms,
            ));
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs)
        }
    }

    /// Scales a base UI pixel dimension using the clamped `font_scale_pct` (rounded).
    pub const fn scaled_px(&self, base_px: u32) -> u32 {
        let scale = Self::clamp_font_scale(self.font_scale_pct) as u32;
        (base_px.saturating_mul(scale).saturating_add(50)) / 100
    }

    /// Serializes `A11yConfig` to canonical `[a11y]` key-value pairs for profile sync.
    pub fn to_kv_pairs(&self) -> Vec<(&'static str, String)> {
        let c = self.clamped();
        alloc::vec![
            ("font_scale_pct", format!("{}", c.font_scale_pct)),
            ("high_contrast", bool_str(c.high_contrast).to_string()),
            ("reduced_motion", bool_str(c.reduced_motion).to_string()),
            ("color_filter", c.color_filter.as_str().to_string()),
            ("cursor_scale_pct", format!("{}", c.cursor_scale_pct)),
            ("sticky_keys", bool_str(c.keyboard.sticky_keys_enabled).to_string()),
            ("sticky_timeout_ms", format!("{}", c.keyboard.sticky_latch_timeout_ms)),
            ("slow_keys", bool_str(c.keyboard.slow_keys_enabled).to_string()),
            ("slow_keys_delay_ms", format!("{}", c.keyboard.slow_keys_delay_ms)),
            ("bounce_keys", bool_str(c.keyboard.bounce_keys_enabled).to_string()),
            ("bounce_keys_debounce_ms", format!("{}", c.keyboard.bounce_keys_debounce_ms)),
            ("screen_reader", c.screen_reader.as_str().to_string()),
        ]
    }

    /// Applies one `[a11y]` key-value pair into `self`, clamping numeric ranges.
    /// Returns `true` if the key was recognized and parsed.
    pub fn apply_kv(&mut self, key: &str, value: &str) -> bool {
        let v = value.trim();
        match key.trim() {
            "font_scale_pct" => {
                if let Ok(n) = v.parse::<u16>() {
                    self.set_font_scale_pct(n);
                    true
                } else {
                    false
                }
            }
            "high_contrast" => parse_bool(v).map(|b| self.high_contrast = b).is_some(),
            "reduced_motion" => parse_bool(v).map(|b| self.reduced_motion = b).is_some(),
            "color_filter" => ColorFilterMode::parse(v).map(|m| self.color_filter = m).is_some(),
            "cursor_scale_pct" => {
                if let Ok(n) = v.parse::<u16>() {
                    self.set_cursor_scale_pct(n);
                    true
                } else {
                    false
                }
            }
            "sticky_keys" => parse_bool(v)
                .map(|b| self.keyboard.sticky_keys_enabled = b)
                .is_some(),
            "sticky_timeout_ms" => v
                .parse::<u32>()
                .ok()
                .map(|ms| self.keyboard.sticky_latch_timeout_ms = ms.min(STICKY_TIMEOUT_MAX_MS))
                .is_some(),
            "slow_keys" => parse_bool(v)
                .map(|b| self.keyboard.slow_keys_enabled = b)
                .is_some(),
            "slow_keys_delay_ms" => v
                .parse::<u32>()
                .ok()
                .map(|ms| self.keyboard.slow_keys_delay_ms = ms.min(SLOW_KEYS_DELAY_MAX_MS))
                .is_some(),
            "bounce_keys" => parse_bool(v)
                .map(|b| self.keyboard.bounce_keys_enabled = b)
                .is_some(),
            "bounce_keys_debounce_ms" => v
                .parse::<u32>()
                .ok()
                .map(|ms| self.keyboard.bounce_keys_debounce_ms = ms.min(BOUNCE_KEYS_DEBOUNCE_MAX_MS))
                .is_some(),
            "screen_reader" => ScreenReaderVerbosity::parse(v)
                .map(|lvl| self.screen_reader = lvl)
                .is_some(),
            _ => false,
        }
    }
}

impl Default for A11yConfig {
    fn default() -> Self {
        Self::standard()
    }
}

const fn bool_str(b: bool) -> &'static str {
    if b { "true" } else { "false" }
}

fn parse_bool(s: &str) -> Option<bool> {
    if s.eq_ignore_ascii_case("true") || s == "1" || s.eq_ignore_ascii_case("on") {
        Some(true)
    } else if s.eq_ignore_ascii_case("false") || s == "0" || s.eq_ignore_ascii_case("off") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_scale_clamps_to_75_200_range() {
        let mut cfg = A11yConfig::default();
        assert_eq!(cfg.font_scale_pct, 100);
        assert_eq!(cfg.set_font_scale_pct(10), FONT_SCALE_MIN);
        assert_eq!(cfg.font_scale_pct, 75);
        assert_eq!(cfg.set_font_scale_pct(350), FONT_SCALE_MAX);
        assert_eq!(cfg.font_scale_pct, 200);
        assert_eq!(cfg.set_font_scale_pct(125), 125);
        assert_eq!(cfg.step_font_scale(-100), 75);
        assert_eq!(cfg.step_font_scale(500), 200);
    }

    #[test]
    fn cursor_scale_and_keyboard_timings_clamp_properly() {
        let mut cfg = A11yConfig::default();
        assert_eq!(cfg.set_cursor_scale_pct(50), CURSOR_SCALE_MIN);
        assert_eq!(cfg.set_cursor_scale_pct(900), CURSOR_SCALE_MAX);
        cfg.set_sticky_keys(true, 99_999);
        cfg.set_slow_keys(true, 5_000);
        cfg.set_bounce_keys(true, 9_999);

        assert!(cfg.keyboard.sticky_keys_enabled);
        assert_eq!(cfg.keyboard.sticky_latch_timeout_ms, STICKY_TIMEOUT_MAX_MS);
        assert_eq!(cfg.keyboard.slow_keys_delay_ms, SLOW_KEYS_DELAY_MAX_MS);
        assert_eq!(cfg.keyboard.bounce_keys_debounce_ms, BOUNCE_KEYS_DEBOUNCE_MAX_MS);
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn validation_catches_all_out_of_range_fields_and_clamped_fixes_them() {
        let bad = A11yConfig {
            font_scale_pct: 50,
            high_contrast: true,
            reduced_motion: false,
            color_filter: ColorFilterMode::Deuteranopia,
            cursor_scale_pct: 500,
            keyboard: KeyboardAssistTiming {
                sticky_keys_enabled: true,
                sticky_latch_timeout_ms: 20_000,
                slow_keys_enabled: true,
                slow_keys_delay_ms: 4_000,
                bounce_keys_enabled: true,
                bounce_keys_debounce_ms: 3_000,
            },
            screen_reader: ScreenReaderVerbosity::Verbose,
        };
        let errs = bad.validate().expect_err("expected validation failures");
        assert_eq!(errs.len(), 5);
        assert!(errs.contains(&A11yValidationError::FontScaleOutOfRange(50)));
        assert!(errs.contains(&A11yValidationError::CursorScaleOutOfRange(500)));
        assert!(errs.contains(&A11yValidationError::StickyTimeoutOutOfRange(20_000)));
        assert!(errs.contains(&A11yValidationError::SlowKeysDelayOutOfRange(4_000)));
        assert!(errs.contains(&A11yValidationError::BounceKeysDebounceOutOfRange(3_000)));

        let fixed = bad.clamped();
        assert!(fixed.validate().is_ok());
        assert_eq!(fixed.font_scale_pct, 75);
        assert_eq!(fixed.cursor_scale_pct, 400);
        assert_eq!(fixed.keyboard.sticky_latch_timeout_ms, 10_000);
        assert_eq!(fixed.keyboard.slow_keys_delay_ms, 2_000);
        assert_eq!(fixed.keyboard.bounce_keys_debounce_ms, 2_000);
    }

    #[test]
    fn color_filter_modes_parse_and_transform_rgb() {
        for mode in ColorFilterMode::ALL {
            assert_eq!(ColorFilterMode::parse(mode.as_str()), Some(mode));
            assert!(!mode.label().is_empty());
        }
        assert_eq!(ColorFilterMode::None.apply_rgb(120, 80, 200), (120, 80, 200));
        assert!(!ColorFilterMode::None.is_active());
        assert!(ColorFilterMode::Protanopia.is_active());

        let (r, g, b) = ColorFilterMode::Monochrome.apply_rgb(200, 100, 50);
        assert_eq!(r, g);
        assert_eq!(g, b);
        assert!(r > 100 && r < 140);
    }

    #[test]
    fn screen_reader_verbosity_round_trip() {
        for lvl in ScreenReaderVerbosity::ALL {
            assert_eq!(ScreenReaderVerbosity::parse(lvl.as_str()), Some(lvl));
            assert!(!lvl.label().is_empty());
        }
        assert!(!ScreenReaderVerbosity::Off.is_enabled());
        assert!(ScreenReaderVerbosity::Terse.is_enabled());
        assert!(ScreenReaderVerbosity::Verbose.is_enabled());
    }

    #[test]
    fn kv_round_trip_and_scaled_px() {
        let mut orig = A11yConfig::high_contrast_preset();
        orig.color_filter = ColorFilterMode::Tritanopia;
        orig.set_sticky_keys(true, 1500);
        orig.set_slow_keys(true, 450);
        orig.set_bounce_keys(true, 180);
        orig.screen_reader = ScreenReaderVerbosity::Verbose;

        let pairs = orig.to_kv_pairs();
        let mut parsed = A11yConfig::default();
        for (k, v) in &pairs {
            assert!(parsed.apply_kv(k, v), "failed to apply key {}", k);
        }
        assert_eq!(parsed, orig);
        assert_eq!(orig.scaled_px(16), 20); // 16 * 125% = 20
        assert!(!parsed.apply_kv("unknown_key", "123"));
        assert!(!parsed.apply_kv("font_scale_pct", "not_a_number"));
    }
}
