// SPDX-License-Identifier: GPL-3.0-only
//! Read-only PCI state receipt for the GPU's sibling audio function (e.g. x17
//! GA104 HD Audio at `01:00.1`, `10de:228b`).
//!
//! Performs zero writes: never modifies PCI Command, PMCSR, BARs, IOMMU,
//! reset, or quarantine state. Captures exact device identity, PCI PM
//! capability traversal (distinguishing missing/unreadable PM from D0),
//! PCIe Transactions Pending, Command (Memory decode / Bus Master), and
//! stable 32-bit BAR0 across two consecutive reads.

pub(crate) const X17_GPU_BUS: u8 = 1;
pub(crate) const X17_GPU_DEV: u8 = 0;
pub(crate) const X17_GPU_ID: u32 = 0x24dd_10de;
pub(crate) const X17_HDA_ID: u32 = 0x228b_10de;
pub(crate) const PCI_COMMAND_MEM_SPACE: u16 = 0x0002;
pub(crate) const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;
pub(crate) const PCIE_DEVSTA_TRPND: u16 = 1 << 5;
pub(crate) const PCI_PMCSR_STATE_MASK: u16 = 0x0003;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PmState {
    /// PM capability present and PMCSR readable (`pm_cap`, raw `pmcsr`, `d_state = pmcsr & 3`).
    Present { cap: u8, pmcsr: u16, d_state: u8 },
    /// PCI PM capability (ID `0x01`) not found in capability list.
    Missing,
    /// PM capability found at `cap`, but `PMCSR` read returned `0xffff_ffff`.
    Unreadable { cap: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SiblingError {
    WrongGpuFunction { bus: u8, dev: u8, func0_id: u32 },
    Identity(u32),
    ConfigRead,
    InvalidCapabilityList,
    InvalidBar0(u32),
    UnstableState,
}

impl SiblingError {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::WrongGpuFunction { .. } => "wrong_x17_gpu_function",
            Self::Identity(u32::MAX) => "sibling_identity_unreadable",
            Self::Identity(_) => "sibling_identity_changed",
            Self::ConfigRead => "sibling_config_unreadable",
            Self::InvalidCapabilityList => "sibling_invalid_cap_list",
            Self::InvalidBar0(_) => "sibling_invalid_bar0",
            Self::UnstableState => "sibling_pci_state_changed",
        }
    }
}

/// Read-only PCI state snapshot for the GPU sibling function (`01:00.1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SiblingPciReceipt {
    pub(crate) pci_id: u32,
    pub(crate) command: u16,
    pub(crate) mem_decode: bool,
    pub(crate) bus_master: bool,
    pub(crate) pm: PmState,
    pub(crate) pcie_cap: Option<u8>,
    pub(crate) transactions_pending: Option<bool>,
    pub(crate) bar0: u64,
}

impl SiblingPciReceipt {
    pub(crate) fn quiet_in_d0(&self) -> bool {
        !self.bus_master && self.transactions_pending == Some(false)
            && matches!(self.pm, PmState::Present { d_state: 0, .. })
    }
}

fn find_cap(target_id: u8, read: &mut impl FnMut(u8) -> u32) -> Result<Option<u8>, SiblingError> {
    let status = read(0x04);
    if status == u32::MAX {
        return Err(SiblingError::ConfigRead);
    }
    if status & (1 << 20) == 0 {
        return Ok(None);
    }
    let ptr = read(0x34);
    if ptr == u32::MAX {
        return Err(SiblingError::ConfigRead);
    }
    let mut at = (ptr as u8) & !3;
    let mut seen = 0u64;
    while at != 0 {
        if at < 0x40 || seen & (1u64 << (at / 4)) != 0 {
            return Err(SiblingError::InvalidCapabilityList);
        }
        seen |= 1u64 << (at / 4);
        let header = read(at);
        if header == u32::MAX {
            return Err(SiblingError::ConfigRead);
        }
        if (header as u8) == target_id {
            if at.checked_add(8).is_none() {
                return Err(SiblingError::InvalidCapabilityList);
            }
            return Ok(Some(at));
        }
        at = ((header >> 8) as u8) & !3;
    }
    Ok(None)
}

fn sample_once(
    expected_id: u32,
    read: &mut impl FnMut(u8) -> u32,
) -> Result<SiblingPciReceipt, SiblingError> {
    let id = read(0x00);
    if id != expected_id {
        return Err(SiblingError::Identity(id));
    }
    let cmd_status = read(0x04);
    if cmd_status == u32::MAX {
        return Err(SiblingError::ConfigRead);
    }
    let command = cmd_status as u16;
    let bar0_raw = read(0x10);
    if bar0_raw == u32::MAX {
        return Err(SiblingError::ConfigRead);
    }
    // HDA sibling BAR0 is a 32-bit non-prefetchable MMIO BAR (bits 2:0 == 0).
    let bar0 = u64::from(bar0_raw & !0xf);
    if bar0_raw & 0x7 != 0 || bar0 == 0 {
        return Err(SiblingError::InvalidBar0(bar0_raw));
    }

    let pm = match find_cap(0x01, read)? {
        None => PmState::Missing,
        Some(cap) => {
            let raw = read(cap + 4);
            if raw == u32::MAX {
                PmState::Unreadable { cap }
            } else {
                let pmcsr = raw as u16;
                PmState::Present { cap, pmcsr, d_state: (pmcsr & PCI_PMCSR_STATE_MASK) as u8 }
            }
        }
    };

    let pcie_cap = find_cap(0x10, read)?;
    let transactions_pending = match pcie_cap {
        None => None,
        Some(cap) => {
            let devctl_sta = read(cap + 8);
            if devctl_sta == u32::MAX {
                None
            } else {
                let devsta = (devctl_sta >> 16) as u16;
                Some(devsta & PCIE_DEVSTA_TRPND != 0)
            }
        }
    };

    let id_after = read(0x00);
    if id_after != expected_id {
        return Err(SiblingError::Identity(id_after));
    }

    Ok(SiblingPciReceipt {
        pci_id: expected_id,
        command,
        mem_decode: command & PCI_COMMAND_MEM_SPACE != 0,
        bus_master: command & PCI_COMMAND_BUS_MASTER != 0,
        pm,
        pcie_cap,
        transactions_pending,
        bar0,
    })
}

/// Read the sibling function's PCI state twice and require stability across both samples.
pub(crate) fn read_sibling_pci(
    expected_id: u32,
    mut read: impl FnMut(u8) -> u32,
) -> Result<SiblingPciReceipt, SiblingError> {
    if expected_id == 0 || expected_id == u32::MAX {
        return Err(SiblingError::Identity(expected_id));
    }
    let first = sample_once(expected_id, &mut read)?;
    let second = sample_once(expected_id, &mut read)?;
    if first != second {
        return Err(SiblingError::UnstableState);
    }
    Ok(first)
}

/// Strictly bound x17 GA104 diagnostic: requires `01:00.0 == 10de:24dd` and
/// `01:00.1 == 10de:228b` before returning a read-only sibling receipt.
pub(crate) fn read_x17_ga104_sibling(
    bus: u8,
    dev: u8,
    func0_id: u32,
    read_fn1: impl FnMut(u8) -> u32,
) -> Result<SiblingPciReceipt, SiblingError> {
    if bus != X17_GPU_BUS || dev != X17_GPU_DEV || func0_id != X17_GPU_ID {
        return Err(SiblingError::WrongGpuFunction { bus, dev, func0_id });
    }
    read_sibling_pci(X17_HDA_ID, read_fn1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const X17_HDA_ID: u32 = 0x228b_10de;

    fn fake_hda(offset: u8) -> u32 {
        match offset {
            0x00 => X17_HDA_ID,
            0x04 => (1 << 20) | u32::from(PCI_COMMAND_MEM_SPACE),
            0x10 => 0x8400_0000,
            0x34 => 0x60,
            0x60 => (0x78 << 8) | 0x01, // PM cap at 0x60, next = 0x78
            0x64 => 0x0008,             // PMCSR: D0 (bits 1:0 == 0), NoSoftRst
            0x78 => 0x0010,             // PCIe cap at 0x78, next = 0
            0x80 => 0x0000_0000,        // DEVSTA = 0 (TRPND = 0)
            _ => 0,
        }
    }

    #[test]
    fn reads_clean_sibling_pm_pcie_command_and_bar0() {
        let r = read_sibling_pci(X17_HDA_ID, fake_hda).unwrap();
        assert_eq!(r.pci_id, X17_HDA_ID);
        assert_eq!(r.command, PCI_COMMAND_MEM_SPACE);
        assert!(r.mem_decode);
        assert!(!r.bus_master);
        assert_eq!(r.pm, PmState::Present { cap: 0x60, pmcsr: 0x0008, d_state: 0 });
        assert_eq!(r.pcie_cap, Some(0x78));
        assert_eq!(r.transactions_pending, Some(false));
        assert_eq!(r.bar0, 0x8400_0000);
    }

    #[test]
    fn distinguishes_missing_and_unreadable_pm_and_reports_pending_transactions() {
        // Missing PM cap (capability list jumps straight to PCIe at 0x78) + TRPND=1
        let r_missing = read_sibling_pci(X17_HDA_ID, |off| match off {
            0x34 => 0x78,
            0x80 => u32::from(PCIE_DEVSTA_TRPND) << 16,
            _ => fake_hda(off),
        })
        .unwrap();
        assert_eq!(r_missing.pm, PmState::Missing);
        assert_eq!(r_missing.transactions_pending, Some(true));

        // Present PM cap at 0x60, but PMCSR reads 0xffff_ffff (Unreadable, NOT D0)
        let r_unreadable = read_sibling_pci(X17_HDA_ID, |off| match off {
            0x64 => u32::MAX,
            _ => fake_hda(off),
        })
        .unwrap();
        assert_eq!(r_unreadable.pm, PmState::Unreadable { cap: 0x60 });
    }

    #[test]
    fn fresh_epoch_requires_d0_disabled_bus_master_and_observed_clear_pending() {
        let clean = read_sibling_pci(X17_HDA_ID, fake_hda).unwrap();
        assert!(clean.quiet_in_d0());
        for (offset, value) in [
            (0x64, 0x000b), // D3hot
            (0x64, u32::MAX), // Unreadable PMCSR
            (0x80, u32::from(PCIE_DEVSTA_TRPND) << 16),
            (0x78, 0), // Missing PCIe capability
            (0x04, fake_hda(0x04) | u32::from(PCI_COMMAND_BUS_MASTER)),
        ] {
            let receipt = read_sibling_pci(X17_HDA_ID, |at| {
                if at == offset { value } else { fake_hda(at) }
            }).unwrap();
            assert_eq!(receipt.pci_id, clean.pci_id);
            assert_eq!(receipt.bar0, clean.bar0);
            assert!(!receipt.quiet_in_d0(), "config offset {offset:#x}");
        }
    }

    #[test]
    fn rejects_changed_identity_and_unstable_bar0() {
        // Identity changes between first and second read
        let mut id_reads = 0u32;
        let err_id = read_sibling_pci(X17_HDA_ID, |off| {
            if off == 0x00 {
                id_reads += 1;
                if id_reads == 2 { return u32::MAX; }
            }
            fake_hda(off)
        })
        .unwrap_err();
        assert_eq!(err_id, SiblingError::Identity(u32::MAX));
        assert_eq!(err_id.reason(), "sibling_identity_unreadable");

        // BAR0 changes between first and second sample
        let mut bar_reads = 0u32;
        let err_bar = read_sibling_pci(X17_HDA_ID, |off| {
            if off == 0x10 {
                bar_reads += 1;
                if bar_reads == 2 { return 0x8500_0000; }
            }
            fake_hda(off)
        })
        .unwrap_err();
        assert_eq!(err_bar, SiblingError::UnstableState);
        assert_eq!(err_bar.reason(), "sibling_pci_state_changed");
    }

    #[test]
    fn rejects_wrong_x17_gpu_or_sibling_device_ids() {
        let mut fn1_touched = false;
        // Wrong bus/dev
        assert_eq!(
            read_x17_ga104_sibling(2, 0, X17_GPU_ID, |_| { fn1_touched = true; 0 }),
            Err(SiblingError::WrongGpuFunction { bus: 2, dev: 0, func0_id: X17_GPU_ID })
        );
        // Wrong function 0 GPU ID (e.g. 10de:249c instead of x17 10de:24dd)
        let err_gpu = read_x17_ga104_sibling(1, 0, 0x249c_10de, |_| { fn1_touched = true; 0 }).unwrap_err();
        assert_eq!(err_gpu.reason(), "wrong_x17_gpu_function");
        assert!(!fn1_touched, "must not read fn1 when fn0 does not match x17 01:00.0 10de:24dd");

        // Correct fn0 (01:00.0 = 10de:24dd), but wrong fn1 audio ID (e.g. 10de:228e instead of 10de:228b)
        let err_sib = read_x17_ga104_sibling(1, 0, X17_GPU_ID, |off| {
            if off == 0x00 { 0x228e_10de } else { fake_hda(off) }
        })
        .unwrap_err();
        assert_eq!(err_sib, SiblingError::Identity(0x228e_10de));
        assert_eq!(err_sib.reason(), "sibling_identity_changed");

        // Exact x17 match succeeds
        assert!(read_x17_ga104_sibling(1, 0, X17_GPU_ID, fake_hda).is_ok());
    }
}
