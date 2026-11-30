// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Pointer settings from the Shell to the Input service.
//!
//! The person picks trackpad and mouse behaviour in Tatami (`pointer.*` keys in
//! `sex-config`). Files keeps them; the Shell sees a change (`config_watch`) and sends
//! the whole set to Input in one message on its Input route
//! ([`crate::shell_ready::SLOT_SHELL_INPUT_READY`]). Input takes it from the Shell
//! alone and applies it to the touchpad's gesture recognizer and to USB mice at once.

/// Shell → Input: arg0 = [`Settings::encode`]. No reply. (0x50F3 is `power::OP_DEVICE_SLEEP`,
/// 0x50F4 `power::OP_DISPLAY_BACKLIGHT`.)
pub const OP_POINTER_SETTINGS: u64 = 0x50F5;

/// Speeds are tenths of the built-in default (10 = as shipped, 1..=20).
pub const SPEED_DEFAULT: u8 = 10;
pub const SPEED_MAX: u8 = 20;
/// Acceleration 0 (off) ..= 10; 5 is the built-in curve.
pub const ACCEL_DEFAULT: u8 = 5;
pub const ACCEL_MAX: u8 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub trackpad_speed: u8,
    pub trackpad_accel: u8,
    pub scroll_speed: u8,
    pub mouse_speed: u8,
    /// Content follows the fingers (two-finger scroll).
    pub natural_scroll: bool,
    pub tap_to_click: bool,
    /// Three-finger swipes and pinch to zoom.
    pub gestures: bool,
}

impl Settings {
    pub const DEFAULT: Self = Self {
        trackpad_speed: SPEED_DEFAULT,
        trackpad_accel: ACCEL_DEFAULT,
        scroll_speed: SPEED_DEFAULT,
        mouse_speed: SPEED_DEFAULT,
        natural_scroll: true,
        tap_to_click: true,
        gestures: true,
    };

    pub fn encode(&self) -> u64 {
        self.trackpad_speed as u64
            | (self.trackpad_accel as u64) << 8
            | (self.scroll_speed as u64) << 16
            | (self.mouse_speed as u64) << 24
            | (self.natural_scroll as u64) << 32
            | (self.tap_to_click as u64) << 33
            | (self.gestures as u64) << 34
            | 1 << 63
    }

    /// `None` for a word that is not one [`Settings::encode`] makes.
    pub fn decode(w: u64) -> Option<Self> {
        if w >> 63 != 1 || (w >> 35) & ((1 << 28) - 1) != 0 { return None; }
        let b = |s: u32| (w >> s) as u8;
        let s = Self {
            trackpad_speed: b(0),
            trackpad_accel: b(8),
            scroll_speed: b(16),
            mouse_speed: b(24),
            natural_scroll: w >> 32 & 1 == 1,
            tap_to_click: w >> 33 & 1 == 1,
            gestures: w >> 34 & 1 == 1,
        };
        let speed = |v: u8| (1..=SPEED_MAX).contains(&v);
        (speed(s.trackpad_speed) && speed(s.scroll_speed) && speed(s.mouse_speed) && s.trackpad_accel <= ACCEL_MAX).then_some(s)
    }
}

/// Scales relative mouse motion by `speed` tenths, keeping the sub-pixel remainder
/// so slow motion is not lost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseGain { rem: (i32, i32) }

impl MouseGain {
    pub const fn new() -> Self { Self { rem: (0, 0) } }
    pub fn scale(&mut self, speed: u8, dx: i16, dy: i16) -> (i16, i16) {
        let s = speed.clamp(1, SPEED_MAX) as i32;
        if s == SPEED_DEFAULT as i32 { return (dx, dy); }
        let one = |d: i16, rem: &mut i32| {
            let t = d as i32 * s + *rem;
            let out = t / SPEED_DEFAULT as i32;
            *rem = t - out * SPEED_DEFAULT as i32;
            out.clamp(i16::MIN as i32, i16::MAX as i32) as i16
        };
        (one(dx, &mut self.rem.0), one(dy, &mut self.rem.1))
    }
}
