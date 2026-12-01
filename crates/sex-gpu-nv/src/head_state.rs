// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Sample GA104 display head operating modes before display-common allocation.
//! This observes head state; it neither enumerates framebuffer allocations nor
//! establishes that firmware has relinquished any memory.
use crate::{chip::Chip, rd32, rm::{DisplayInfo, Session, StaticInfo}, Clock, Error, Mmio};

/// Masks are indexed by hardware head ID. Each present head appears in one mode.
/// Reads are sequential; the snapshot supplies no quiescence or lifetime guarantee.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeadModes {
    pub ip_version: u32,
    pub present: u8,
    pub sleep: u8,
    pub snooze: u8,
    pub awake: u8,
}

impl Session<'_, '_> {
    /// NVIDIA 535.113.01 g_kernel_head_nvoc.c binds this register layout to
    /// GA104 plus DISPv0401. Query the internal RM subdevice to verify the IP.
    pub fn ga104_head_modes(&mut self, m: &mut impl Mmio, c: &mut impl Clock, chip: Chip,
        info: &StaticInfo, display: &DisplayInfo) -> Result<HeadModes, Error>
    {
        if chip.chipset != 0x174 { return Err(Error::Gsp("GA104 head state unsupported on this chip")); }
        let r = self.control(m, c, info.internal_client, info.internal_subdevice, 0x2080_0a4b, &[0; 4])?;
        let ip = rd32(r, 0).unwrap();
        if ip & 0xffff_0000 != 0x0401_0000 { return Err(Error::Gsp("unsupported GA104 display IP")); }
        // Nouveau's GA102 display engine uses gv100_head_cnt for both registers.
        let caps = m.read(0x610060);
        let count = m.read(0x610074);
        let present = caps as u8;
        let slots = count & 0xf;
        if caps == u32::MAX || count == u32::MAX || !(1..=4).contains(&slots) ||
            display.heads != slots || present == 0 || present as u32 >= (1 << slots) {
            return Err(Error::Gsp("inconsistent GA104 head inventory"));
        }

        let mut snapshot = HeadModes { ip_version: ip, present, sleep: 0, snooze: 0, awake: 0 };
        for head in 0..slots {
            let bit = 1u8 << head;
            if present & bit == 0 { continue; }
            // R535 disp/v04_00/dev_disp.h: NV_PDISP_FE_CORE_HEAD_STATE.
            let state = m.read(0x612078 + 0x800 * head);
            match (state >> 8) & 3 {
                0 => snapshot.sleep |= bit,
                1 => snapshot.snooze |= bit,
                2 => snapshot.awake |= bit,
                _ => return Err(Error::Gsp("unknown GA104 head operating mode")),
            }
        }
        Ok(snapshot)
    }
}
