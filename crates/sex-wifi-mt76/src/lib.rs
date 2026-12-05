// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! MediaTek Wi-Fi 6/6E/7 PCIe for SexOS: the MT7921/MT7922/MT7920 family
//! ("connac2", e.g. AMD RZ608/RZ616 cards in many Ryzen laptops) and the
//! MT7925 ("connac3", Wi-Fi 7, e.g. RZ717 in Strix Point/Halo laptops).
//!
//! This crate is the chip-specific half of the driver: chip identification
//! and firmware file names (`devices`), the chip bus behind the BAR
//! (`remap`, with the fixed windows in `remap_tables`), the firmware file
//! formats (`fw`), wake-up and WF subsystem reset (`power`), the WFDMA rings
//! (`dma`), host-to-MCU commands and events (`mcu`), and the boot from a
//! powered PCIe function to running firmware (`boot`). It is `no_std`, never
//! allocates, and every piece is driven one bounded step at a time against a
//! register trait, so the host tests run it against a simulated chip
//! (`tests/sim`). The 802.11 frames, CCMP, SAE, EAPOL and RSN handshakes are
//! chip-neutral and come from `sex-wifi`; the network service (sexnet) owns
//! the leased device.
//!
//! Behaviour follows Linux mt76 (Felix Fietkau, Lorenzo Bianconi and
//! MediaTek; ISC / BSD-3-Clause-Clear). This is a Rust re-implementation
//! written from that driver's behaviour (register offsets, bit meanings,
//! message layouts and ordering are hardware facts), not a translation of its
//! code. `scripts/gen_mt76_tables.py --check` compares every transcribed
//! register value with the pinned Linux source.
#![no_std]

pub mod boot;
pub mod devices;
pub mod dma;
pub mod fw;
pub mod mcu;
pub mod power;
pub mod regs;
pub mod remap;
pub mod remap_tables;
pub mod seq;

/// 32-bit register access to the chip's BAR0 (offsets inside the BAR). The
/// service maps BAR0 (1 MiB on the MT7921, 2 MiB on the MT7925); the host
/// tests implement this on a model.
pub trait Mmio {
    fn read32(&mut self, offset: u32) -> u32;
    fn write32(&mut self, offset: u32, value: u32);
}
