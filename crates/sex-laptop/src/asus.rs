// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! ASUS laptop controls over WMI: thermal (fan) profiles, battery charge limit, fan
//! speeds, keyboard backlight and hotkeys. Written for the TUF A14 (FA401, AMD Strix
//! Halo); the same interface covers most ASUS laptops since about 2012.
//!
//! ASUS firmware has one WMI method block, GUID `97845ED0-...` (`WMNB` on every DSDT seen
//! so far), called as `WMNB(0, method, args)`. `method` is four ASCII letters read as a
//! little-endian word (`DSTS` reads a device, `DEVS` sets one, `INIT` says an OS driver is
//! present), and `args` is a buffer of 32-bit words: the device id, then its value. Device
//! ids name each feature: `0x0012_0075` the thermal policy, `0x0012_0057` the charge
//! limit, `0x0005_0021` the keyboard light, `0x0011_0013` the CPU fan.
//!
//! A device read answers a status word: bit 16 says the device exists, the low bits hold
//! its value. A set answers 1 when the firmware took it. `0xFFFF_FFFE` means the firmware
//! does not know the method at all; older machines then answer to `DCTS` instead of `DSTS`.
//!
//! Hotkeys come as WMI events on GUID `0B3CBB35-...`: the firmware raises `Notify(dev,
//! 0xFF)` and `_WED(0xFF)` answers the key code.
//!
//! The protocol facts match Linux's `asus-wmi` and `asus-nb-wmi` (read for behaviour);
//! nothing here is Linux code. Everything goes through [`Firmware`], so it is tested on
//! the host against a simulated machine and `servers/sexacpi` supplies the AML call.

use crate::profile::Profile;
use crate::wmi::guid;

/// The method block (`WMNB`).
pub const GUID_MGMT: [u8; 16] = guid("97845ED0-4E6D-11DE-8A39-0800200C9A66");
/// The hotkey event block.
pub const GUID_EVENT: [u8; 16] = guid("0B3CBB35-E3C2-45ED-91C2-4C5A6D195D1C");
/// The notify value hotkeys come with, and `_WED`'s argument.
pub const EVENT_NOTIFY: u8 = 0xFF;

/// A method id: four letters, little-endian.
pub const fn method(name: &[u8; 4]) -> u32 { u32::from_le_bytes(*name) }

pub const INIT: u32 = method(b"INIT");
pub const SPEC: u32 = method(b"SPEC");
pub const DSTS: u32 = method(b"DSTS");
pub const DCTS: u32 = method(b"DCTS");
pub const DEVS: u32 = method(b"DEVS");

/// The answer to a method the firmware does not have.
pub const UNSUPPORTED: u32 = 0xFFFF_FFFE;
/// A device read: the device exists.
pub const PRESENT: u32 = 1 << 16;

pub mod dev {
    /// Thermal policy on TUF/ROG machines: 0 balanced, 1 performance, 2 quiet.
    pub const THERMAL_POLICY: u32 = 0x0012_0075;
    /// Thermal policy on Vivobook-style machines: 0 balanced, 1 quiet, 2 performance.
    pub const THERMAL_POLICY_VIVO: u32 = 0x0011_0019;
    /// Battery charge stop, in percent (relative state of charge).
    pub const CHARGE_LIMIT: u32 = 0x0012_0057;
    /// Keyboard backlight: level 0-3 in bits 6:0; a set needs bit 7.
    pub const KBD_LIGHT: u32 = 0x0005_0021;
    /// Fan speeds: bits 15:0 are hundreds of RPM.
    pub const CPU_FAN: u32 = 0x0011_0013;
    pub const GPU_FAN: u32 = 0x0011_0014;
    pub const MID_FAN: u32 = 0x0011_0031;
}

pub const KBD_MAX: u8 = 3;
/// Charge limits ASUS firmware accepts.
pub const CHARGE_MIN: u8 = 20;

/// Where `WMNB` is: `servers/sexacpi` evaluates `WMNB(0, method, args)` with `args` as
/// six little-endian words (24 bytes, the size firmware is written for).
pub trait Firmware {
    /// The answer word, or `None` when the call failed or answered nothing usable.
    fn call(&mut self, method: u32, args: [u32; 6]) -> Option<u32>;
}

/// The argument buffer as bytes.
pub fn args_bytes(args: [u32; 6]) -> [u8; 24] {
    let mut out = [0u8; 24];
    for (i, a) in args.iter().enumerate() { out[4 * i..4 * i + 4].copy_from_slice(&a.to_le_bytes()); }
    out
}

/// Which thermal policy device the machine has, and so what its values mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy { Tuf, Vivo }

/// The firmware's thermal modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Balanced, Performance, Quiet }

impl Mode {
    pub fn name(self) -> &'static str {
        match self { Mode::Balanced => "balanced", Mode::Performance => "performance", Mode::Quiet => "quiet" }
    }
    pub fn for_profile(p: Profile) -> Self {
        match p { Profile::Performance => Mode::Performance, Profile::Balanced => Mode::Balanced, Profile::Saver => Mode::Quiet }
    }
    /// The next mode for the fan key (Fn+F5): balanced, performance, quiet, balanced.
    pub fn next(self) -> Self {
        match self { Mode::Balanced => Mode::Performance, Mode::Performance => Mode::Quiet, Mode::Quiet => Mode::Balanced }
    }
}

impl Policy {
    pub fn device(self) -> u32 { match self { Policy::Tuf => dev::THERMAL_POLICY, Policy::Vivo => dev::THERMAL_POLICY_VIVO } }
    pub fn value(self, m: Mode) -> u32 {
        match (self, m) {
            (_, Mode::Balanced) => 0,
            (Policy::Tuf, Mode::Performance) | (Policy::Vivo, Mode::Quiet) => 1,
            (Policy::Tuf, Mode::Quiet) | (Policy::Vivo, Mode::Performance) => 2,
        }
    }
    pub fn mode(self, v: u32) -> Option<Mode> {
        [Mode::Balanced, Mode::Performance, Mode::Quiet].into_iter().find(|m| self.value(*m) == v)
    }
}

/// What the machine has, found once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Inventory {
    /// `DSTS`, or `DCTS` on older firmware.
    pub read_method: u32,
    /// The firmware's WMI specification version (`SPEC`), when it answers.
    pub spec: Option<u32>,
    pub policy: Option<Policy>,
    pub charge_limit: bool,
    pub kbd_light: bool,
    /// CPU, GPU, middle fan.
    pub fans: [bool; 3],
}

pub const FANS: [(u32, &str); 3] = [(dev::CPU_FAN, "cpu"), (dev::GPU_FAN, "gpu"), (dev::MID_FAN, "mid")];

fn ok(v: Option<u32>) -> Option<u32> { v.filter(|v| *v != UNSUPPORTED) }

/// Reads a device's status word (`None` when absent).
pub fn read(fw: &mut impl Firmware, inv: &Inventory, device: u32) -> Option<u32> {
    ok(fw.call(inv.read_method, [device, 0, 0, 0, 0, 0])).filter(|v| v & PRESENT != 0)
}

/// Sets a device; true when the firmware answered 1.
pub fn set(fw: &mut impl Firmware, device: u32, value: u32) -> bool {
    fw.call(DEVS, [device, value, 0, 0, 0, 0]) == Some(1)
}

/// Says hello (`INIT`), picks the read method and finds the controls. `None` when the
/// method block answers nothing at all.
pub fn probe(fw: &mut impl Firmware) -> Option<Inventory> {
    let init = fw.call(INIT, [0; 6]);
    let spec = ok(fw.call(SPEC, [0, 9, 0, 0, 0, 0]));
    // Older firmware does not know DSTS and answers "unsupported" for any device.
    let read_method = if fw.call(DSTS, [dev::KBD_LIGHT, 0, 0, 0, 0, 0]) == Some(UNSUPPORTED) { DCTS } else { DSTS };
    let mut inv = Inventory { read_method, spec, ..Inventory::default() };
    let present = |fw: &mut _, inv: &Inventory, d| read(fw, inv, d).is_some();
    inv.policy = if present(fw, &inv, dev::THERMAL_POLICY) { Some(Policy::Tuf) }
        else if present(fw, &inv, dev::THERMAL_POLICY_VIVO) { Some(Policy::Vivo) } else { None };
    inv.charge_limit = present(fw, &inv, dev::CHARGE_LIMIT);
    inv.kbd_light = present(fw, &inv, dev::KBD_LIGHT);
    for (i, (d, _)) in FANS.iter().enumerate() { inv.fans[i] = present(fw, &inv, *d); }
    let any = inv.policy.is_some() || inv.charge_limit || inv.kbd_light || inv.fans.iter().any(|f| *f);
    (init.is_some() || any).then_some(inv)
}

/// Sets the thermal mode; the firmware moves fans and power limits with it.
pub fn set_mode(fw: &mut impl Firmware, inv: &Inventory, m: Mode) -> bool {
    match inv.policy { Some(p) => set(fw, p.device(), p.value(m)), None => false }
}

/// The charge stop for a `CTL_CHARGE` value: 55..=100 is a stop percent; modes map to
/// what ASUS offers (full, 80 % "balanced", 60 % "maximum lifespan").
pub fn charge_stop(value: u8) -> Option<u8> {
    match value {
        0 | 1 => Some(100),  // standard, express
        2 => Some(80),       // adaptive
        3 => Some(60),       // mostly on AC
        55..=100 => Some(value),
        _ => None,
    }
}

pub fn set_charge_limit(fw: &mut impl Firmware, inv: &Inventory, percent: u8) -> bool {
    inv.charge_limit && (CHARGE_MIN..=100).contains(&percent) && set(fw, dev::CHARGE_LIMIT, percent as u32)
}

/// The keyboard light level (0..=3). Firmware answers 0x8000 for "off, never set".
pub fn kbd_level(fw: &mut impl Firmware, inv: &Inventory) -> Option<u8> {
    if !inv.kbd_light { return None; }
    let v = read(fw, inv, dev::KBD_LIGHT)?;
    Some(((v & 0x7F) as u8).min(KBD_MAX))
}

pub fn set_kbd_level(fw: &mut impl Firmware, inv: &Inventory, level: u8) -> bool {
    inv.kbd_light && set(fw, dev::KBD_LIGHT, 0x80 | level.min(KBD_MAX) as u32)
}

/// Fan speeds in RPM, CPU/GPU/middle; `None` for a fan the machine lacks.
pub fn fan_rpm(fw: &mut impl Firmware, inv: &Inventory) -> [Option<u32>; 3] {
    let mut out = [None; 3];
    for (i, (d, _)) in FANS.iter().enumerate() {
        if inv.fans[i] { out[i] = read(fw, inv, *d).map(|v| (v & 0xFFFF) * 100); }
    }
    out
}

/// Hotkeys (event codes in `_WED`'s answer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    BrightnessUp,
    BrightnessDown,
    VolumeUp,
    VolumeDown,
    Mute,
    MicMute,
    TouchpadToggle,
    KbdLightUp,
    KbdLightDown,
    KbdLightToggle,
    /// Fn+F5: next thermal mode.
    FanMode,
    /// Armoury Crate / ROG key.
    Armoury,
    Airplane,
    /// Not mapped; logged so the A14's own codes can be added.
    Other(u16),
}

impl Key {
    pub fn decode(code: u32) -> Option<Self> {
        let c = (code & 0xFFFF) as u16;
        Some(match c {
            0 | 0xFF => return None,
            0x10..=0x1F => Key::BrightnessUp,
            0x20..=0x2E => Key::BrightnessDown,
            0x30 => Key::VolumeUp,
            0x31 => Key::VolumeDown,
            0x32 => Key::Mute,
            0x38 => Key::Armoury,
            0x6B => Key::TouchpadToggle,
            0x7C => Key::MicMute,
            0x88 => Key::Airplane,
            0x99 | 0xAE => Key::FanMode,
            0xC4 => Key::KbdLightUp,
            0xC5 => Key::KbdLightDown,
            0xC7 => Key::KbdLightToggle,
            _ => Key::Other(c),
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Key::BrightnessUp => "brightness_up",
            Key::BrightnessDown => "brightness_down",
            Key::VolumeUp => "volume_up",
            Key::VolumeDown => "volume_down",
            Key::Mute => "mute",
            Key::MicMute => "mic_mute",
            Key::TouchpadToggle => "touchpad_toggle",
            Key::KbdLightUp => "kbd_light_up",
            Key::KbdLightDown => "kbd_light_down",
            Key::KbdLightToggle => "kbd_light_toggle",
            Key::FanMode => "fan_mode",
            Key::Armoury => "armoury",
            Key::Airplane => "airplane",
            Key::Other(_) => "other",
        }
    }
}

/// The keyboard light after a light key: up/down step, toggle goes off or back to `last_on`.
pub fn kbd_after(key: Key, level: u8, last_on: u8) -> Option<u8> {
    match key {
        Key::KbdLightUp => Some((level + 1).min(KBD_MAX)),
        Key::KbdLightDown => Some(level.saturating_sub(1)),
        Key::KbdLightToggle => Some(if level == 0 { last_on.clamp(1, KBD_MAX) } else { 0 }),
        _ => None,
    }
}

/// A simulated ASUS machine, for the tests here and in `servers/sexacpi`'s host gate.
pub mod sim {
    use super::*;

    #[derive(Clone, Debug)]
    pub struct Machine {
        pub old_firmware: bool,
        pub policy: Option<Policy>,
        pub thermal: u32,
        pub charge: Option<u32>,
        /// Raw keyboard status low bits (0x8000 = never set).
        pub kbd: Option<u32>,
        pub fans: [Option<u32>; 3],
        pub inited: bool,
        pub calls: usize,
    }

    impl Machine {
        /// A TUF A14-like machine: TUF policy, charge limit, keyboard light, two fans.
        pub fn tuf_a14() -> Self {
            Self { old_firmware: false, policy: Some(Policy::Tuf), thermal: 0, charge: Some(100), kbd: Some(0x8000),
                fans: [Some(31), Some(28), None], inited: false, calls: 0 }
        }
    }

    impl Firmware for Machine {
        fn call(&mut self, m: u32, a: [u32; 6]) -> Option<u32> {
            self.calls += 1;
            let read = if self.old_firmware { DCTS } else { DSTS };
            let p = |v: Option<u32>| Some(v.map_or(0, |v| PRESENT | v));
            match m {
                INIT => { self.inited = true; Some(1) }
                SPEC => Some(0x0008_0000),
                _ if m == read => match a[0] {
                    d if Some(d) == self.policy.map(Policy::device) => p(Some(self.thermal)),
                    dev::CHARGE_LIMIT => p(self.charge),
                    dev::KBD_LIGHT => p(self.kbd),
                    dev::CPU_FAN => p(self.fans[0]),
                    dev::GPU_FAN => p(self.fans[1]),
                    dev::MID_FAN => p(self.fans[2]),
                    _ => Some(0),
                },
                DEVS => match a[0] {
                    d if Some(d) == self.policy.map(Policy::device) && a[1] <= 2 => { self.thermal = a[1]; Some(1) }
                    dev::CHARGE_LIMIT if self.charge.is_some() => { self.charge = Some(a[1]); Some(1) }
                    dev::KBD_LIGHT if self.kbd.is_some() && a[1] & 0x80 != 0 => { self.kbd = Some(a[1] & 0x7F); Some(1) }
                    _ => Some(0),
                },
                _ => Some(UNSUPPORTED),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sim::Machine;
    use super::*;

    #[test]
    fn method_ids_are_ascii() {
        assert_eq!(DSTS, 0x5354_5344);
        assert_eq!(DEVS, 0x5356_4544);
        assert_eq!(INIT, 0x5449_4E49);
        assert_eq!(DCTS, 0x5354_4344);
        let b = args_bytes([dev::KBD_LIGHT, 0x83, 0, 0, 0, 0]);
        assert_eq!(&b[..8], &[0x21, 0x00, 0x05, 0x00, 0x83, 0, 0, 0]);
        // As it appears in an ASUS DSDT `_WDG` buffer.
        assert_eq!(&GUID_MGMT[..4], &[0xD0, 0x5E, 0x84, 0x97]);
    }

    #[test]
    fn probe_tuf() {
        let mut m = Machine::tuf_a14();
        let inv = probe(&mut m).unwrap();
        assert!(m.inited);
        assert_eq!(inv.read_method, DSTS);
        assert_eq!(inv.policy, Some(Policy::Tuf));
        assert!(inv.charge_limit && inv.kbd_light);
        assert_eq!(inv.fans, [true, true, false]);
        assert_eq!(fan_rpm(&mut m, &inv), [Some(3100), Some(2800), None]);
    }

    #[test]
    fn old_firmware_reads_with_dcts() {
        let mut m = Machine { old_firmware: true, ..Machine::tuf_a14() };
        let inv = probe(&mut m).unwrap();
        assert_eq!(inv.read_method, DCTS);
        assert!(inv.kbd_light);
    }

    #[test]
    fn thermal_modes() {
        let mut m = Machine::tuf_a14();
        let inv = probe(&mut m).unwrap();
        assert!(set_mode(&mut m, &inv, Mode::for_profile(Profile::Saver)));
        assert_eq!(m.thermal, 2);
        assert!(set_mode(&mut m, &inv, Mode::Performance));
        assert_eq!(m.thermal, 1);
        assert_eq!(Mode::Balanced.next().next().next(), Mode::Balanced);
        let mut v = Machine { policy: Some(Policy::Vivo), ..Machine::tuf_a14() };
        let inv = probe(&mut v).unwrap();
        assert_eq!(inv.policy, Some(Policy::Vivo));
        assert!(set_mode(&mut v, &inv, Mode::Quiet));
        assert_eq!(v.thermal, 1);
        assert_eq!(Policy::Vivo.mode(2), Some(Mode::Performance));
        let mut none = Machine { policy: None, ..Machine::tuf_a14() };
        let inv = probe(&mut none).unwrap();
        assert!(!set_mode(&mut none, &inv, Mode::Quiet));
    }

    #[test]
    fn charge_limit() {
        let mut m = Machine::tuf_a14();
        let inv = probe(&mut m).unwrap();
        assert_eq!(charge_stop(2), Some(80));
        assert_eq!(charge_stop(70), Some(70));
        assert_eq!(charge_stop(4), None);
        assert!(set_charge_limit(&mut m, &inv, 80));
        assert_eq!(m.charge, Some(80));
        assert!(!set_charge_limit(&mut m, &inv, 5));
        assert_eq!(m.charge, Some(80));
    }

    #[test]
    fn keyboard_light() {
        let mut m = Machine::tuf_a14();
        let inv = probe(&mut m).unwrap();
        assert_eq!(kbd_level(&mut m, &inv), Some(0)); // 0x8000: never set
        assert!(set_kbd_level(&mut m, &inv, 9));
        assert_eq!(kbd_level(&mut m, &inv), Some(3));
        assert_eq!(kbd_after(Key::KbdLightUp, 3, 2), Some(3));
        assert_eq!(kbd_after(Key::KbdLightDown, 0, 2), Some(0));
        assert_eq!(kbd_after(Key::KbdLightToggle, 2, 2), Some(0));
        assert_eq!(kbd_after(Key::KbdLightToggle, 0, 2), Some(2));
        assert_eq!(kbd_after(Key::KbdLightToggle, 0, 0), Some(1));
        let mut bare = Machine { kbd: None, ..Machine::tuf_a14() };
        let inv = probe(&mut bare).unwrap();
        assert_eq!(kbd_level(&mut bare, &inv), None);
        assert!(!set_kbd_level(&mut bare, &inv, 1));
    }

    #[test]
    fn hotkeys() {
        assert_eq!(Key::decode(0xC4), Some(Key::KbdLightUp));
        assert_eq!(Key::decode(0x1_0099), Some(Key::FanMode));
        assert_eq!(Key::decode(0x15), Some(Key::BrightnessUp));
        assert_eq!(Key::decode(0x2E), Some(Key::BrightnessDown));
        assert_eq!(Key::decode(0xFF), None);
        assert_eq!(Key::decode(0x5D), Some(Key::Other(0x5D)));
    }

    #[test]
    fn nothing_answers() {
        struct Dead;
        impl Firmware for Dead { fn call(&mut self, _: u32, _: [u32; 6]) -> Option<u32> { None } }
        assert_eq!(probe(&mut Dead), None);
    }
}
