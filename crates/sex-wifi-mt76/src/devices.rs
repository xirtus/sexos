// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Which MediaTek PCIe Wi-Fi chips this driver knows, and their firmware
//! files. PCI ids and file names are Linux mt76's (mt7921/pci.c,
//! mt7925/pci.c, mt792x.h).

pub const VENDOR_MEDIATEK: u16 = 0x14c3;
/// ITTIM sells an MT7922 module under its own vendor id (PCI_VENDOR_ID_ITTIM).
pub const VENDOR_ITTIM: u16 = 0x0b48;

/// The two register/firmware generations this driver speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// MT7921/MT7922/MT7920 ("connac2"): Wi-Fi 6/6E, 1 MiB BAR, L1 remap window at 0xfe24c.
    Mt7921,
    /// MT7925 ("connac3"): Wi-Fi 7, 2 MiB BAR, L1+L2 remap windows.
    Mt7925,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    pub vendor: u16,
    pub device: u16,
    pub family: Family,
    pub name: &'static str,
    /// The ROM patch (downloaded first, while the boot ROM runs).
    pub patch: &'static str,
    /// The WM RAM code (the firmware proper).
    pub ram: &'static str,
}

const fn chip(vendor: u16, device: u16, family: Family, name: &'static str, patch: &'static str, ram: &'static str) -> Chip {
    Chip { vendor, device, family, name, patch, ram }
}

pub const MT7921_PATCH: &str = "mediatek/WIFI_MT7961_patch_mcu_1_2_hdr.bin";
pub const MT7921_RAM: &str = "mediatek/WIFI_RAM_CODE_MT7961_1.bin";
pub const MT7922_PATCH: &str = "mediatek/WIFI_MT7922_patch_mcu_1_1_hdr.bin";
pub const MT7922_RAM: &str = "mediatek/WIFI_RAM_CODE_MT7922_1.bin";
pub const MT7920_PATCH: &str = "mediatek/WIFI_MT7961_patch_mcu_1a_2_hdr.bin";
pub const MT7920_RAM: &str = "mediatek/WIFI_RAM_CODE_MT7961_1a.bin";
pub const MT7925_PATCH: &str = "mediatek/mt7925/WIFI_MT7925_PATCH_MCU_1_1_hdr.bin";
pub const MT7925_RAM: &str = "mediatek/mt7925/WIFI_RAM_CODE_MT7925_1_1.bin";

use Family::*;
const MTK: u16 = VENDOR_MEDIATEK;

/// Supported chips, by PCI id.
pub const CHIPS: &[Chip] = &[
    chip(MTK, 0x7961, Mt7921, "MediaTek MT7921 Wi-Fi 6", MT7921_PATCH, MT7921_RAM),
    chip(MTK, 0x0608, Mt7921, "MediaTek MT7921K (RZ608) Wi-Fi 6E", MT7921_PATCH, MT7921_RAM),
    chip(MTK, 0x7922, Mt7921, "MediaTek MT7922 Wi-Fi 6E", MT7922_PATCH, MT7922_RAM),
    chip(VENDOR_ITTIM, 0x7922, Mt7921, "MediaTek MT7922 Wi-Fi 6E (ITTIM)", MT7922_PATCH, MT7922_RAM),
    chip(MTK, 0x0616, Mt7921, "MediaTek MT7922 (RZ616) Wi-Fi 6E", MT7922_PATCH, MT7922_RAM),
    chip(MTK, 0x7920, Mt7921, "MediaTek MT7920 Wi-Fi 6", MT7920_PATCH, MT7920_RAM),
    chip(MTK, 0x7925, Mt7925, "MediaTek MT7925 Wi-Fi 7", MT7925_PATCH, MT7925_RAM),
    chip(MTK, 0x0717, Mt7925, "MediaTek MT7925 (RZ717) Wi-Fi 7", MT7925_PATCH, MT7925_RAM),
];

/// Chips Linux drives that this driver does not yet: different DMA layouts
/// (MT7902), or a different reset and DMA path (MT7927/MT7928 Wi-Fi 7).
pub const LATER: &[(u16, u16, &str)] = &[
    (MTK, 0x7902, "MediaTek MT7902 Wi-Fi 6E"),
    (MTK, 0x7927, "MediaTek MT7927 Wi-Fi 7"),
    (MTK, 0x6639, "MediaTek MT7927 Wi-Fi 7"),
    (MTK, 0x0738, "MediaTek MT7927 Wi-Fi 7"),
    (MTK, 0x7928, "MediaTek MT7928 Wi-Fi 7"),
    (MTK, 0x7935, "MediaTek MT7928 Wi-Fi 7"),
];

/// The chip for a PCI vendor/device pair, if this driver handles it.
pub fn identify(vendor: u16, device: u16) -> Option<Chip> {
    CHIPS.iter().copied().find(|c| c.vendor == vendor && c.device == device)
}

/// The chip after reading its id register (`chip_id` already corrected for
/// the bond strap, see `power::identify`): an MT7920 needs the MT7920 files.
pub fn refine(c: Chip, chip_id: u16) -> Chip {
    if c.family == Mt7921 && chip_id == 0x7920 && c.device != 0x7920 {
        if let Some(t) = CHIPS.iter().find(|t| t.device == 0x7920) { return *t; }
    }
    c
}

/// The revision word Linux logs as "ASIC revision": chip id in the high half,
/// the low byte of HW_REV below.
pub fn revision(chip_id: u16, hw_rev: u32) -> u32 { (chip_id as u32) << 16 | (hw_rev & 0xff) }
