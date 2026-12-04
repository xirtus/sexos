// SPDX-License-Identifier: GPL-3.0-only
//! Pure BOOT-time 4-page supervisor UC mapping plan and runtime read guard for
//! x17 GA104 (`01:00.0`, `10de:24dd`) BAR0 postflight.
//!
//! Because `kernel/src/boot_memory.rs::kernel_mmio()` enforces `require_boot()`,
//! a runtime kernel postflight after PD 53 exits cannot allocate new MMIO
//! mappings. This module models a pre-established BOOT supervisor mapping of
//! only the four 4 KiB BAR0 pages needed by `gpu_bar0_postflight`:
//! - page 0 (`+0x0000_0000`): `PMC_BOOT_0` (`0x0000_0000`)
//! - page 1 (`+0x0010_0000`): `FLUSH_SYSMEM_LO` (`0x0010_0c10`), `FLUSH_SYSMEM_HI` (`0x0010_0c40`)
//! - page 2 (`+0x0011_1000`): `GSP_RISCV_CPUCTL` (`0x0011_1388`)
//! - page 3 (`+0x001f_a000`): `PFB_WPR2_ADDR_LO/HI` (`0x001f_a824/0x001f_a828`)
//!
//! **Mathematical-plan boundary:** The four `supervisor_vas` passed to
//! [`BootBar0Window::seal`] are caller-supplied addresses in this pure model.
//! Checking the kernel's BOOT shared-VA arena and uniqueness does **not**
//! prove that page tables actually map those VAs to `physical_pages` with
//! supervisor-only UC attributes; a trusted BOOT mapper must create and verify
//! those PTEs before any live pointer dereference. Never calls `kernel_mmio`,
//! never dereferences raw pointers, never triggers FLR, and never clears
//! `GPU_QUARANTINED`.

pub(crate) const X17_GPU_BDF: u16 = 0x0100; // 01:00.0
pub(crate) const X17_GPU_PCI_ID: u32 = 0x24dd_10de;
pub(crate) const PAGE_BYTES: u64 = 4096;
pub(crate) const GA104_BAR0_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB
// `memory::va_allocator` currently reserves kernel MMIO VAs in this canonical
// low-half range. Supervisor-only access is established by PTE.USER=0, not by
// a high-half address. Keep these bounds in sync with that allocator.
const KERNEL_MMIO_VA_START: u64 = 0x4000_0000_0000;
const KERNEL_MMIO_VA_END: u64 = 0x4444_4444_0000;
#[cfg(not(test))]
const _: () = {
    assert!(KERNEL_MMIO_VA_START == crate::memory::va_allocator::SHARED_VA_START);
    assert!(KERNEL_MMIO_VA_END == crate::memory::va_allocator::SHARED_VA_END);
};
pub(crate) const PCI_COMMAND_MEM_SPACE: u16 = 0x0002;
pub(crate) const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;

/// x86_64 4 KiB leaf PTE bits matching `kernel/src/boot_memory.rs::try_kernel_mmio_readonly`
/// (`PRESENT | NO_EXECUTE | NO_CACHE | WRITE_THROUGH`, `WRITABLE = 0`, `pkey = 0`, `USER = 0`, `PAT/PS = 0`).
pub(crate) const PTE_PRESENT: u64 = 1 << 0;
pub(crate) const PTE_WRITABLE: u64 = 1 << 1;
pub(crate) const PTE_USER: u64 = 1 << 2;
pub(crate) const PTE_PWT: u64 = 1 << 3;
pub(crate) const PTE_PCD: u64 = 1 << 4;
pub(crate) const PTE_PAT_OR_PS: u64 = 1 << 7;
pub(crate) const PTE_ADDR_MASK: u64 = 0x000f_ffff_ffff_f000;
pub(crate) const PTE_PKEY_MASK: u64 = 0xf << 59;
pub(crate) const PTE_NX: u64 = 1 << 63;

/// `IA32_PAT` MSR (`0x277`). PTE bits `PAT=0, PCD=1, PWT=1` select PAT entry 3
/// (byte 3, bits `31:24`), which must encode `0x00` (UC, Uncacheable).
pub(crate) const IA32_PAT_MSR: u32 = 0x0000_0277;
pub(crate) const PAT_TYPE_UC: u8 = 0x00;

/// The four 4 KiB page bases inside GA104 BAR0 required for postflight.
pub(crate) const POSTFLIGHT_PAGE_OFFSETS: [u32; 4] = [
    0x0000_0000, // PMC_BOOT_0
    0x0010_0000, // FLUSH_SYSMEM_LO / FLUSH_SYSMEM_HI
    0x0011_1000, // GSP_RISCV_CPUCTL
    0x001f_a000, // PFB_WPR2_ADDR_HI
];

/// Exact 5 BAR0 register offsets permitted through the postflight window.
pub(crate) const ALLOWED_OFFSETS: [u32; 6] = [
    0x0000_0000, // PMC_BOOT_0
    0x0010_0c10, // FLUSH_SYSMEM_LO
    0x0010_0c40, // FLUSH_SYSMEM_HI
    0x0011_1388, // GSP_RISCV_CPUCTL
    0x001f_a824, // PFB_WPR2_ADDR_LO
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
    /// `None` if PCI PM capability is missing or unreadable (never defaulted to D0).
    pub(crate) pmcsr: Option<u16>,
}

/// Raw two-pass read-only BAR0 observation captured through a sealed [`BootBar0Window`].
/// Does not imply reset completion or quarantine release; callers must feed this
/// into `gpu_bar0_postflight` for post-reset qualification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RuntimeBar0Observation {
    pub(crate) ia32_pat: u64,
    pub(crate) boot0: u32,
    pub(crate) flush_low: u32,
    pub(crate) flush_high: u32,
    pub(crate) gsp_riscv_cpuctl: u32,
    pub(crate) wpr2_lo: u32,
    pub(crate) wpr2_hi: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bar0WindowError {
    WrongBootDevice { bdf: u16, pci_id: u32 },
    InvalidBootBar0(u64),
    InvalidSupervisorVa { index: usize, va: u64 },
    PatEntry3NotUc { ia32_pat: u64, entry3: u8 },
    PteReadFailed { index: usize, va: u64 },
    PteNotPresent { index: usize, pte: u64 },
    PteWritable { index: usize, pte: u64 },
    PteUserAccessible { index: usize, pte: u64 },
    PteExecutable { index: usize, pte: u64 },
    PteNonZeroPkey { index: usize, pte: u64 },
    PteWrongCacheAttr { index: usize, pte: u64 },
    PteWrongPhysicalPage { index: usize, expected_pa: u64, observed_pa: u64 },
    GuardIdentityMismatch,
    PciConfigUnavailable,
    PcieCapabilityUnavailable,
    Bar0Drifted { boot_bar0: u64, current_bar0: u64 },
    MemoryDecodeDisabled(u16),
    BusMasterEnabled(u16),
    TransactionsPending,
    PmCapabilityUnavailable,
    NotInD0(u16),
    GuardChangedDuringReads { before: RuntimePciGuard, after: RuntimePciGuard },
    Bar0BusUnavailable { offset: u32 },
    Bar0UnstableRead { offset: u32, first: u32, second: u32 },
    OffsetNotPermitted(u32),
}

impl Bar0WindowError {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::WrongBootDevice { .. } => "wrong_boot_gpu_device",
            Self::InvalidBootBar0(_) => "invalid_boot_bar0",
            Self::InvalidSupervisorVa { .. } => "invalid_supervisor_bar0_va",
            Self::PatEntry3NotUc { .. } => "ia32_pat_entry3_not_uc",
            Self::PteReadFailed { .. } => "bar0_pte_read_failed",
            Self::PteNotPresent { .. } => "bar0_pte_not_present",
            Self::PteWritable { .. } => "bar0_pte_writable",
            Self::PteUserAccessible { .. } => "bar0_pte_user_accessible",
            Self::PteExecutable { .. } => "bar0_pte_executable",
            Self::PteNonZeroPkey { .. } => "bar0_pte_nonzero_pkey",
            Self::PteWrongCacheAttr { .. } => "bar0_pte_wrong_cache_attr",
            Self::PteWrongPhysicalPage { .. } => "bar0_pte_wrong_physical_page",
            Self::GuardIdentityMismatch => "bar0_guard_identity_mismatch",
            Self::PciConfigUnavailable => "bar0_pci_config_unavailable",
            Self::PcieCapabilityUnavailable => "bar0_pcie_cap_unavailable",
            Self::Bar0Drifted { .. } => "bar0_physical_address_drifted",
            Self::MemoryDecodeDisabled(_) => "bar0_mem_decode_disabled",
            Self::BusMasterEnabled(_) => "bar0_bus_master_enabled",
            Self::TransactionsPending => "bar0_transactions_pending",
            Self::PmCapabilityUnavailable => "bar0_pm_cap_unavailable",
            Self::NotInD0(_) => "bar0_function_not_in_d0",
            Self::GuardChangedDuringReads { .. } => "bar0_pci_guard_changed_during_reads",
            Self::Bar0BusUnavailable { .. } => "bar0_bus_unavailable",
            Self::Bar0UnstableRead { .. } => "bar0_unstable_read",
            Self::OffsetNotPermitted(_) => "bar0_offset_not_permitted",
        }
    }
}

/// BOOT `try_kernel_mmio_readonly` obtains its VAs from the shared allocator.
/// This range is canonical low-half; the verified PTE, not the VA sign bit,
/// makes each page supervisor-only.
fn is_kernel_mmio_arena_page(va: u64) -> bool {
    va >= KERNEL_MMIO_VA_START && va < KERNEL_MMIO_VA_END
        && va & (PAGE_BYTES - 1) == 0
}

/// Compute the 4 physical 4 KiB pages to map supervisor-only UC at BOOT.
/// Bound strictly to x17 GA104 (`01:00.0` / `10de:24dd`) because the offsets
/// and 16 MiB BAR0 layout are GA104-specific.
pub(crate) fn plan_boot_bar0_pages(
    bdf: u16,
    pci_id: u32,
    boot_bar0: u64,
) -> Result<BootBar0Plan, Bar0WindowError> {
    if bdf != X17_GPU_BDF || pci_id != X17_GPU_PCI_ID {
        return Err(Bar0WindowError::WrongBootDevice { bdf, pci_id });
    }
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

/// Verify that `IA32_PAT` MSR (`0x277`) entry 3 (selected by `PAT=0, PCD=1, PWT=1`)
/// encodes exact `UC` (`0x00`), rejecting `WC` (`0x01`), `WT` (`0x04`), `WB` (`0x06`),
/// `UC-` (`0x07`), or any reserved value.
pub(crate) fn verify_pat_entry3_uc(ia32_pat: u64) -> Result<(), Bar0WindowError> {
    let entry3 = ((ia32_pat >> 24) & 0xff) as u8;
    if entry3 != PAT_TYPE_UC {
        return Err(Bar0WindowError::PatEntry3NotUc { ia32_pat, entry3 });
    }
    Ok(())
}

/// Verify a raw 64-bit x86_64 leaf PTE (as returned by `memory::manager::read_pte_flags`)
/// maps `expected_pa` as a 4 KiB read-only, supervisor-only, non-executable, pkey-0, UC
/// (`WRITABLE=0, PCD=1, PWT=1, PAT/PS=0`) page matching `boot_memory::try_kernel_mmio_readonly`.
pub(crate) fn verify_supervisor_uc_pte(
    index: usize,
    expected_pa: u64,
    raw_pte: u64,
) -> Result<(), Bar0WindowError> {
    if raw_pte & PTE_PRESENT == 0 {
        return Err(Bar0WindowError::PteNotPresent { index, pte: raw_pte });
    }
    if raw_pte & PTE_WRITABLE != 0 {
        return Err(Bar0WindowError::PteWritable { index, pte: raw_pte });
    }
    if raw_pte & PTE_USER != 0 {
        return Err(Bar0WindowError::PteUserAccessible { index, pte: raw_pte });
    }
    if raw_pte & PTE_NX == 0 {
        return Err(Bar0WindowError::PteExecutable { index, pte: raw_pte });
    }
    if raw_pte & PTE_PKEY_MASK != 0 {
        return Err(Bar0WindowError::PteNonZeroPkey { index, pte: raw_pte });
    }
    // Require PCD=1, PWT=1, and PAT/PS=0 (rejects WB, WT, WC/PAT, and 2 MiB/1 GiB huge pages).
    let uc_bits = raw_pte & (PTE_PCD | PTE_PWT | PTE_PAT_OR_PS);
    if uc_bits != (PTE_PCD | PTE_PWT) {
        return Err(Bar0WindowError::PteWrongCacheAttr { index, pte: raw_pte });
    }
    let observed_pa = raw_pte & PTE_ADDR_MASK;
    if observed_pa != expected_pa {
        return Err(Bar0WindowError::PteWrongPhysicalPage {
            index,
            expected_pa,
            observed_pa,
        });
    }
    Ok(())
}

impl BootBar0Window {
    /// Seal the 4 supervisor-only UC virtual page bases allocated at BOOT
    /// (mathematical plan only; does not inspect PTEs).
    pub(crate) fn seal(plan: BootBar0Plan, supervisor_vas: [u64; 4]) -> Result<Self, Bar0WindowError> {
        for (index, &va) in supervisor_vas.iter().enumerate() {
            if !is_kernel_mmio_arena_page(va) || supervisor_vas[..index].contains(&va) {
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

    /// Seal the 4 supervisor VAs only after confirming `IA32_PAT` entry 3 is UC
    /// (`0x00`) and a read-only PTE lookup (e.g. `memory::manager::read_pte_flags`)
    /// confirms every page maps its exact planned physical BAR0 page with
    /// supervisor-only, NX, pkey-0, `PCD=1, PWT=1, PAT/PS=0` flags.
    pub(crate) fn seal_verified(
        plan: BootBar0Plan,
        supervisor_vas: [u64; 4],
        ia32_pat: u64,
        mut read_pte: impl FnMut(u64) -> Result<u64, &'static str>,
    ) -> Result<Self, Bar0WindowError> {
        verify_pat_entry3_uc(ia32_pat)?;
        let win = Self::seal(plan, supervisor_vas)?;
        for (index, (&va, &pa)) in supervisor_vas.iter().zip(plan.physical_pages.iter()).enumerate() {
            let raw_pte = read_pte(va).map_err(|_| Bar0WindowError::PteReadFailed { index, va })?;
            verify_supervisor_uc_pte(index, pa, raw_pte)?;
        }
        Ok(win)
    }

    /// Re-verify that all 4 sealed supervisor VAs still map their exact BOOT
    /// physical BAR0 pages with supervisor-only, NX, pkey-0, UC PTE flags.
    pub(crate) fn verify_ptes(
        &self,
        mut read_pte: impl FnMut(u64) -> Result<u64, &'static str>,
    ) -> Result<(), Bar0WindowError> {
        for (index, (&va, &off)) in self
            .supervisor_vas
            .iter()
            .zip(POSTFLIGHT_PAGE_OFFSETS.iter())
            .enumerate()
        {
            let pa = self.boot_bar0 + u64::from(off);
            let raw_pte = read_pte(va).map_err(|_| Bar0WindowError::PteReadFailed { index, va })?;
            verify_supervisor_uc_pte(index, pa, raw_pte)?;
        }
        Ok(())
    }

    fn check_guard(&self, guard: RuntimePciGuard) -> Result<(), Bar0WindowError> {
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
        let Some(pmcsr) = guard.pmcsr else {
            return Err(Bar0WindowError::PmCapabilityUnavailable);
        };
        if pmcsr == u16::MAX {
            return Err(Bar0WindowError::PmCapabilityUnavailable);
        }
        let d_state = pmcsr & 0x0003;
        if d_state != 0 {
            return Err(Bar0WindowError::NotInD0(d_state));
        }
        Ok(())
    }

    /// Resolve one permitted BAR0 register offset to its pre-mapped supervisor VA
    /// only after confirming PCI identity, exact `boot_bar0`, Memory decode ON,
    /// Bus Master OFF, and `transactions_pending == false`.
    pub(crate) fn resolve_read_va(
        &self,
        guard: RuntimePciGuard,
        offset: u32,
    ) -> Result<u64, Bar0WindowError> {
        self.check_guard(guard)?;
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

    /// Recheck PCI identity, BAR0, Command, TRPND, and PMCSR D0 **after** BAR0 reads
    /// complete and verify no PCI state changed across the read window.
    pub(crate) fn verify_post_read_guard(
        &self,
        before: RuntimePciGuard,
        after: RuntimePciGuard,
    ) -> Result<(), Bar0WindowError> {
        self.check_guard(before)?;
        self.check_guard(after)?;
        if before != after {
            return Err(Bar0WindowError::GuardChangedDuringReads { before, after });
        }
        Ok(())
    }

    /// Execute a strictly read-only, two-pass runtime BAR0 observation gated by:
    /// 1. current CPU `IA32_PAT` entry 3 == UC,
    /// 2. pre-read PCI identity / BAR0 / Command / TRPND / PM D0 guard,
    /// 3. two consecutive reads of all 6 allowed offsets via pre-mapped VAs
    ///    (rejecting `u32::MAX` or any instability across the two passes), and
    /// 4. post-read PCI guard matching `before`.
    ///
    /// Performs **zero** BAR0 reads if PAT or the pre-read PCI guard fails.
    pub(crate) fn sample_runtime_guarded(
        &self,
        ia32_pat: u64,
        before: RuntimePciGuard,
        mut read_va: impl FnMut(u64) -> u32,
        mut read_after_guard: impl FnMut() -> Result<RuntimePciGuard, Bar0WindowError>,
    ) -> Result<RuntimeBar0Observation, Bar0WindowError> {
        verify_pat_entry3_uc(ia32_pat)?;
        self.check_guard(before)?;

        let mut vas = [0u64; 6];
        for (i, &off) in ALLOWED_OFFSETS.iter().enumerate() {
            vas[i] = self.resolve_read_va(before, off)?;
        }

        let mut first = [0u32; 6];
        for (i, &va) in vas.iter().enumerate() {
            let v = read_va(va);
            if v == u32::MAX {
                return Err(Bar0WindowError::Bar0BusUnavailable { offset: ALLOWED_OFFSETS[i] });
            }
            first[i] = v;
        }
        let mut second = [0u32; 6];
        for (i, &va) in vas.iter().enumerate() {
            let v = read_va(va);
            if v == u32::MAX {
                return Err(Bar0WindowError::Bar0BusUnavailable { offset: ALLOWED_OFFSETS[i] });
            }
            if v != first[i] {
                return Err(Bar0WindowError::Bar0UnstableRead {
                    offset: ALLOWED_OFFSETS[i],
                    first: first[i],
                    second: v,
                });
            }
            second[i] = v;
        }

        let after = read_after_guard()?;
        self.verify_post_read_guard(before, after)?;

        Ok(RuntimeBar0Observation {
            ia32_pat,
            boot0: first[0],
            flush_low: first[1],
            flush_high: first[2],
            gsp_riscv_cpuctl: first[3],
            wpr2_lo: first[4],
            wpr2_hi: first[5],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const X17_BAR0: u64 = 0x8300_0000;
    const SUP_VAS: [u64; 4] = [
        0x4000_0001_0000,
        0x4000_0001_1000,
        0x4000_0001_2000,
        0x4000_0001_3000,
    ];

    fn ok_guard() -> RuntimePciGuard {
        RuntimePciGuard {
            bdf: X17_GPU_BDF,
            pci_id: X17_GPU_PCI_ID,
            current_bar0: X17_BAR0,
            config_command: PCI_COMMAND_MEM_SPACE,
            transactions_pending: false,
            pmcsr: Some(0),
        }
    }

    #[test]
    fn plans_four_boot_pages_and_resolves_only_the_six_postflight_offsets() {
        let plan = plan_boot_bar0_pages(X17_GPU_BDF, X17_GPU_PCI_ID, X17_BAR0).unwrap();
        assert_eq!(
            plan.physical_pages,
            [0x8300_0000, 0x8310_0000, 0x8311_1000, 0x831f_a000]
        );
        let win = BootBar0Window::seal(plan, SUP_VAS).unwrap();
        let before = ok_guard();
        assert_eq!(win.resolve_read_va(before, 0x0000_0000), Ok(SUP_VAS[0]));
        assert_eq!(win.resolve_read_va(before, 0x0010_0c10), Ok(SUP_VAS[1] + 0xc10));
        assert_eq!(win.resolve_read_va(before, 0x0010_0c40), Ok(SUP_VAS[1] + 0xc40));
        assert_eq!(win.resolve_read_va(before, 0x0011_1388), Ok(SUP_VAS[2] + 0x388));
        assert_eq!(win.resolve_read_va(before, 0x001f_a824), Ok(SUP_VAS[3] + 0x824));
        assert_eq!(win.resolve_read_va(before, 0x001f_a828), Ok(SUP_VAS[3] + 0x828));
        assert_eq!(win.verify_post_read_guard(before, ok_guard()), Ok(()));

        assert_eq!(
            win.resolve_read_va(before, 0x0000_0004).unwrap_err().reason(),
            "bar0_offset_not_permitted"
        );
    }

    #[test]
    fn rejects_wrong_device_out_of_arena_va_and_post_read_guard_drift() {
        // Wrong BDF or wrong PCI ID rejected before producing any page addresses
        assert_eq!(
            plan_boot_bar0_pages(0x0101, X17_GPU_PCI_ID, X17_BAR0),
            Err(Bar0WindowError::WrongBootDevice { bdf: 0x0101, pci_id: X17_GPU_PCI_ID })
        );
        assert_eq!(
            plan_boot_bar0_pages(X17_GPU_BDF, 0x228b_10de, X17_BAR0),
            Err(Bar0WindowError::WrongBootDevice { bdf: X17_GPU_BDF, pci_id: 0x228b_10de })
        );
        assert_eq!(
            plan_boot_bar0_pages(X17_GPU_BDF, X17_GPU_PCI_ID, 0x8300_1000),
            Err(Bar0WindowError::InvalidBootBar0(0x8300_1000))
        );

        let plan = plan_boot_bar0_pages(X17_GPU_BDF, X17_GPU_PCI_ID, X17_BAR0).unwrap();

        // Noncanonical and high-half addresses are outside this BOOT mapper's arena.
        let mut noncanonical = SUP_VAS;
        noncanonical[1] = 0xffff_0000_0001_0000;
        assert_eq!(
            BootBar0Window::seal(plan, noncanonical),
            Err(Bar0WindowError::InvalidSupervisorVa { index: 1, va: 0xffff_0000_0001_0000 })
        );

        // An unrelated low-half user VA is outside the kernel MMIO arena.
        let mut low_half = SUP_VAS;
        low_half[2] = 0x0000_0000_1000_0000;
        assert_eq!(
            BootBar0Window::seal(plan, low_half),
            Err(Bar0WindowError::InvalidSupervisorVa { index: 2, va: low_half[2] })
        );
        let mut beyond_arena = SUP_VAS;
        beyond_arena[3] = KERNEL_MMIO_VA_END;
        assert_eq!(
            BootBar0Window::seal(plan, beyond_arena),
            Err(Bar0WindowError::InvalidSupervisorVa { index: 3, va: KERNEL_MMIO_VA_END })
        );

        let win = BootBar0Window::seal(plan, SUP_VAS).unwrap();
        let before = ok_guard();
        let mut after_drifted = before;
        after_drifted.current_bar0 = 0x8400_0000;
        assert_eq!(
            win.verify_post_read_guard(before, after_drifted),
            Err(Bar0WindowError::Bar0Drifted { boot_bar0: X17_BAR0, current_bar0: 0x8400_0000 })
        );

        let mut after_cmd = before;
        after_cmd.config_command = PCI_COMMAND_MEM_SPACE | 0x0001; // IO space toggled during read
        assert_eq!(
            win.verify_post_read_guard(before, after_cmd),
            Err(Bar0WindowError::GuardChangedDuringReads { before, after: after_cmd })
        );
    }

    #[test]
    fn seal_verified_checks_exact_physical_page_and_supervisor_uc_pte_attributes() {
        let plan = plan_boot_bar0_pages(X17_GPU_BDF, X17_GPU_PCI_ID, X17_BAR0).unwrap();
        let make_uc_pte = |pa: u64| pa | PTE_PRESENT | PTE_PWT | PTE_PCD | PTE_NX;
        // Standard x86_64 reset IA32_PAT: entry 3 (bits 31:24) = 0x00 (UC).
        const DEFAULT_PAT: u64 = 0x0007_0406_0007_0406;
        assert_eq!(IA32_PAT_MSR, 0x277);

        // Exact matching IA32_PAT entry 3 = UC + supervisor-only UC PTEs succeed
        let ok_win = BootBar0Window::seal_verified(plan, SUP_VAS, DEFAULT_PAT, |va| {
            let idx = SUP_VAS.iter().position(|&v| v == va).unwrap();
            Ok(make_uc_pte(plan.physical_pages[idx]))
        });
        assert!(ok_win.is_ok());

        // Non-UC IA32_PAT entry 3 (WC=0x01, WB=0x06, UC-=0x07) rejected before PTE walk
        for bad_entry3 in [0x01u8, 0x06, 0x07] {
            let bad_pat = (DEFAULT_PAT & !(0xff << 24)) | (u64::from(bad_entry3) << 24);
            let err = BootBar0Window::seal_verified(plan, SUP_VAS, bad_pat, |_| {
                panic!("PTE lookup must not run when IA32_PAT entry 3 is not UC")
            })
            .unwrap_err();
            assert_eq!(err, Bar0WindowError::PatEntry3NotUc { ia32_pat: bad_pat, entry3: bad_entry3 });
            assert_eq!(err.reason(), "ia32_pat_entry3_not_uc");
        }

        // Wrong physical page on page 3 (WPR2 page) is rejected
        let wrong_pa = BootBar0Window::seal_verified(plan, SUP_VAS, DEFAULT_PAT, |va| {
            let idx = SUP_VAS.iter().position(|&v| v == va).unwrap();
            let pa = if idx == 3 { plan.physical_pages[idx] + PAGE_BYTES } else { plan.physical_pages[idx] };
            Ok(make_uc_pte(pa))
        })
        .unwrap_err();
        assert_eq!(
            wrong_pa,
            Bar0WindowError::PteWrongPhysicalPage {
                index: 3,
                expected_pa: 0x831f_a000,
                observed_pa: 0x831f_b000,
            }
        );
        assert_eq!(wrong_pa.reason(), "bar0_pte_wrong_physical_page");

        // Wrong cache attributes: WB (PCD=0, PWT=0) and PAT/huge-page (bit 7 = 1) rejected
        for bad_flags in [PTE_PRESENT | PTE_NX, PTE_PRESENT | PTE_PWT | PTE_PCD | PTE_PAT_OR_PS | PTE_NX] {
            let err = BootBar0Window::seal_verified(plan, SUP_VAS, DEFAULT_PAT, |va| {
                let idx = SUP_VAS.iter().position(|&v| v == va).unwrap();
                Ok(plan.physical_pages[idx] | bad_flags)
            })
            .unwrap_err();
            assert_eq!(err.reason(), "bar0_pte_wrong_cache_attr");
        }

        // Writable leaf PTE rejected (diagnostic BAR0 window must be read-only)
        let writable_err = BootBar0Window::seal_verified(plan, SUP_VAS, DEFAULT_PAT, |va| {
            let idx = SUP_VAS.iter().position(|&v| v == va).unwrap();
            let extra = if idx == 1 { PTE_WRITABLE } else { 0 };
            Ok(make_uc_pte(plan.physical_pages[idx]) | extra)
        })
        .unwrap_err();
        assert_eq!(
            writable_err,
            Bar0WindowError::PteWritable {
                index: 1,
                pte: make_uc_pte(plan.physical_pages[1]) | PTE_WRITABLE,
            }
        );
        assert_eq!(writable_err.reason(), "bar0_pte_writable");

        // User-accessible PTE rejected
        let user_err = BootBar0Window::seal_verified(plan, SUP_VAS, DEFAULT_PAT, |va| {
            let idx = SUP_VAS.iter().position(|&v| v == va).unwrap();
            Ok(make_uc_pte(plan.physical_pages[idx]) | PTE_USER)
        })
        .unwrap_err();
        assert_eq!(user_err.reason(), "bar0_pte_user_accessible");

        // Executable PTE (missing NX) rejected
        let exec_err = BootBar0Window::seal_verified(plan, SUP_VAS, DEFAULT_PAT, |va| {
            let idx = SUP_VAS.iter().position(|&v| v == va).unwrap();
            Ok(make_uc_pte(plan.physical_pages[idx]) & !PTE_NX)
        })
        .unwrap_err();
        assert_eq!(exec_err.reason(), "bar0_pte_executable");
    }

    #[test]
    fn sample_runtime_guarded_never_reads_bar0_when_pre_guards_fail_and_catches_post_drift() {
        const DEFAULT_PAT: u64 = 0x0007_0406_0007_0406;
        let plan = plan_boot_bar0_pages(X17_GPU_BDF, X17_GPU_PCI_ID, X17_BAR0).unwrap();
        let win = BootBar0Window::seal(plan, SUP_VAS).unwrap();

        // Pre-guard failures must perform ZERO BAR0 VA reads
        let mut touched = false;
        let mut fail_if_read = |_va: u64| { touched = true; 0 };

        let mut no_pm = ok_guard();
        no_pm.pmcsr = None;
        assert_eq!(
            win.sample_runtime_guarded(DEFAULT_PAT, no_pm, &mut fail_if_read, || Ok(no_pm)),
            Err(Bar0WindowError::PmCapabilityUnavailable)
        );

        let mut d3 = ok_guard();
        d3.pmcsr = Some(3);
        assert_eq!(
            win.sample_runtime_guarded(DEFAULT_PAT, d3, &mut fail_if_read, || Ok(d3)),
            Err(Bar0WindowError::NotInD0(3))
        );

        let bad_pat = DEFAULT_PAT | (0x06 << 24);
        assert_eq!(
            win.sample_runtime_guarded(bad_pat, ok_guard(), &mut fail_if_read, || Ok(ok_guard())),
            Err(Bar0WindowError::PatEntry3NotUc { ia32_pat: bad_pat, entry3: 0x06 })
        );
        assert!(!touched, "BAR0 must never be read when PAT or PCI pre-guards fail");

        // Clean two-pass observation succeeds
        let fake_va = |va: u64| match va {
            v if v == SUP_VAS[0] => 0x1740_00a1,
            v if v == SUP_VAS[1] + 0xc10 => 0x0050_0100,
            v if v == SUP_VAS[1] + 0xc40 => 0,
            v if v == SUP_VAS[2] + 0x388 => 0,
            v if v == SUP_VAS[3] + 0x824 => 0x01ff_e000,
            v if v == SUP_VAS[3] + 0x828 => 0,
            other => panic!("unexpected VA {other:#x}"),
        };
        let obs = win.sample_runtime_guarded(DEFAULT_PAT, ok_guard(), fake_va, || Ok(ok_guard())).unwrap();
        assert_eq!(obs.boot0, 0x1740_00a1);
        assert_eq!(obs.flush_low, 0x0050_0100);
        assert_eq!(obs.wpr2_lo, 0x01ff_e000);
        assert_eq!(obs.wpr2_hi, 0);

        // Post-read PCI drift or unavailable post-guard discards the observation
        let mut after_bm = ok_guard();
        after_bm.config_command = PCI_COMMAND_MEM_SPACE | PCI_COMMAND_BUS_MASTER;
        assert_eq!(
            win.sample_runtime_guarded(DEFAULT_PAT, ok_guard(), fake_va, || Ok(after_bm)),
            Err(Bar0WindowError::BusMasterEnabled(PCI_COMMAND_MEM_SPACE | PCI_COMMAND_BUS_MASTER))
        );
        assert_eq!(
            win.sample_runtime_guarded(DEFAULT_PAT, ok_guard(), fake_va, || Err(Bar0WindowError::PciConfigUnavailable)),
            Err(Bar0WindowError::PciConfigUnavailable)
        );
        assert_eq!(
            win.sample_runtime_guarded(DEFAULT_PAT, ok_guard(), fake_va, || Err(Bar0WindowError::PcieCapabilityUnavailable)),
            Err(Bar0WindowError::PcieCapabilityUnavailable)
        );

        // Live PTE re-verification rejects mutated page tables before any runtime read
        let uc = PTE_PRESENT | PTE_NX | PTE_PCD | PTE_PWT;
        assert!(win.verify_ptes(|va| {
            let idx = SUP_VAS.iter().position(|&v| v == va).unwrap();
            Ok((plan.physical_pages[idx] & PTE_ADDR_MASK) | uc)
        }).is_ok());
        assert!(matches!(
            win.verify_ptes(|va| {
                let idx = SUP_VAS.iter().position(|&v| v == va).unwrap();
                let flags = if idx == 2 { uc | PTE_USER } else { uc };
                Ok((plan.physical_pages[idx] & PTE_ADDR_MASK) | flags)
            }),
            Err(Bar0WindowError::PteUserAccessible { index: 2, .. })
        ));
        assert!(matches!(
            win.verify_ptes(|va| {
                let idx = SUP_VAS.iter().position(|&v| v == va).unwrap();
                let flags = if idx == 0 { uc | PTE_WRITABLE } else { uc };
                Ok((plan.physical_pages[idx] & PTE_ADDR_MASK) | flags)
            }),
            Err(Bar0WindowError::PteWritable { index: 0, .. })
        ));
    }
}
