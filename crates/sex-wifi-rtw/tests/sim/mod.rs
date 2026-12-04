// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A simulated RTL8852C for the host tests: a register file with the few
//! behaviours the driver depends on (power-ready bits, the self-clearing
//! MAC-on request, the XTAL SI side channel). Grows with each driver stage.
#![allow(dead_code)]
use sex_wifi_rtw::regs as r;
use sex_wifi_rtw::Mmio;
use std::collections::BTreeMap;

pub struct SimChip {
    pub regs: BTreeMap<u32, u32>,
    pub xtal: [u8; 256],
    /// Every write, in order: (offset, value, width in bytes).
    pub writes: Vec<(u32, u32, u8)>,
    /// The system power rail comes up (RDY_SYSPWR). False models a dead card.
    pub rail_ok: bool,
    /// Reads of SYS_PW_CTRL before a MAC-on request clears itself.
    pub onmac_reads: u32,
    onmac_left: Option<u32>,
    /// Reads of WLAN_XTAL_SI_CTRL before the analog block answers; None = never.
    pub xtal_reads: Option<u32>,
    xtal_left: u32,
}

impl SimChip {
    pub fn new() -> Self {
        let mut regs = BTreeMap::new();
        // Card as firmware leaves it: MAC off, PCIe strap, A-cut.
        regs.insert(r::SYS_PW_CTRL, r::APDM_HPDN | r::APFM_SWLPS | r::AFSM_PCIE_SUS_EN);
        regs.insert(r::SYS_STATUS1, 2 << r::PAD_HCI_SEL_SHIFT);
        regs.insert(r::SYS_CFG1, 0);
        regs.insert(r::SYS_ISO_CTRL, r::PWC_EV2EF_B14 | r::PWC_EV2EF_B15);
        regs.insert(r::SYS_ISO_CTRL_EXTEND, r::CMAC1_FEN);
        regs.insert(r::AFE_CTRL1, 0x1f);
        Self { regs, xtal: [0; 256], writes: Vec::new(), rail_ok: true, onmac_reads: 2, onmac_left: None,
            xtal_reads: Some(1), xtal_left: 0 }
    }

    pub fn reg(&self, off: u32) -> u32 { self.regs.get(&off).copied().unwrap_or(0) }

    pub fn mac_on(&self) -> bool {
        (self.reg(r::IC_PWR_STATE) & r::WLMAC_PWR_STE_MASK) >> r::WLMAC_PWR_STE_SHIFT == r::MAC_PWR_ON
    }

    fn store(&mut self, off: u32, value: u32) {
        match off {
            r::SYS_PW_CTRL => {
                let before = self.reg(off);
                let mut v = value & !r::RDY_SYSPWR; // read-only status
                if value & r::APFN_ONMAC != 0 && before & r::APFN_ONMAC == 0 { self.onmac_left = Some(self.onmac_reads); }
                v |= before & r::RDY_SYSPWR;
                self.regs.insert(off, v);
            }
            r::WLAN_XTAL_SI_CTRL if value & r::XTAL_SI_CMD_POLL != 0 => {
                let (offset, data, mask) = (value as u8, (value >> 8) as u8, (value >> 16) as u8);
                if (value >> r::XTAL_SI_MODE_SHIFT) & 3 == 0 {
                    self.xtal[offset as usize] = (self.xtal[offset as usize] & !mask) | (data & mask);
                }
                match self.xtal_reads {
                    Some(n) => self.xtal_left = n,
                    None => self.xtal_left = u32::MAX,
                }
                self.regs.insert(off, value);
            }
            _ => { self.regs.insert(off, value); }
        }
    }
}

impl Mmio for SimChip {
    fn read32(&mut self, off: u32) -> u32 {
        match off {
            r::SYS_PW_CTRL => {
                let mut v = self.reg(off);
                if self.rail_ok { v |= r::RDY_SYSPWR; }
                if let Some(n) = self.onmac_left {
                    if n == 0 {
                        v &= !r::APFN_ONMAC;
                        self.onmac_left = None;
                        let s = self.reg(r::IC_PWR_STATE) & !r::WLMAC_PWR_STE_MASK;
                        self.regs.insert(r::IC_PWR_STATE, s | (r::MAC_PWR_ON << r::WLMAC_PWR_STE_SHIFT));
                    } else {
                        self.onmac_left = Some(n - 1);
                    }
                }
                self.regs.insert(off, v);
                v
            }
            r::WLAN_XTAL_SI_CTRL => {
                let mut v = self.reg(off);
                if v & r::XTAL_SI_CMD_POLL != 0 {
                    if self.xtal_left == 0 { v &= !r::XTAL_SI_CMD_POLL; self.regs.insert(off, v); }
                    else if self.xtal_left != u32::MAX { self.xtal_left -= 1; }
                }
                v
            }
            _ => self.reg(off),
        }
    }
    fn write32(&mut self, off: u32, value: u32) {
        self.writes.push((off, value, 4));
        self.store(off, value);
    }
    fn write8(&mut self, off: u32, value: u8) {
        self.writes.push((off, value as u32, 1));
        let word = off & !3;
        let shift = (off & 3) * 8;
        let v = (self.reg(word) & !(0xff << shift)) | ((value as u32) << shift);
        self.store(word, v);
    }
}
