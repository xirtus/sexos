// SPDX-License-Identifier: GPL-3.0-only
//! Pure read-only GA104 BAR0 postflight parser/validator.
//!
//! Validates a repeated read-only snapshot of `PMC_BOOT_0`, `PFB_WPR2_ADDR_HI`,
//! `GSP RISCV_CPUCTL`, and `NV_PFB_FBHUB_PCIE_FLUSH_SYSMEM_ADDR_{LO,HI}` against
//! a caller-supplied pre-reset device identity and expected BARs.
//!
//! **Scope boundary:** This module performs no MMIO mapping or acquisition,
//! does not invoke FLR, does not clear `GPU_QUARANTINED`, does not detach the
//! BOOT static DMA pool, does not check sibling PCI functions (`01:00.1`), and
//! does not prove VT-d context/IOTLB invalidation. Passing this validator proves
//! only that the supplied snapshot matches the post-reset BAR0 invariants.

/// GA104 BAR0 register offsets (NVIDIA OpenRM 535.113.01 & `crates/sex-gpu-nv/src/regs.rs`).
pub(crate) const PMC_BOOT_0: u32 = 0x0000_0000;
pub(crate) const FLUSH_SYSMEM_LO: u32 = 0x0010_0c10;
pub(crate) const FLUSH_SYSMEM_HI: u32 = 0x0010_0c40;
/// `GSP_BASE (0x0011_0000) + ADDR2 (0x1000) + RISCV_CPUCTL (0x388)`.
pub(crate) const GSP_RISCV_CPUCTL: u32 = 0x0011_1388;
pub(crate) const GSP_RISCV_CPUCTL_ACTIVE: u32 = 1 << 7;
pub(crate) const PFB_WPR2_ADDR_HI: u32 = 0x001f_a828;

/// PCI Command register bits (PCIe Base Spec).
pub(crate) const PCI_COMMAND_MEM_SPACE: u16 = 0x0002;
pub(crate) const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;

/// Pre-reset device identity, BARs, and retiring flush-page word supplied by the kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExpectedDevice {
    pub(crate) pci_id: u32,
    pub(crate) boot0: u32,
    pub(crate) bars: [u64; 3],
    pub(crate) previous_flush_low: u32,
}

/// PCI configuration snapshot sampled by the kernel before reading BAR0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ObservedPci {
    pub(crate) pci_id: u32,
    pub(crate) config_command: u16,
    pub(crate) transactions_pending: bool,
    pub(crate) bars: [u64; 3],
}

/// Validated read-only BAR0 postflight snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bar0PostflightSnapshot {
    pub(crate) boot0: u32,
    pub(crate) wpr2_hi: u32,
    pub(crate) gsp_riscv_cpuctl: u32,
    pub(crate) flush_low: u32,
    pub(crate) flush_high: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PostflightError {
    InvalidExpected(&'static str),
    PciIdentityMismatch { expected: u32, observed: u32 },
    MemoryDecodeDisabled(u16),
    BusMasterEnabled(u16),
    TransactionsPending,
    BarMismatch { expected: [u64; 3], observed: [u64; 3] },
    BusUnavailable { offset: u32 },
    Boot0Mismatch { expected: u32, observed: u32 },
    UnstableRead { offset: u32, first: u32, second: u32 },
    Wpr2NotCleared(u32),
    GspRiscvActive(u32),
    StalePreviousFlushLow(u32),
    FlushNotCleared { low: u32, high: u32 },
}

impl PostflightError {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::InvalidExpected(_) => "invalid_expected_device",
            Self::PciIdentityMismatch { .. } => "pci_identity_mismatch",
            Self::MemoryDecodeDisabled(_) => "pci_mem_decode_disabled",
            Self::BusMasterEnabled(_) => "pci_bus_master_enabled",
            Self::TransactionsPending => "pci_transactions_pending",
            Self::BarMismatch { .. } => "pci_bar_mismatch",
            Self::BusUnavailable { .. } => "bar0_bus_unavailable",
            Self::Boot0Mismatch { .. } => "bar0_boot0_mismatch",
            Self::UnstableRead { .. } => "bar0_unstable_read",
            Self::Wpr2NotCleared(_) => "bar0_wpr2_not_cleared",
            Self::GspRiscvActive(_) => "bar0_gsp_riscv_active",
            Self::StalePreviousFlushLow(_) => "bar0_stale_previous_flush_low",
            Self::FlushNotCleared { .. } => "bar0_flush_not_cleared",
        }
    }
}

fn validate_expected(e: ExpectedDevice) -> Result<(), PostflightError> {
    if e.pci_id == 0 || e.pci_id == u32::MAX {
        return Err(PostflightError::InvalidExpected("pci_id"));
    }
    if e.boot0 == 0 || e.boot0 == u32::MAX {
        return Err(PostflightError::InvalidExpected("boot0"));
    }
    if e.previous_flush_low == 0 || e.previous_flush_low == u32::MAX {
        return Err(PostflightError::InvalidExpected("previous_flush_low"));
    }
    if e.bars[0] == 0 || e.bars[0] > u64::from(u32::MAX) || e.bars[0] & 0xfff != 0 {
        return Err(PostflightError::InvalidExpected("bar0"));
    }
    for &bar in &e.bars[1..] {
        if bar == 0 || bar == u64::MAX || bar & 0xfff != 0 {
            return Err(PostflightError::InvalidExpected("bar"));
        }
    }
    Ok(())
}

fn read_checked(
    offset: u32,
    read_bar0: &mut impl FnMut(u32) -> u32,
) -> Result<u32, PostflightError> {
    let v = read_bar0(offset);
    if v == u32::MAX {
        return Err(PostflightError::BusUnavailable { offset });
    }
    Ok(v)
}

fn sample_once(
    read_bar0: &mut impl FnMut(u32) -> u32,
) -> Result<Bar0PostflightSnapshot, PostflightError> {
    let boot0 = read_checked(PMC_BOOT_0, read_bar0)?;
    let wpr2_hi = read_checked(PFB_WPR2_ADDR_HI, read_bar0)?;
    let gsp_riscv_cpuctl = read_checked(GSP_RISCV_CPUCTL, read_bar0)?;
    let flush_low = read_checked(FLUSH_SYSMEM_LO, read_bar0)?;
    let flush_high = read_checked(FLUSH_SYSMEM_HI, read_bar0)?;
    Ok(Bar0PostflightSnapshot { boot0, wpr2_hi, gsp_riscv_cpuctl, flush_low, flush_high })
}

/// Validate PCI preconditions and two consecutive read-only BAR0 snapshots.
pub(crate) fn validate_bar0_postflight(
    expected: ExpectedDevice,
    pci: ObservedPci,
    mut read_bar0: impl FnMut(u32) -> u32,
) -> Result<Bar0PostflightSnapshot, PostflightError> {
    validate_expected(expected)?;
    if pci.pci_id != expected.pci_id {
        return Err(PostflightError::PciIdentityMismatch {
            expected: expected.pci_id,
            observed: pci.pci_id,
        });
    }
    if pci.config_command & PCI_COMMAND_MEM_SPACE == 0 {
        return Err(PostflightError::MemoryDecodeDisabled(pci.config_command));
    }
    if pci.config_command & PCI_COMMAND_BUS_MASTER != 0 {
        return Err(PostflightError::BusMasterEnabled(pci.config_command));
    }
    if pci.transactions_pending {
        return Err(PostflightError::TransactionsPending);
    }
    if pci.bars != expected.bars {
        return Err(PostflightError::BarMismatch {
            expected: expected.bars,
            observed: pci.bars,
        });
    }

    let first = sample_once(&mut read_bar0)?;
    let second = sample_once(&mut read_bar0)?;
    for (offset, a, b) in [
        (PMC_BOOT_0, first.boot0, second.boot0),
        (PFB_WPR2_ADDR_HI, first.wpr2_hi, second.wpr2_hi),
        (GSP_RISCV_CPUCTL, first.gsp_riscv_cpuctl, second.gsp_riscv_cpuctl),
        (FLUSH_SYSMEM_LO, first.flush_low, second.flush_low),
        (FLUSH_SYSMEM_HI, first.flush_high, second.flush_high),
    ] {
        if a != b {
            return Err(PostflightError::UnstableRead { offset, first: a, second: b });
        }
    }

    if first.boot0 != expected.boot0 {
        return Err(PostflightError::Boot0Mismatch {
            expected: expected.boot0,
            observed: first.boot0,
        });
    }
    if first.wpr2_hi != 0 {
        return Err(PostflightError::Wpr2NotCleared(first.wpr2_hi));
    }
    if first.gsp_riscv_cpuctl & GSP_RISCV_CPUCTL_ACTIVE != 0 {
        return Err(PostflightError::GspRiscvActive(first.gsp_riscv_cpuctl));
    }
    if first.flush_low == expected.previous_flush_low {
        return Err(PostflightError::StalePreviousFlushLow(first.flush_low));
    }
    if first.flush_low != 0 || first.flush_high != 0 {
        return Err(PostflightError::FlushNotCleared {
            low: first.flush_low,
            high: first.flush_high,
        });
    }

    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GA104_PCI_ID: u32 = 0x24dd_10de;
    const GA104_BOOT0: u32 = 0x1740_00a1;
    const X17_BARS: [u64; 3] = [0x9200_0000, 0x60_0000_0000, 0x62_0000_0000];
    const PREV_FLUSH: u32 = 0x0050_0100;

    fn expected() -> ExpectedDevice {
        ExpectedDevice {
            pci_id: GA104_PCI_ID,
            boot0: GA104_BOOT0,
            bars: X17_BARS,
            previous_flush_low: PREV_FLUSH,
        }
    }

    fn ok_pci() -> ObservedPci {
        ObservedPci {
            pci_id: GA104_PCI_ID,
            config_command: PCI_COMMAND_MEM_SPACE,
            transactions_pending: false,
            bars: X17_BARS,
        }
    }

    fn clean_bar0(offset: u32) -> u32 {
        match offset {
            PMC_BOOT_0 => GA104_BOOT0,
            PFB_WPR2_ADDR_HI => 0,
            GSP_RISCV_CPUCTL => 0,
            FLUSH_SYSMEM_LO => 0,
            FLUSH_SYSMEM_HI => 0,
            other => panic!("unexpected BAR0 offset {other:#x}"),
        }
    }

    #[test]
    fn accepts_clean_stable_postflight_snapshot() {
        let snap = validate_bar0_postflight(expected(), ok_pci(), clean_bar0).unwrap();
        assert_eq!(
            snap,
            Bar0PostflightSnapshot {
                boot0: GA104_BOOT0,
                wpr2_hi: 0,
                gsp_riscv_cpuctl: 0,
                flush_low: 0,
                flush_high: 0,
            }
        );
    }

    #[test]
    fn rejects_silent_zero_boot0_and_all_ones_on_every_register() {
        // Silent-zero PCIe readback: WPR2_HI == 0, but PMC_BOOT_0 == 0.
        assert_eq!(
            validate_bar0_postflight(expected(), ok_pci(), |off| {
                if off == PMC_BOOT_0 { 0 } else { clean_bar0(off) }
            }),
            Err(PostflightError::Boot0Mismatch { expected: GA104_BOOT0, observed: 0 })
        );

        // All-ones (u32::MAX) on any of the 5 registers fails immediately.
        for bad_off in [PMC_BOOT_0, PFB_WPR2_ADDR_HI, GSP_RISCV_CPUCTL, FLUSH_SYSMEM_LO, FLUSH_SYSMEM_HI] {
            assert_eq!(
                validate_bar0_postflight(expected(), ok_pci(), |off| {
                    if off == bad_off { u32::MAX } else { clean_bar0(off) }
                }),
                Err(PostflightError::BusUnavailable { offset: bad_off })
            );
        }
    }

    #[test]
    fn rejects_inconsistent_repeated_reads() {
        for flaky_off in [PMC_BOOT_0, PFB_WPR2_ADDR_HI, GSP_RISCV_CPUCTL, FLUSH_SYSMEM_LO, FLUSH_SYSMEM_HI] {
            let mut seen = 0u32;
            let err = validate_bar0_postflight(expected(), ok_pci(), |off| {
                let base = clean_bar0(off);
                if off == flaky_off {
                    seen += 1;
                    if seen == 2 { return base ^ 1; }
                }
                base
            });
            assert_eq!(
                err,
                Err(PostflightError::UnstableRead {
                    offset: flaky_off,
                    first: clean_bar0(flaky_off),
                    second: clean_bar0(flaky_off) ^ 1,
                })
            );
        }
    }

    #[test]
    fn rejects_nonzero_wpr2_active_riscv_and_stale_or_nonzero_flush_registers() {
        assert_eq!(
            validate_bar0_postflight(expected(), ok_pci(), |off| {
                if off == PFB_WPR2_ADDR_HI { 0x0007_fff0 } else { clean_bar0(off) }
            }),
            Err(PostflightError::Wpr2NotCleared(0x0007_fff0))
        );

        assert_eq!(
            validate_bar0_postflight(expected(), ok_pci(), |off| {
                if off == GSP_RISCV_CPUCTL { GSP_RISCV_CPUCTL_ACTIVE } else { clean_bar0(off) }
            }),
            Err(PostflightError::GspRiscvActive(GSP_RISCV_CPUCTL_ACTIVE))
        );

        assert_eq!(
            validate_bar0_postflight(expected(), ok_pci(), |off| {
                if off == FLUSH_SYSMEM_LO { PREV_FLUSH } else { clean_bar0(off) }
            }),
            Err(PostflightError::StalePreviousFlushLow(PREV_FLUSH))
        );

        assert_eq!(
            validate_bar0_postflight(expected(), ok_pci(), |off| {
                if off == FLUSH_SYSMEM_LO { 0x0050_0200 } else { clean_bar0(off) }
            }),
            Err(PostflightError::FlushNotCleared { low: 0x0050_0200, high: 0 })
        );

        assert_eq!(
            validate_bar0_postflight(expected(), ok_pci(), |off| {
                if off == FLUSH_SYSMEM_HI { 1 } else { clean_bar0(off) }
            })
            .unwrap_err()
            .reason(),
            "bar0_flush_not_cleared"
        );
    }

    #[test]
    fn rejects_bad_pci_preconditions_or_invalid_expected_without_reading_bar0() {
        let mut touched = false;
        let mut fail_if_read = |_off: u32| { touched = true; 0 };

        let mut bad_pci = ok_pci();
        bad_pci.config_command = PCI_COMMAND_MEM_SPACE | PCI_COMMAND_BUS_MASTER;
        assert_eq!(
            validate_bar0_postflight(expected(), bad_pci, &mut fail_if_read),
            Err(PostflightError::BusMasterEnabled(PCI_COMMAND_MEM_SPACE | PCI_COMMAND_BUS_MASTER))
        );

        let mut no_mem = ok_pci();
        no_mem.config_command = 0;
        assert_eq!(
            validate_bar0_postflight(expected(), no_mem, &mut fail_if_read),
            Err(PostflightError::MemoryDecodeDisabled(0))
        );

        let mut pending = ok_pci();
        pending.transactions_pending = true;
        assert_eq!(
            validate_bar0_postflight(expected(), pending, &mut fail_if_read),
            Err(PostflightError::TransactionsPending)
        );

        let mut bad_bars = ok_pci();
        bad_bars.bars[0] = 0x9300_0000;
        assert_eq!(
            validate_bar0_postflight(expected(), bad_bars, &mut fail_if_read),
            Err(PostflightError::BarMismatch { expected: X17_BARS, observed: bad_bars.bars })
        );

        let mut bad_exp = expected();
        bad_exp.previous_flush_low = 0;
        assert_eq!(
            validate_bar0_postflight(bad_exp, ok_pci(), &mut fail_if_read),
            Err(PostflightError::InvalidExpected("previous_flush_low"))
        );

        assert!(!touched, "BAR0 must never be read when PCI or expected preconditions fail");
    }
}
