// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! MAC setup between power-on and the firmware download, and the Wi-Fi CPU's
//! stop/start: host DMA on, the data-link engine (the chip's packet memory)
//! sized for the download, host flow control open only for firmware commands.

use crate::regs::{self as r, fwdl};
use crate::seq::{s, Op, Step};

/// RTL8852C over PCIe, download-mode memory plan ("DLFW"): WDE 2048 x 64-byte
/// pages all unlinked, PLE 2544 linked + 16 unlinked 128-byte pages, together
/// the chip's whole 448 KiB FIFO.
pub const WDE_PAGES: (u32, u32) = (0, 2048);
pub const PLE_PAGES: (u32, u32) = (2544, 16);
pub const FIFO_BYTES: u32 = 458_752;
/// The Wi-Fi CPU's WDE minimum is taken from the normal-mode plan (60 pages).
pub const WDE_WCPU_MIN: u32 = 60;
/// PLE (min, max) per quota 0..11: CMAC0 TX, CMAC1 TX, C2H, H2C, WCPU, MPDU,
/// CMAC0 DMA, CMAC1 DMA, BB report, WD release, CPU IO, TX report.
pub const PLE_QUOTA: [(u32, u32); 12] = [
    (0, 0), (0, 0), (16, 32), (256, 256), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0),
];
/// Pages a firmware command may hold in flight (H2C pre-cost).
pub const H2C_PREC_PAGES: u32 = 40;

const fn quota(min: u32, max: u32) -> u32 { (min & 0xfff) | (max & 0xfff) << 16 }
const fn ple_bound() -> u32 { (WDE_PAGES.0 + WDE_PAGES.1) * 64 / 8192 }

/// Host DMA, DMAC pre-enable, DLE in download mode, H2C-only flow control.
pub const DMAC_PRE: &[Step] = &[
    s("hci dma on", Op::Set(r::HCI_FUNC_EN, r::HCI_TXDMA_EN | r::HCI_RXDMA_EN)),
    // Only what the download needs: MAC, DMAC, dispatcher, packet buffer, AXI DMA.
    s("dmac for download", Op::Write(r::DMAC_FUNC_EN, r::MAC_FUNC_EN | r::DMAC_EN | (1 << 18) | (1 << 22) | (1 << 14))),
    s("dispatcher clock", Op::Write(r::DMAC_CLK_EN, 1 << 18)),
    s("axi dma mode pcie", Op::Clear(crate::pcie::HAXI_INIT_CFG1, 0x3 << 18 | crate::pcie::STOP_AXI_MST)),
    s("axi hci on", Op::Set(crate::pcie::HAXI_INIT_CFG1, crate::pcie::TXHCI_EN | crate::pcie::RXHCI_EN)),
    s("tx rings unstopped", Op::Clear(crate::pcie::HAXI_DMA_STOP1, crate::pcie::STOP_TX_ALL1)),
    s("ch10/11 unstopped", Op::Clear(crate::pcie::HAXI_DMA_STOP2, 0x3)),
    s("axi dma", Op::Set(r::PLATFORM_ENABLE, r::AXIDMA_EN)),
    s("dmac enabled", Op::RequireSet(r::DMAC_FUNC_EN, r::MAC_FUNC_EN | r::DMAC_EN)),
    s("dle off", Op::Clear(r::DMAC_FUNC_EN, r::DLE_WDE_EN | r::DLE_PLE_EN)),
    s("dle clocks", Op::Set(r::DMAC_CLK_EN, r::DLE_WDE_CLK_EN | r::DLE_PLE_CLK_EN)),
    s("wde pages", Op::Field(r::WDE_PKTBUF_CFG, r::PKTBUF_CFG_MASK, WDE_PAGES.0 << 16)),
    s("ple pages", Op::Field(r::PLE_PKTBUF_CFG, r::PKTBUF_CFG_MASK, PLE_PAGES.0 << 16 | ple_bound() << 8 | 1)),
    s("wde quota hif", Op::Write(r::WDE_QTA_CFG, 0)),
    s("wde quota wcpu", Op::Write(r::WDE_QTA_CFG + 4, quota(WDE_WCPU_MIN, 0))),
    s("wde quota pkt in", Op::Write(r::WDE_QTA_CFG + 12, 0)),
    s("wde quota cpu io", Op::Write(r::WDE_QTA_CFG + 16, 0)),
    s("ple quota 0", Op::Write(r::PLE_QTA_CFG, quota(PLE_QUOTA[0].0, PLE_QUOTA[0].1))),
    s("ple quota 1", Op::Write(r::PLE_QTA_CFG + 4, quota(PLE_QUOTA[1].0, PLE_QUOTA[1].1))),
    s("ple quota c2h", Op::Write(r::PLE_QTA_CFG + 8, quota(PLE_QUOTA[2].0, PLE_QUOTA[2].1))),
    s("ple quota h2c", Op::Write(r::PLE_QTA_CFG + 12, quota(PLE_QUOTA[3].0, PLE_QUOTA[3].1))),
    s("ple quota 4", Op::Write(r::PLE_QTA_CFG + 16, 0)),
    s("ple quota 5", Op::Write(r::PLE_QTA_CFG + 20, 0)),
    s("ple quota 6", Op::Write(r::PLE_QTA_CFG + 24, 0)),
    s("ple quota 7", Op::Write(r::PLE_QTA_CFG + 28, 0)),
    s("ple quota 8", Op::Write(r::PLE_QTA_CFG + 32, 0)),
    s("ple quota 9", Op::Write(r::PLE_QTA_CFG + 36, 0)),
    s("ple quota 10", Op::Write(r::PLE_QTA_CFG + 40, 0)),
    s("ple quota 11", Op::Write(r::PLE_QTA_CFG + 44, 0)),
    s("dle on", Op::Set(r::DMAC_FUNC_EN, r::DLE_WDE_EN | r::DLE_PLE_EN)),
    s("wde ready", Op::WaitSet(r::WDE_INI_STATUS, r::DLE_INI_RDY, 2000)),
    s("ple ready", Op::WaitSet(r::PLE_INI_STATUS, r::DLE_INI_RDY, 2000)),
    s("dmac still enabled", Op::RequireSet(r::DMAC_FUNC_EN, r::MAC_FUNC_EN | r::DMAC_EN)),
    s("flow control off", Op::Clear(r::HCI_FC_CTRL, r::HCI_FC_EN | r::HCI_FC_CH12_EN)),
    s("h2c pages", Op::Write(r::CH_PAGE_CTRL, H2C_PREC_PAGES << r::PREC_PAGE_CH12_SHIFT)),
    s("h2c full condition", Op::Clear(r::HCI_FC_CTRL, r::HCI_FC_CH12_FULL_COND_MASK)),
    s("h2c flow control", Op::Set(r::HCI_FC_CTRL, r::HCI_FC_CH12_EN)),
];

/// Stops the Wi-Fi CPU (before every download attempt) and its watchdog.
pub const STOP_CPU: &[Step] = &[
    s("cpu off", Op::Clear(r::PLATFORM_ENABLE, r::WCPU_EN)),
    s("download off", Op::Clear(r::WCPU_FW_CTRL, r::WCPU_FWDL_EN | r::H2C_PATH_RDY | r::FWDL_PATH_RDY)),
    s("cpu clock off", Op::Clear(r::SYS_CLK_CTRL, r::CPU_CLK_EN)),
    s("watchdog off", Op::IndirectWrite(r::CPU_LOCAL + 0x40, 0)),
    // Clear a pending watchdog interrupt (bit 8, write 1) and leave it masked off (bit 0).
    s("watchdog status", Op::IndirectUpdate(r::CPU_LOCAL + 0x44, 1 << 8, 1 << 0)),
    s("platform reset", Op::Clear(r::PLATFORM_ENABLE, r::PLATFORM_EN as u32)),
    s("platform on", Op::Set(r::PLATFORM_ENABLE, r::PLATFORM_EN as u32)),
];

/// Starts the Wi-Fi CPU in download mode (boot reason 0 = power-on).
pub const START_CPU: &[Step] = &[
    s("cpu not running", Op::RequireClear(r::PLATFORM_ENABLE, r::WCPU_EN)),
    s("udm1", Op::Write(r::UDM1, 0)),
    s("udm2", Op::Write(r::UDM2, 0)),
    s("halt h2c ctrl", Op::Write(r::HALT_H2C_CTRL, 0)),
    s("halt c2h ctrl", Op::Write(r::HALT_C2H_CTRL, 0)),
    s("halt h2c", Op::Write(r::HALT_H2C, 0)),
    s("halt c2h", Op::Write(r::HALT_C2H, 0)),
    s("cpu clock", Op::Set(r::SYS_CLK_CTRL, r::CPU_CLK_EN)),
    s("download mode", Op::Field(r::WCPU_FW_CTRL,
        r::WCPU_FWDL_EN | r::H2C_PATH_RDY | r::FWDL_PATH_RDY | r::FWDL_STS_MASK,
        r::WCPU_FWDL_EN | fwdl::INITIAL << r::FWDL_STS_SHIFT)),
    s("boot reason", Op::Clear16(r::BOOT_REASON, 0x7)),
    s("cpu on", Op::Set(r::PLATFORM_ENABLE, r::WCPU_EN)),
];

/// How long the boot ROM may take for each handshake (rtw89 FWDL_WAIT_CNT, 400 ms).
pub const FWDL_WAIT_US: u32 = 400_000;

#[cfg(test)]
mod tests {
    #[test]
    fn download_plan_fills_the_fifo() {
        use super::*;
        assert_eq!(64 * (WDE_PAGES.0 + WDE_PAGES.1) + 128 * (PLE_PAGES.0 + PLE_PAGES.1), FIFO_BYTES);
        assert_eq!(ple_bound(), 16);
    }
}
