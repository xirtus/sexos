// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Realtek Wi-Fi 6/6E PCIe for SexOS, starting with the RTL8852CE
//! (PCI 10ec:c852, 2x2 802.11ax, 2.4/5/6 GHz) in the ASUS TUF A14 (2026).
//!
//! This crate is the chip-specific half of the driver: chip identification,
//! the firmware file format, the power-on sequence, the PCIe host interface
//! and DMA rings, the firmware-command channel, the firmware download, and
//! the efuse (MAC address, RF front-end type, crystal and TSSI/gain
//! calibration, factory trims; read once the firmware is up), and the
//! baseband/RF parameter tables picked for the board and written to the chip
//! (`phy`, `tables_8852c`), then the MAC init after firmware ready (`init`:
//! BB/RF enable, DMAC/CMAC enables, normal-mode packet memory, flow control,
//! CMAC0 and the error interrupt masks), and the rest of the start sequence in
//! Linux's order (`start`: PCIe post-init, offload config, BB/RF reset, the
//! tables, PPDU status, RTS threshold, interrupts, the late host commands),
//! with the PHY "dm init" (`dm`: thermal meter, RFE pin
//! maps, CCX/IFS-CLM, PHY status bitmaps, DIG and CFO resets, EDCCA, TX power
//! reference, factory trims, TX/RX path setup; RF register reads and masked
//! writes in `rf`; the RF calibrations at init, RCK, DACK and RX DCK, in `rfk`
//! with their tables in `rfk_tables_8852c`). Above the rings: the receive
//! path (`rx`: RX descriptors, packets from their segments, release
//! reports), firmware events and command acks (`c2h`, `link`), the
//! firmware's capability report (`phycap`), adding the station
//! interface (`vif`), and channel switching (`chan`: the channel as Linux
//! describes it; `channel`: the MAC/BB/RF channel setup and the channel
//! calibrations RX DCK, IQK (`iqk`), TSSI (`tssi`, with its thermal tables
//! from the firmware file or the generated fallback) and DPK (`dpk`), run on
//! a small register-program engine, `prog`; `txpwr`: the TX power it sets for the channel and the
//! regulation, with its tables in `txpwr_tables_8852c` or the firmware
//! file), and the firmware-offloaded scan (`scan`: probe request templates,
//! the channel list, start / stop, the scan events, the chip state saved and
//! restored around it; `scan_chan`: the default channel list; `ppdu`: the
//! signal strength of received frames from the PPDU status reports). It is `no_std`, never
//! allocates, and every piece is driven one bounded step at a time against a
//! register trait, so the host tests run it against a simulated chip
//! (`tests/sim`). The 802.11 frames,
//! CCMP, SAE, EAPOL and RSN handshakes are chip-neutral and come from
//! `sex-wifi`; the network service (sexnet) owns the leased device.
//!
//! Behaviour follows Linux rtw89, which Realtek publishes under
//! "GPL-2.0 OR BSD-3-Clause". This is a Rust re-implementation written from
//! that driver's documented behaviour (register offsets, bit meanings and
//! ordering are hardware facts), not a translation of its code.
#![no_std]

pub mod devices;
pub mod dm;
pub mod dm_regs;
pub mod efuse;
pub mod fw;
pub mod h2c;
pub mod init;
pub mod init_regs;
pub mod dpk;
pub mod iqk;
pub mod mac;
pub mod boot;
pub mod c2h;
pub mod chan;
pub mod channel;
pub mod channel_regs;
pub mod hostif_regs;
pub mod link;
pub mod pcie;
pub mod phy;
pub mod phycap;
pub mod power;
pub mod prog;
pub mod regs;
pub mod rf;
pub mod rfk;
pub mod rfk_regs;
pub mod rfk_tables_8852c;
pub mod ppdu;
pub mod rx;
pub mod scan;
pub mod scan_chan;
pub mod scan_regs;
pub mod seq;
pub mod start;
pub mod start_regs;
pub mod tables_8852c;
pub mod tssi;
pub mod tssi_dpk_regs;
pub mod txpwr;
pub mod txpwr_regs;
pub mod txpwr_tables_8852c;
pub mod vif;

/// Register access to the chip's BAR. The service maps BAR2 (the MMIO BAR of
/// rtw89-class PCIe chips); the host tests implement this on a model.
pub trait Mmio {
    fn read32(&mut self, offset: u32) -> u32;
    fn write32(&mut self, offset: u32, value: u32);
    /// A real one-byte write: some enables (PLATFORM_ENABLE) are toggled by byte.
    fn write8(&mut self, offset: u32, value: u8);
    /// A real two-byte write (ring sizes and indexes, PCIe PHY registers).
    fn write16(&mut self, offset: u32, value: u16);
    fn read16(&mut self, offset: u32) -> u16 {
        let shift = (offset & 2) * 8;
        (self.read32(offset & !3) >> shift) as u16
    }
    fn read8(&mut self, offset: u32) -> u8 {
        let shift = (offset & 3) * 8;
        (self.read32(offset & !3) >> shift) as u8
    }
}
