// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Hot-plug detect (slice A4): each DCN HPD block filters one connector's HPD
//! pin; DC_HPD_SENSE is the debounced level. Display polls it (no interrupt
//! routing yet) and reads a new monitor's EDID over that connector's AUX line.

use crate::regs::at;
use crate::Mmio;

/// HPD0 block, segment 2 dword offsets (DCN 3.x; 3.5.1 has HPD0..HPD4).
pub const HPD_INT_STATUS: u32 = 0x1F14;
pub const HPD_INT_CONTROL: u32 = 0x1F15;
pub const HPD_CONTROL: u32 = 0x1F16;
pub const HPD_STRIDE: u32 = 8;
pub const HPD_SENSE: u32 = 1 << 1;
pub const HPD_EN: u32 = 1 << 28;
/// Most HPD blocks any listed DCN has.
pub const BLOCKS: usize = 6;

pub const fn hpd(i: u32, reg: u32) -> u32 { at(reg + i * HPD_STRIDE) }

/// Something is plugged into the connector behind HPD block `i`.
pub fn sense(m: &mut impl Mmio, i: u32) -> bool { m.read(hpd(i, HPD_INT_STATUS)) & HPD_SENSE != 0 }

/// Turn the block's filter on (firmware leaves unused ones off). Idempotent.
pub fn enable(m: &mut impl Mmio, i: u32) {
    if m.read(hpd(i, HPD_CONTROL)) & HPD_EN == 0 { m.modify(hpd(i, HPD_CONTROL), 0, HPD_EN); }
}

/// Last seen level of each watched block; `poll` reports what changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Watch { pub mask: u8, pub level: u8 }
impl Watch {
    pub fn new(m: &mut impl Mmio, blocks: &[u8]) -> Watch {
        let mut w = Watch::default();
        for &b in blocks.iter().filter(|b| (**b as usize) < BLOCKS) {
            enable(m, b as u32);
            w.mask |= 1 << b;
            if sense(m, b as u32) { w.level |= 1 << b; }
        }
        w
    }
    /// (plugged, unplugged) block masks since the last poll.
    pub fn poll(&mut self, m: &mut impl Mmio) -> (u8, u8) {
        let mut now = 0;
        for b in 0..BLOCKS as u32 {
            if self.mask & 1 << b != 0 && sense(m, b) { now |= 1 << b; }
        }
        let changed = now ^ self.level;
        self.level = now;
        (changed & now, changed & !now)
    }
}
