// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Page flips on the primary surface: HUBP latches a new surface address at the
//! next vsync. The high half is written first; writing the low half arms the
//! flip (DC's hubp1_program_surface_flip_and_addr), and SURFACE_FLIP_PENDING
//! stays set until the new address is scanned.

use crate::asic::{Asic, Layout};
use crate::regs::*;
use crate::{Error, Mmio};

/// OTG_MASTER_UPDATE_LOCK: 0x1B89 on DCN 3.5, 0x1B8A on 3.1 (and RDNA2 DCN 3.0), 0x1B8B on 2.x.
pub const fn otg_master_update_lock(l: Layout, dcn: (u8, u8, u8)) -> u32 {
    match l { Layout::Dcn35 => 0x1B89, Layout::Dcn31 => 0x1B8A, Layout::Dcn20 => if dcn.0 == 2 { 0x1B8B } else { 0x1B8A } }
}
/// OTG_GLOBAL_CONTROL0 sits five dwords after the lock in every layout
/// (0x1B8E / 0x1B8F / 0x1B90); MASTER_UPDATE_LOCK_SEL is bits 27:25.
pub const fn otg_global_control0(l: Layout, dcn: (u8, u8, u8)) -> u32 { otg_master_update_lock(l, dcn) + 5 }
pub const MASTER_UPDATE_LOCK_SEL_SHIFT: u32 = 25;
pub const MASTER_UPDATE_LOCK: u32 = 1 << 0;
pub const UPDATE_LOCK_STATUS: u32 = 1 << 8;

/// Hold every double-buffered register of the OTG's pipes, as amdgpu's
/// `optc1_lock` does before programming a stream's planes: select this OTG,
/// set the lock, wait (10 reads, as its REG_WAIT) for the status. Like amdgpu,
/// a slow status is not an error; the unlock still releases everything together.
pub fn otg_lock(m: &mut impl Mmio, asic: &Asic, otg_index: u32) -> bool {
    m.write(otg(otg_index, otg_global_control0(asic.layout, asic.dcn)), otg_index << MASTER_UPDATE_LOCK_SEL_SHIFT);
    let lock = otg(otg_index, otg_master_update_lock(asic.layout, asic.dcn));
    m.write(lock, MASTER_UPDATE_LOCK);
    crate::wait_for(m, lock, UPDATE_LOCK_STATUS, UPDATE_LOCK_STATUS, 10).is_ok()
}

/// Release the lock (`optc1_unlock`): every pipe's update latches on the same vupdate.
pub fn otg_unlock(m: &mut impl Mmio, asic: &Asic, otg_index: u32) {
    m.write(otg(otg_index, otg_master_update_lock(asic.layout, asic.dcn)), 0);
}

/// Arm a vsync flip of pipe `p` to `address` (display address space, 256-byte aligned).
pub fn flip(m: &mut impl Mmio, p: u32, address: u64) -> Result<(), Error> {
    if address & 0xFF != 0 || address >> 48 != 0 { return Err(Error::BadArgument); }
    m.modify(hubp(p, HUBPREQ_FLIP_CONTROL), SURFACE_FLIP_TYPE | SURFACE_UPDATE_LOCK, 0);
    m.write(hubp(p, HUBPREQ_PRIMARY_SURFACE_ADDRESS_HIGH), (address >> 32) as u32 & ADDRESS_HIGH_MASK);
    m.write(hubp(p, HUBPREQ_PRIMARY_SURFACE_ADDRESS), address as u32);
    Ok(())
}

/// The last flip has been scanned out.
pub fn flip_done(m: &mut impl Mmio, p: u32) -> bool { m.read(hubp(p, HUBPREQ_FLIP_CONTROL)) & SURFACE_FLIP_PENDING == 0 }

pub fn frame_count(m: &mut impl Mmio, asic: &Asic, otg_index: u32) -> u32 {
    m.read(otg(otg_index, otg_late(asic.layout).frame_count)) & FRAME_COUNT_MASK
}

/// Wait for the frame counter to move (one vblank). `budget` counts reads.
pub fn wait_vblank(m: &mut impl Mmio, asic: &Asic, otg_index: u32, budget: u32) -> Result<u32, Error> {
    let start = frame_count(m, asic, otg_index);
    for _ in 0..budget.max(1) {
        let now = frame_count(m, asic, otg_index);
        if now != start { return Ok(now); }
    }
    Err(Error::Timeout(otg(otg_index, otg_late(asic.layout).frame_count)))
}

/// Current scanline of an OTG.
pub fn scanline(m: &mut impl Mmio, otg_index: u32) -> u32 { m.read(otg(otg_index, OTG_STATUS_POSITION)) & FIELD15 }
