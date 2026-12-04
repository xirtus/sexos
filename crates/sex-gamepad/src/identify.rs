// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Which protocol a controller speaks, from what the bus tells about it.

use crate::Kind;

/// How a controller's reports are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// Xbox One / Series over USB: Microsoft's Game Input Protocol on a vendor interface.
    Gip,
    /// Xbox 360 wired controllers (and the many pads that copy them).
    X360,
    DualSense,
    DualShock4,
    /// A HID gamepad or joystick, read through its report descriptor.
    Hid,
}

impl Protocol {
    pub fn kind(self) -> Kind {
        match self {
            Protocol::Gip => Kind::XboxOne,
            Protocol::X360 => Kind::Xbox360,
            Protocol::DualSense => Kind::DualSense,
            Protocol::DualShock4 => Kind::DualShock4,
            Protocol::Hid => Kind::Generic,
        }
    }
}

pub const SONY: u16 = 0x054C;
pub const MICROSOFT: u16 = 0x045E;
/// DualSense, DualSense Edge.
pub const DUALSENSE: &[u16] = &[0x0CE6, 0x0DF2];
/// DualShock 4 (first and second model) and its USB wireless adapter.
pub const DUALSHOCK4: &[u16] = &[0x05C4, 0x09CC, 0x0BA0];

/// A Sony controller, by USB or Bluetooth device id.
pub fn sony(vendor: u16, product: u16) -> Option<Protocol> {
    if vendor != SONY { return None; }
    if DUALSENSE.contains(&product) { return Some(Protocol::DualSense); }
    if DUALSHOCK4.contains(&product) { return Some(Protocol::DualShock4); }
    None
}

/// A USB interface: its device's ids and the interface's class, subclass and protocol.
/// `Hid` means "a HID interface that may be a gamepad": the caller checks its report
/// descriptor with [`crate::generic::parse`].
pub fn usb(vendor: u16, product: u16, class: u8, sub: u8, proto: u8) -> Option<Protocol> {
    match (class, sub, proto) {
        (0xFF, 0x47, 0xD0) => Some(Protocol::Gip),
        (0xFF, 0x5D, 0x01) => Some(Protocol::X360),
        (0x03, _, _) => Some(sony(vendor, product).unwrap_or(Protocol::Hid)),
        _ => None,
    }
}

/// A Bluetooth device, by the name it gives (Sony controllers do not say their ids
/// before SDP; these names are theirs).
pub fn bluetooth_name(name: &str) -> Option<Protocol> {
    match name {
        "DualSense Wireless Controller" | "DualSense Edge Wireless Controller" => Some(Protocol::DualSense),
        "Wireless Controller" => Some(Protocol::DualShock4),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usb_interfaces() {
        assert_eq!(usb(0x045E, 0x0B12, 0xFF, 0x47, 0xD0), Some(Protocol::Gip));
        assert_eq!(usb(0x045E, 0x028E, 0xFF, 0x5D, 0x01), Some(Protocol::X360));
        // The 360's headset and wireless receiver interfaces are not pads.
        assert_eq!(usb(0x045E, 0x028E, 0xFF, 0x5D, 0x03), None);
        assert_eq!(usb(0x054C, 0x0CE6, 3, 0, 0), Some(Protocol::DualSense));
        assert_eq!(usb(0x054C, 0x09CC, 3, 0, 0), Some(Protocol::DualShock4));
        assert_eq!(usb(0x046D, 0xC216, 3, 0, 0), Some(Protocol::Hid));
        assert_eq!(usb(0x046D, 0xC216, 8, 6, 0x50), None);
    }
    #[test]
    fn bluetooth_names() {
        assert_eq!(bluetooth_name("DualSense Wireless Controller"), Some(Protocol::DualSense));
        assert_eq!(bluetooth_name("Wireless Controller"), Some(Protocol::DualShock4));
        assert_eq!(bluetooth_name("Govee"), None);
    }
}
