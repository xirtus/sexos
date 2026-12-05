// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Bringing the chip from the state firmware (UEFI) leaves it in to a reset
//! WF subsystem the driver owns, in mt7921_pci_probe / mt7925_pci_probe
//! order: hand ownership to the firmware and take it back (this wakes the
//! chip), read the chip id, reset the WF subsystem, and set the interrupt
//! enables before the DMA rings are written.

use crate::devices::{self, Chip, Family};
use crate::regs as r;
use crate::remap::{Remap, Unmapped};
use crate::seq::{s, Op, Step};
use crate::Mmio;

/// The wake handshake: firmware own (SET_OWN, wait OWN_SYNC), then driver
/// own (CLR_OWN, wait OWN_SYNC clear). A link with ASPM waits 2 ms after
/// each driver-own request, as Linux does.
pub const OWN: &[Step] = &[
    s("firmware own", Op::Handshake(r::CONN_ON_LPCTL, r::LPCR_HOST_SET_OWN, r::LPCR_HOST_OWN_SYNC, r::LPCR_HOST_OWN_SYNC, false)),
    s("driver own", Op::Handshake(r::CONN_ON_LPCTL, r::LPCR_HOST_CLR_OWN, r::LPCR_HOST_OWN_SYNC, 0, false)),
];
pub const OWN_ASPM: &[Step] = &[
    s("firmware own", Op::Handshake(r::CONN_ON_LPCTL, r::LPCR_HOST_SET_OWN, r::LPCR_HOST_OWN_SYNC, r::LPCR_HOST_OWN_SYNC, false)),
    s("driver own", Op::Handshake(r::CONN_ON_LPCTL, r::LPCR_HOST_CLR_OWN, r::LPCR_HOST_OWN_SYNC, 0, true)),
];

pub fn own_steps(aspm: bool) -> &'static [Step] { if aspm { OWN_ASPM } else { OWN } }

const WF_RESET_US: u32 = 50_000;
const WF_INIT_US: u32 = 500_000;

/// MT7921: WF subsystem reset at 0x18000140, then interrupt enables.
pub const RESET_7921: &[Step] = &[
    s("wf reset assert", Op::Clear(r::WFSYS_SW_RST_B_7921, r::WFSYS_SW_RST_B)),
    s("wf reset hold", Op::Sleep(WF_RESET_US)),
    s("wf reset release", Op::Set(r::WFSYS_SW_RST_B_7921, r::WFSYS_SW_RST_B)),
    s("wf init done", Op::Poll(r::WFSYS_SW_RST_B_7921, r::WFSYS_SW_INIT_DONE, r::WFSYS_SW_INIT_DONE, WF_INIT_US)),
    s("host interrupts off", Op::Write(r::WFDMA0_HOST_INT_ENA, 0)),
    s("pcie mac interrupts", Op::Write(r::PCIE_MAC_INT_ENABLE, 0xff)),
];

/// MT7925: EMI sleep protection, WF subsystem reset at 0x7c000140, interrupt enables.
pub const RESET_7925: &[Step] = &[
    s("emi sleep protect", Op::Set(r::HW_EMI_CTL, r::HW_EMI_CTL_SLPPROT_EN)),
    s("wf reset assert", Op::Clear(r::WFSYS_SW_RST_B_7925, r::WFSYS_SW_RST_B)),
    s("wf reset hold", Op::Sleep(WF_RESET_US)),
    s("wf reset release", Op::Set(r::WFSYS_SW_RST_B_7925, r::WFSYS_SW_RST_B)),
    s("wf init done", Op::Poll(r::WFSYS_SW_RST_B_7925, r::WFSYS_SW_INIT_DONE, r::WFSYS_SW_INIT_DONE, WF_INIT_US)),
    s("host interrupts off", Op::Write(r::WFDMA0_HOST_INT_ENA, 0)),
    s("pcie mac interrupts", Op::Write(r::PCIE_MAC_INT_ENABLE_7925, 0xff)),
];

pub fn reset_steps(f: Family) -> &'static [Step] {
    match f { Family::Mt7921 => RESET_7921, Family::Mt7925 => RESET_7925 }
}

/// What the chip says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub chip_id: u16,
    pub revision: u32,
    /// The chip after the id read (an MT7961 strapped as MT7920 changes files).
    pub chip: Chip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdError {
    Unmapped(u32),
    /// The id register does not name a chip of this family (or reads all ones:
    /// the card fell off the bus).
    Mismatch(u16),
}

/// Reads the chip id, bond and revision registers (needs driver own).
pub fn identify(chip: Chip, rm: &mut Remap, m: &mut impl Mmio) -> Result<Identity, IdError> {
    let um = |e: Unmapped| IdError::Unmapped(e.0);
    let id = rm.rr(m, r::HW_CHIPID).map_err(um)? as u16;
    let ok = match chip.family {
        Family::Mt7921 => matches!(id, 0x7961 | 0x7922 | 0x7920),
        Family::Mt7925 => id == 0x7925,
    };
    if !ok { return Err(IdError::Mismatch(id)); }
    let bound = if chip.family == Family::Mt7921 && id == 0x7961 { rm.rr(m, r::HW_BOUND).map_err(um)? } else { 0 };
    let id = if bound & (1 << 7) != 0 { 0x7920 } else { id };
    let rev = rm.rr(m, r::HW_REV).map_err(um)?;
    Ok(Identity { chip_id: id, revision: devices::revision(id, rev), chip: devices::refine(chip, id) })
}
