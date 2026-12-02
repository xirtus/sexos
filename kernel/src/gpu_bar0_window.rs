// SPDX-License-Identifier: GPL-3.0-only
//! Pure BOOT-time 4-page supervisor UC mapping plan and runtime read guard for
//! GA104 BAR0 postflight.
//!
//! Because `kernel/src/boot_memory.rs::kernel_mmio()` enforces `require_boot()`,
//! a runtime kernel postflight after PD 53 exits cannot allocate new MMIO
//! mappings. This module models a pre-established BOOT supervisor mapping of
//! only the four 4 KiB BAR0 pages needed by `gpu_bar0_postflight`:
//! - page 0 (`+0x0000_0000`): `PMC_BOOT_0` (`0x0000_0000`)
//! - page 1 (`+0x0010_0000`): `FLUSH_SYSMEM_LO` (`0x0010_0c10`), `FLUSH_SYSMEM_HI` (`0x0010_0c40`)
//! - page 2 (`+0x0011_1000`): `GSP_RISCV_CPUCTL` (`0x0011_1388`)
//! - page 3 (`+0x001f_a000`): `PFB_WPR2_ADDR_HI` (`0x001f_a828`)
//!
//! **Scope boundary:** Pure address/guard model only. Never calls `kernel_mmio`,
//! never dereferences raw pointers, never triggers FLR, and never clears
//! `GPU_QUARANTINED`.

pub(crate) const PAGE_BYTES: u64 = 4096;
pub(crate) const GA104_BAR0_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB
pub(crate) const PCI_COMMAND_MEM_SPACE: u16 = 0x0002;
pub(crate) const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;

/// The four 4 KiB page bases inside GA104 BAR0 required for postflight.
pub(crate) const POSTFLIGHT_PAGE_OFFSETS: [u32; 4] = [
    0x0000_0000, // PMC_BOOT_0
    0x0010_0000, // FLUSH_SYSMEM_LO / FLUSH_SYSMEM_HI
    0x0011_1000, // GSP_RISCV_CPUCTL
    0x001f_a000, // PFB_WPR2_ADDR_HI
];

/// Exact 5 BAR0 register offsets permitted through the postflight window.
pub(crate) const ALLOWED_OFFSETS: [u32; 5] = [
    0x0000_0000, // PMC_BOOT_0
    0x0010_0c10, // FLUSH_SYSMEM_LO
    0x0010_0c40, // FLUSH_SYSMEM_HI
    0x0011_1388, // GSP_RISCV_CPUCTL
    0x001f_a828, // PFB_WPR2_ADDR_HI
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BootBar0Plan {
    pub(crate) bdf: u16,
    pub(crate) pci_id: u32,
    pub(crate) boot_bar0: u64,
    pub(crate) physical_pages: [u64; 4],
}

/// Sealed runtime descriptor holding the 4 pre-mapped supervisor UC page VAs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BootBar0Window {
    bdf: u16,
    pci_id: u32,
    boot_bar0: u64,
    supervisor_vas: [u64; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RuntimePciGuard {
    pub(crate) bdf: u16,
    pub(crate) pci_id: u32,
    pub(crate) current_bar0: u64,
    pub(crate) config_command: u16,
    pub(crate) transactions_pending: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bar0WindowError {
    InvalidBootIdentity,
    InvalidBootBar0(u64),
    InvalidSupervisorVa { index: usize, va: u64 },
    GuardIdentityMismatch,
    Bar0Drifted { boot_bar0: u64, current_bar0: u64 },
    MemoryDecodeDisabled(u16),
    BusMasterEnabled(u16),
    TransactionsPending,
    OffsetNotPermitted(u32),
}

impl Bar0WindowError {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::InvalidBootIdentity => "invalid_boot_gpu_identity",
            Self::InvalidBootBar0(_) => "invalid_boot_bar0",
            Self::InvalidSupervisorVa { .. } => "invalid_supervisor_bar0_va",
            Self::GuardIdentityMismatch => "bar0_guard_identity_mismatch",
            Self::Bar0Drifted { .. } => "bar0_physical_address_drifted",
            Self::MemoryDecodeDisabled(_) => "bar0_mem_decode_disabled",
            Self::BusMasterEnabled(_) => "bar0_bus_master_enabled",
            Self::TransactionsPending => "bar0_transactions_pending",
            Self::OffsetNotPermitted(_) => "bar0_offset_not_permitted",
        }
    }
}

/// Compute the 4 physical 4 KiB pages to map supervisor-only UC at BOOT.
pub(crate) fn plan_boot_bar0_pages(
    bdf: u16,
    pci_id: u32,
    boot_bar0: u64,
) -> Result<BootBar0Plan, Bar0WindowError> {
    if bdf == 0 || bdf == u16::MAX || pci_id == 0 || pci_id == u32::MAX {
        return Err(Bar0WindowError::InvalidBootIdentity);
    }
    // GA104 BAR0 is a 16 MiB 32-bit MMIO BAR.
    if boot_bar0 == 0
        || boot_bar0 & (GA104_BAR0_BYTES - 1) != 0
        || boot_bar0.checked_add(GA104_BAR0_BYTES).is_none_or(|end| end > u64::from(u32::MAX) + 1)
    {
        return Err(Bar0WindowError::InvalidBootBar0(boot_bar0));
    }
    let mut physical_pages = [0u64; 4];
    for i in 0..4 {
        physical_pages[i] = boot_bar0 + u64::from(POSTFLIGHT_PAGE_OFFSETS[i]);
    }
    Ok(BootBar0Plan { bdf, pci_id, boot_bar0, physical_pages })
}

impl BootBar0Window {
    /// Seal the 4 supervisor-only UC virtual page bases allocated at BOOT.
    pub(crate) fn seal(plan: BootBar0Plan, supervisor_vas: [u64; 4]) -> Result<Self, Bar0WindowError> {
        for (index, &va) in supervisor_vas.iter().enumerate() {
            // Must be non-zero, 4 KiB-aligned, canonical high-half supervisor VA, and unique.
            if va == 0 || va & (PAGE_BYTES - 1) != 0 || (va >> 48) != 0xffff {
                return Err(Bar0WindowError::InvalidSupervisorVa { index, va });
            }
            if supervisor_vas[..index].contains(&va) {
                return Err(Bar0WindowError::InvalidSupervisorVa { index, va });
            }
        }
        Ok(Self {
            bdf: plan.bdf,
            pci_id: plan.pci_id,
            boot_bar0: plan.boot_bar0,
            supervisor_vas,
        })
    }

    /// Resolve one permitted BAR0 register offset to its pre-mapped supervisor VA
    /// only after confirming PCI identity, exact `boot_bar0`, Memory decode ON,
    /// Bus Master OFF, and `transactions_pending == false`.
    pub(crate) fn resolve_read_va(
        &self,
        guard: RuntimePciGuard,
        offset: u32,
    ) -> Result<u64, Bar0WindowError> {
        if guard.bdf != self.bdf || guard.pci_id != self.pci_id {
            return Err(Bar0WindowError::GuardIdentityMismatch);
        }
        if guard.current_bar0 != self.boot_bar0 {
            return Err(Bar0WindowError::Bar0Drifted {
                boot_bar0: self.boot_bar0,
                current_bar0: guard.current_bar0,
            });
        }
        if guard.config_command & PCI_COMMAND_MEM_SPACE == 0 {
            return Err(Bar0WindowError::MemoryDecodeDisabled(guard.config_command));
        }
        if guard.config_command & PCI_COMMAND_BUS_MASTER != 0 {
            return Err(Bar0WindowError::BusMasterEnabled(guard.config_command));
        }
        if guard.transactions_pending {
            return Err(Bar0WindowError::TransactionsPending);
        }
        if !ALLOWED_OFFSETS.contains(&offset) {
            return Err(Bar0WindowError::OffsetNotPermitted(offset));
        }
        let page_off = offset & !0xfff;
        let in_page = u64::from(offset & 0xfff);
        let idx = POSTFLIGHT_PAGE_OFFSETS
            .iter()
            .position(|&p| p == page_off)
            .ok_or(Bar0WindowError::OffsetNotPermitted(offset))?;
        Ok(self.supervisor_vas[idx] + in_page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const X17_BDF: u16 = 0x0100;
    const X17_ID: u32 = 0x24dd_10de;
    const X17_BAR0: u64 = 0x8300_0000;
    const SUP_VAS: [u64; 4] = [
        0xffff_8800_0001_0000,
        0xffff_8800_0001_1000,
        0xffff_8800_0001_2000,
        0xffff_8800_0001_3000,
    ];

    fn ok_guard() -> RuntimePciGuard {
        RuntimePciGuard {
            bdf: X17_BDF,
            pci_id: X17_ID,
            current_bar0: X17_BAR0,
            config_command: PCI_COMMAND_MEM_SPACE,
            transactions_pending: false,
        }
    }

    #[test]
    fn plans_four_boot_pages_and_resolves_only_the_five_postflight_offsets() {
        let plan = plan_boot_bar0_pages(X17_BDF, X17_ID, X17_BAR0).unwrap();
        assert_eq!(
            plan.physical_pages,
            [0x8300_0000, 0x8310_0000, 0x8311_1000, 0x831f_a000]
        );
        let win = BootBar0Window::seal(plan, SUP_VAS).unwrap();
        assert_eq!(win.resolve_read_va(ok_guard(), 0x0000_0000), Ok(SUP_VAS[0]));
        assert_eq!(win.resolve_read_va(ok_guard(), 0x0010_0c10), Ok(SUP_VAS[1] + 0xc10));
        assert_eq!(win.resolve_read_va(ok_guard(), 0x0010_0c40), Ok(SUP_VAS[1] + 0xc40));
        assert_eq!(win.resolve_read_va(ok_guard(), 0x0011_1388), Ok(SUP_VAS[2] + 0x388));
        assert_eq!(win.resolve_read_va(ok_guard(), 0x001f_a828), Ok(SUP_VAS[3] + 0x828));

        // Arbitrary BAR0 offset (even inside one of the 4 pages) is rejected.
        assert_eq!(
            win.resolve_read_va(ok_guard(), 0x0000_0004).unwrap_err().reason(),
            "bar0_offset_not_permitted"
        );
    }

    #[test]
    fn rejects_bar0_drift_bus_master_disabled_decode_and_low_half_vas() {
        assert_eq!(
            plan_boot_bar0_pages(X17_BDF, X17_ID, 0x8300_1000),
            Err(Bar0WindowError::InvalidBootBar0(0x8300_1000))
        );
        let plan = plan_boot_bar0_pages(X17_BDF, X17_ID, X17_BAR0).unwrap();
        // Low-half user VA rejected at seal time
        let mut bad_vas = SUP_VAS;
        bad_vas[2] = 0x0000_0000_1000_0000;
        assert_eq!(
            BootBar0Window::seal(plan, bad_vas),
            Err(Bar0WindowError::InvalidSupervisorVa { index: 2, va: bad_vas[2] })
        );

        let win = BootBar0Window::seal(plan, SUP_VAS).unwrap();
        let mut drifted = ok_guard();
        drifted.current_bar0 = 0x8400_0000;
        assert_eq!(
            win.resolve_read_va(drifted, 0x0000_0000),
            Err(Bar0WindowError::Bar0Drifted { boot_bar0: X17_BAR0, current_bar0: 0x8400_0000 })
        );

        let mut bm_on = ok_guard();
        bm_on.config_command = PCI_COMMAND_MEM_SPACE | PCI_COMMAND_BUS_MASTER;
        assert_eq!(
            win.resolve_read_va(bm_on, 0x0000_0000),
            Err(Bar0WindowError::BusMasterEnabled(PCI_COMMAND_MEM_SPACE | PCI_COMMAND_BUS_MASTER))
        );

        let mut no_mem = ok_guard();
        no_mem.config_command = 0;
        assert_eq!(
            win.resolve_read_va(no_mem, 0x0000_0000),
            Err(Bar0WindowError::MemoryDecodeDisabled(0))
        );
    }
}
