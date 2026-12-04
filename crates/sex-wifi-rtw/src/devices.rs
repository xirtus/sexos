// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Which Realtek PCIe Wi-Fi chips this driver knows, and their firmware files.

pub const VENDOR_REALTEK: u16 = 0x10ec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipId {
    Rtl8852c,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    pub id: ChipId,
    pub device: u16,
    pub name: &'static str,
    /// Firmware files to try, newest format first (paths under the firmware
    /// pack, the same names linux-firmware uses).
    pub firmware: &'static [&'static str],
    /// Bytes per firmware-download packet (FWDL_SECTION_PER_PKT_LEN on AX chips).
    pub fwdl_part_size: u32,
}

pub const RTL8852CE: Chip = Chip {
    id: ChipId::Rtl8852c,
    device: 0xc852,
    name: "Realtek RTL8852CE Wi-Fi 6E",
    firmware: &["rtw89/rtw8852c_fw-2.bin", "rtw89/rtw8852c_fw-1.bin", "rtw89/rtw8852c_fw.bin"],
    fwdl_part_size: 2020,
};

pub const CHIPS: &[Chip] = &[RTL8852CE];

/// The chip for a PCI vendor/device pair, if this driver handles it.
/// (The MediaTek MT7925 in other Strix Halo laptops is a different driver.)
pub fn identify(vendor: u16, device: u16) -> Option<Chip> {
    if vendor != VENDOR_REALTEK { return None; }
    CHIPS.iter().copied().find(|c| c.device == device)
}

/// The chip cut read from SYS_CFG1 (0 = A-cut, 1 = B-cut, ...). Firmware files
/// carry one image per cut; `fw::Container::select` picks by it.
pub fn chip_cut(sys_cfg1: u32) -> u8 {
    ((sys_cfg1 & crate::regs::CHIP_VER_MASK) >> crate::regs::CHIP_VER_SHIFT) as u8
}
