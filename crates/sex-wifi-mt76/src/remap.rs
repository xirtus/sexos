// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The chip bus behind the BAR. MT7921/MT7925 registers live at 32-bit chip
//! addresses (0x7c060010, 0x18000140, ...) but the BAR is only 1 MiB (MT7921)
//! or 2 MiB (MT7925). Low addresses are BAR offsets as they are; others go
//! through a fixed table of windows (`remap_tables`), or through a movable
//! "L1" window whose base the driver writes first, and on the MT7925 also an
//! "L2" window for everything else. This is `__mt7921_reg_addr` and
//! `__mt7925_reg_addr` from Linux mt76, including the MT7925's habit of
//! putting the window registers back before its next translated access.

use crate::devices::Family;
use crate::regs as r;
use crate::remap_tables::{FIXED_7921, FIXED_7925};
use crate::Mmio;

/// An address no window reaches (Linux logs "Access currently unsupported").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unmapped(pub u32);

/// Remapping state for one chip.
#[derive(Clone, Copy, Debug)]
pub struct Remap {
    pub family: Family,
    backup_l1: u32,
    backup_l2: u32,
    /// Accesses that moved the L1 / L2 window (for the boot log).
    pub l1_moves: u32,
    pub l2_moves: u32,
}

fn fixed(table: &[(u32, u32, u32)], addr: u32) -> Option<u32> {
    for &(phys, maps, size) in table {
        if addr < phys { continue; }
        let ofs = addr - phys;
        // Linux skips a row only when ofs > size.
        if ofs > size { continue; }
        return Some(maps + ofs);
    }
    None
}

fn l1_range(addr: u32) -> bool {
    (0x1800_0000..0x18c0_0000).contains(&addr)
        || (0x7000_0000..0x7800_0000).contains(&addr)
        || (0x7c00_0000..0x7c40_0000).contains(&addr)
}

impl Remap {
    pub fn new(family: Family) -> Self { Self { family, backup_l1: 0, backup_l2: 0, l1_moves: 0, l2_moves: 0 } }

    /// BAR size the chip needs mapped.
    pub fn bar_bytes(&self) -> u32 {
        match self.family { Family::Mt7921 => 0x10_0000, Family::Mt7925 => 0x20_0000 }
    }

    /// The BAR offset for a chip address, moving a window if needed.
    pub fn translate(&mut self, m: &mut impl Mmio, addr: u32) -> Result<u32, Unmapped> {
        match self.family {
            Family::Mt7921 => {
                if addr < 0x10_0000 { return Ok(addr); }
                if let Some(o) = fixed(FIXED_7921, addr) { return Ok(o); }
                if l1_range(addr) {
                    // mt7921_reg_map_l1: base into bits 15:0, read back to push the write.
                    let v = m.read32(r::HIF_REMAP_L1_7921);
                    m.write32(r::HIF_REMAP_L1_7921, (v & !0xffff) | (addr >> 16));
                    m.read32(r::HIF_REMAP_L1_7921);
                    self.l1_moves += 1;
                    return Ok(r::HIF_REMAP_BASE_L1_7921 + (addr & 0xffff));
                }
                Err(Unmapped(addr))
            }
            Family::Mt7925 => {
                if addr < 0x20_0000 { return Ok(addr); }
                self.restore(m);
                if let Some(o) = fixed(FIXED_7925, addr) { return Ok(o); }
                if l1_range(addr) {
                    self.backup_l1 = m.read32(r::HIF_REMAP_L1_7925);
                    let v = self.backup_l1;
                    m.write32(r::HIF_REMAP_L1_7925, (v & 0xffff) | (addr & 0xffff_0000));
                    m.read32(r::HIF_REMAP_L1_7925);
                    self.l1_moves += 1;
                    return Ok(r::HIF_REMAP_BASE_L1_7925 + (addr & 0xffff));
                }
                // mt7925_reg_map_l2: the L1 window points at the L2 block, and
                // L2 takes the whole address. (Linux saves the L1 register as the
                // L2 backup and writes it back into L2; kept as Linux has it.)
                self.backup_l2 = m.read32(r::HIF_REMAP_L1_7925);
                let v = m.read32(r::HIF_REMAP_L1_7925);
                m.write32(r::HIF_REMAP_L1_7925, (v & 0xffff) | (r::HIF_REMAP_BASE_L2_7925 & 0xffff_0000));
                m.write32(r::HIF_REMAP_L2_7925, addr);
                m.read32(r::HIF_REMAP_L1_7925);
                self.l2_moves += 1;
                Ok(r::HIF_REMAP_BASE_L1_7925)
            }
        }
    }

    /// mt7925_reg_remap_restore: put the window registers back as found.
    fn restore(&mut self, m: &mut impl Mmio) {
        if self.backup_l1 != 0 {
            m.write32(r::HIF_REMAP_L1_7925, self.backup_l1);
            self.backup_l1 = 0;
        }
        if self.backup_l2 != 0 {
            m.write32(r::HIF_REMAP_L2_7925, self.backup_l2);
            self.backup_l2 = 0;
        }
    }

    pub fn rr(&mut self, m: &mut impl Mmio, addr: u32) -> Result<u32, Unmapped> {
        let o = self.translate(m, addr)?;
        Ok(m.read32(o))
    }

    pub fn wr(&mut self, m: &mut impl Mmio, addr: u32, v: u32) -> Result<(), Unmapped> {
        let o = self.translate(m, addr)?;
        m.write32(o, v);
        Ok(())
    }

    /// Read-modify-write: clear `mask`, then or in `set` (mt76_rmw).
    pub fn rmw(&mut self, m: &mut impl Mmio, addr: u32, mask: u32, set: u32) -> Result<u32, Unmapped> {
        let o = self.translate(m, addr)?;
        let v = (m.read32(o) & !mask) | set;
        m.write32(o, v);
        Ok(v)
    }
}
