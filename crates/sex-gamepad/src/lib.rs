// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Game controllers, without the bus. A USB or Bluetooth driver feeds a controller's
//! reports in; one standard state comes out, whatever the controller:
//!
//! - [`State`]: the buttons of SDL's standard game controller layout (A south, B east,
//!   X west, Y north, ...) as bits, two sticks (-32768..=32767, Y grows downward) and
//!   two triggers (0..=32767). SDL's game controller API reads it unchanged.
//! - [`identify`]: which protocol a USB interface or Bluetooth device speaks.
//! - [`xbox`]: Xbox One / Series controllers (GIP) and Xbox 360 controllers over USB.
//! - [`sony`]: DualSense and DualShock 4, over USB and over Bluetooth.
//! - [`generic`]: any HID gamepad or joystick, read through its report descriptor.
//! - [`Out`]: rumble and light, encoded for each protocol.
//!
//! Everything here is pure and host-tested: hostile reports and descriptors are
//! bounded, and a report that is not what the protocol says is dropped.
#![cfg_attr(not(test), no_std)]

pub mod crc;
pub mod generic;
pub mod identify;
pub mod sony;
pub mod xbox;

/// Buttons, as bits of [`State::buttons`]: bit n is SDL's `SDL_GameControllerButton` n.
pub mod button {
    pub const A: u32 = 1 << 0;
    pub const B: u32 = 1 << 1;
    pub const X: u32 = 1 << 2;
    pub const Y: u32 = 1 << 3;
    pub const BACK: u32 = 1 << 4;
    pub const GUIDE: u32 = 1 << 5;
    pub const START: u32 = 1 << 6;
    pub const LEFT_STICK: u32 = 1 << 7;
    pub const RIGHT_STICK: u32 = 1 << 8;
    pub const LEFT_SHOULDER: u32 = 1 << 9;
    pub const RIGHT_SHOULDER: u32 = 1 << 10;
    pub const UP: u32 = 1 << 11;
    pub const DOWN: u32 = 1 << 12;
    pub const LEFT: u32 = 1 << 13;
    pub const RIGHT: u32 = 1 << 14;
    /// Share (Xbox Series), Create is BACK; the DualSense's mute button.
    pub const MISC: u32 = 1 << 15;
    pub const PADDLE1: u32 = 1 << 16;
    pub const PADDLE2: u32 = 1 << 17;
    pub const PADDLE3: u32 = 1 << 18;
    pub const PADDLE4: u32 = 1 << 19;
    pub const TOUCHPAD: u32 = 1 << 20;
    /// Every button bit.
    pub const ALL: u32 = (1 << 21) - 1;
}

/// The controller families this crate decodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Xbox360 = 1,
    XboxOne = 2,
    DualSense = 3,
    DualShock4 = 4,
    Generic = 5,
}

impl Kind {
    pub fn from_u8(v: u8) -> Option<Kind> {
        Some(match v { 1 => Kind::Xbox360, 2 => Kind::XboxOne, 3 => Kind::DualSense, 4 => Kind::DualShock4, 5 => Kind::Generic, _ => return None })
    }
    pub fn name(self) -> &'static str {
        match self {
            Kind::Xbox360 => "Xbox 360 Controller",
            Kind::XboxOne => "Xbox Controller",
            Kind::DualSense => "DualSense Wireless Controller",
            Kind::DualShock4 => "DualShock 4 Wireless Controller",
            Kind::Generic => "Gamepad",
        }
    }
}

/// One controller's input at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// [`button`] bits.
    pub buttons: u32,
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
    /// 0 released ..= 32767 fully pulled.
    pub left_trigger: i16,
    pub right_trigger: i16,
}

/// Battery, when the controller reports one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery { pub percent: u8, pub charging: bool }

/// What a controller is asked to do: rumble (each motor 0..=65535, low frequency
/// = the heavy left motor) and, where it has one, the light bar colour and player
/// number (1..=4; 0 leaves the player lights off).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Out { pub low: u16, pub high: u16, pub rgb: Option<[u8; 3]>, pub player: u8 }

/// An 8-bit stick axis (0..=255, 128 centred) as -32768..=32767 (centre reads 128, as
/// SDL's own drivers read it).
pub fn axis_u8(v: u8) -> i16 { (v as i32 * 257 - 32768) as i16 }
/// An 8-bit trigger (0..=255) as 0..=32767.
pub fn trigger_u8(v: u8) -> i16 { (v as i32 * 32767 / 255) as i16 }
/// A trigger read as 0..=max, as 0..=32767.
pub fn trigger_scaled(v: u32, max: u32) -> i16 { if max == 0 { 0 } else { (v.min(max) as u64 * 32767 / max as u64) as i16 } }
/// A stick Y axis that grows upward, as one that grows downward.
pub fn flip(v: i16) -> i16 { (-(v as i32) - 1).clamp(-32768, 32767) as i16 }

/// A hat switch value (0 north, clockwise in eighths; anything else centred) as
/// d-pad button bits.
pub fn hat(v: u8) -> u32 {
    use button::*;
    match v {
        0 => UP, 1 => UP | RIGHT, 2 => RIGHT, 3 => RIGHT | DOWN,
        4 => DOWN, 5 => DOWN | LEFT, 6 => LEFT, 7 => LEFT | UP,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn axes_scale_to_the_full_range() {
        assert_eq!(axis_u8(0), -32768);
        assert_eq!(axis_u8(128), 128);
        assert_eq!(axis_u8(255), 32767);
        assert_eq!(trigger_u8(0), 0);
        assert_eq!(trigger_u8(255), 32767);
        assert_eq!(trigger_scaled(1023, 1023), 32767);
        assert_eq!(trigger_scaled(5000, 1023), 32767);
        assert_eq!(flip(32767), -32768);
        assert_eq!(flip(-32768), 32767);
        assert_eq!(flip(0), -1);
    }
    #[test]
    fn hat_directions() {
        assert_eq!(hat(0), button::UP);
        assert_eq!(hat(3), button::RIGHT | button::DOWN);
        assert_eq!(hat(8), 0);
        assert_eq!(hat(15), 0);
    }
}
