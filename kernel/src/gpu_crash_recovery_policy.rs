// SPDX-License-Identifier: GPL-3.0-only
//! Pure, fail-closed proof chain for a crashed x17 GA104 driver generation.
//!
//! This module performs no MMIO, PCI, firmware, or IOMMU operation. A future
//! kernel adapter must derive every input from kernel-owned receipts. In
//! particular, a restarted PD cannot issue its own crash ticket or attest its
//! own signed firmware execution. The old DMA mapping remains quarantined until
//! a separate reset and VT-d invalidation have both been proved.
//!
//! The v152 starting state was WPR2_LO=0, WPR2_HI=0xe00, GSP CPUCTL=0x10,
//! flush=0 after a verified D3cold cut and wake. OpenRM 535.113.01 runs
//! FWSEC-SB and signed SEC2 booter_unload (mailboxes 0xff/0xff for non-GC6),
//! then requires WPR2 HI=0. This model does not claim that sequence has yet
//! succeeded after a crash on the x17.

pub(crate) const GPU_PD: u32 = 53;
pub(crate) const MAX_PD: u32 = 1024;
pub(crate) const GPU_ID: u32 = 0x24dd_10de;
pub(crate) const HDA_ID: u32 = 0x228b_10de;
pub(crate) const BOOT0: u32 = 0xb740_00a1;
pub(crate) const OLD_DMA_BASE: u64 = 0x5000_0000;
pub(crate) const OLD_DMA_LEN: u64 = 64 * 1024 * 1024;
pub(crate) const WPR2_AFTER_COLD_WAKE: (u32, u32) = (0, 0xe00);
pub(crate) const BOOTER_UNLOAD_R535_SHA256: [u8; 32] = [
    0x09, 0x24, 0x0c, 0x83, 0x59, 0x58, 0x56, 0xa0, 0xfe, 0x70, 0xd2, 0xab, 0x3e, 0xc7, 0x32, 0x54,
    0x55, 0xcd, 0x8a, 0xdf, 0xc4, 0x8e, 0xc7, 0xb4, 0x7f, 0x6f, 0xce, 0xd1, 0xe5, 0x43, 0x1b, 0xeb,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DmaRange {
    pub base: u64,
    pub len: u64,
}

impl DmaRange {
    fn end(self) -> Option<u64> {
        self.base.checked_add(self.len)
    }
    fn valid(self) -> bool {
        self.len != 0 && self.base & 0xfff == 0 && self.len & 0xfff == 0 && self.end().is_some()
    }
    fn disjoint(self, other: Self) -> bool {
        self.end().is_some_and(|end| end <= other.base)
            || other.end().is_some_and(|end| end <= self.base)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CrashFacts {
    /// Kernel monotonic crash number, never supplied by a replacement PD.
    pub nonce: u64,
    pub gpu_epoch: u64,
    pub crashed_pd: u32,
    /// Kernel-selected fresh PD slot, checked unoccupied before ticket issue.
    pub recovery_pd: u32,
    pub recovery_pd_unoccupied: bool,
    pub worker_reaped: bool,
    pub cold_cut_verified: bool,
    pub same_boot_wake: bool,
    pub gpu_id: u32,
    pub hda_id: u32,
    pub boot0: u32,
    pub wpr2_lo: u32,
    pub wpr2_hi: u32,
    pub riscv_cpuctl: u32,
    pub flush_low: u32,
    pub flush_high: u32,
    pub stable_guarded_reads: bool,
    pub old_dma: DmaRange,
    pub old_dma_mapped: bool,
    pub old_dma_quarantined: bool,
    pub old_dma_loans: u32,
    pub iommu_faults: u32,
    pub iommu_pending: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CrashTicket {
    nonce: u64,
    epoch: u64,
    recovery_pd: u32,
    old_dma: DmaRange,
}

/// Kept in kernel memory across recovery-PD replacement. A failed attempt
/// deliberately remains active, so neither a retry nor a second epoch can be
/// admitted from the same crash receipt.
#[derive(Debug, Default)]
pub(crate) struct RecoveryLedger {
    highest_issued_nonce: u64,
    active_nonce: Option<u64>,
}

impl RecoveryLedger {
    pub(crate) const fn new() -> Self {
        Self {
            highest_issued_nonce: 0,
            active_nonce: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StagingFacts {
    pub owner_pd: u32,
    pub range: DmaRange,
    pub iommu_mapped_rw: bool,
    pub exclusive: bool,
    pub old_dma_still_mapped_and_quarantined: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PreparedRecovery {
    ticket: CrashTicket,
    staging: DmaRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SignedUnloadObservation {
    pub nonce: u64,
    pub epoch: u64,
    pub staging: DmaRange,
    pub booter_sha256: [u8; 32],
    pub fwsec_signature_checked: bool,
    pub booter_signature_checked: bool,
    pub fwsec_sb_completed: bool,
    pub sec2_unload_completed: bool,
    pub mailbox0: u32,
    pub mailbox1: u32,
    pub bounded: bool,
    pub boot0: u32,
    pub wpr2_hi_first: u32,
    pub wpr2_hi_second: u32,
    pub riscv_cpuctl: u32,
    pub pci_guards_stable: bool,
    pub old_dma_still_mapped_and_quarantined: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SignedUnloadProof {
    nonce: u64,
    epoch: u64,
    old_dma: DmaRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PostFlrFacts {
    pub nonce: u64,
    pub epoch: u64,
    pub flr_attempted_once: bool,
    pub settled_100ms: bool,
    pub gpu_id: u32,
    pub hda_id: u32,
    pub bars_restored: bool,
    pub bus_master_off: bool,
    pub transactions_clear: bool,
    pub boot0: u32,
    pub wpr2_hi_first: u32,
    pub wpr2_hi_second: u32,
    pub riscv_cpuctl: u32,
    pub flush_low: u32,
    pub flush_high: u32,
    pub stable_guarded_reads: bool,
    pub old_dma_still_mapped_and_quarantined: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ResetProof {
    nonce: u64,
    epoch: u64,
    old_dma: DmaRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VtdRetirementFacts {
    pub nonce: u64,
    pub epoch: u64,
    pub old_dma: DmaRange,
    pub requester_detached: bool,
    pub context_invalidated: bool,
    pub iotlb_invalidated: bool,
    pub faults: u32,
    pub pending_fault: bool,
    pub old_dma_still_quarantined: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NewEpochGrant {
    pub nonce: u64,
    pub epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reject {
    Crash,
    Dma,
    Staging,
    Unload,
    Reset,
    Vtd,
    Reused,
}

/// v152-specific admission. Other crash states need their own reviewed model.
pub(crate) fn issue_ticket(
    ledger: &mut RecoveryLedger,
    f: CrashFacts,
) -> Result<CrashTicket, Reject> {
    if ledger.active_nonce.is_some() || f.nonce <= ledger.highest_issued_nonce {
        return Err(Reject::Reused);
    }
    if f.nonce == 0
        || f.gpu_epoch == 0
        || f.crashed_pd != GPU_PD
        || !f.worker_reaped
        || f.recovery_pd == 0
        || f.recovery_pd == GPU_PD
        || f.recovery_pd >= MAX_PD
        || !f.recovery_pd_unoccupied
        || !f.cold_cut_verified
        || !f.same_boot_wake
        || f.gpu_id != GPU_ID
        || f.hda_id != HDA_ID
        || f.boot0 != BOOT0
        || (f.wpr2_lo, f.wpr2_hi) != WPR2_AFTER_COLD_WAKE
        || f.riscv_cpuctl & (1 << 7) != 0
        || f.flush_low != 0
        || f.flush_high != 0
        || !f.stable_guarded_reads
    {
        return Err(Reject::Crash);
    }
    if f.old_dma
        != (DmaRange {
            base: OLD_DMA_BASE,
            len: OLD_DMA_LEN,
        })
        || !f.old_dma_mapped
        || !f.old_dma_quarantined
        || f.old_dma_loans != 0
        || f.iommu_faults != 0
        || f.iommu_pending
    {
        return Err(Reject::Dma);
    }
    ledger.highest_issued_nonce = f.nonce;
    ledger.active_nonce = Some(f.nonce);
    Ok(CrashTicket {
        nonce: f.nonce,
        epoch: f.gpu_epoch,
        recovery_pd: f.recovery_pd,
        old_dma: f.old_dma,
    })
}

pub(crate) fn prepare(ticket: CrashTicket, f: StagingFacts) -> Result<PreparedRecovery, Reject> {
    if f.owner_pd != ticket.recovery_pd
        || !f.range.valid()
        || f.range.len < 0x10000
        || !f.range.disjoint(ticket.old_dma)
        || !f.iommu_mapped_rw
        || !f.exclusive
        || !f.old_dma_still_mapped_and_quarantined
    {
        return Err(Reject::Staging);
    }
    Ok(PreparedRecovery {
        ticket,
        staging: f.range,
    })
}

pub(crate) fn accept_unload(
    p: PreparedRecovery,
    f: SignedUnloadObservation,
) -> Result<SignedUnloadProof, Reject> {
    if f.nonce != p.ticket.nonce
        || f.epoch != p.ticket.epoch
        || f.staging != p.staging
        || f.booter_sha256 != BOOTER_UNLOAD_R535_SHA256
        || !f.fwsec_signature_checked
        || !f.booter_signature_checked
        || !f.fwsec_sb_completed
        || !f.sec2_unload_completed
        || (f.mailbox0, f.mailbox1) != (0xff, 0xff)
        || !f.bounded
        || f.boot0 != BOOT0
        || f.wpr2_hi_first != 0
        || f.wpr2_hi_second != 0
        || f.riscv_cpuctl & (1 << 7) != 0
        || !f.pci_guards_stable
        || !f.old_dma_still_mapped_and_quarantined
    {
        return Err(Reject::Unload);
    }
    Ok(SignedUnloadProof {
        nonce: p.ticket.nonce,
        epoch: p.ticket.epoch,
        old_dma: p.ticket.old_dma,
    })
}

/// Distinct from the orderly FLR validator, whose nonzero old flush pointer
/// requirement is intentionally unchanged. This only validates an observed
/// FLR after the signed unload proof; it does not issue an FLR.
pub(crate) fn accept_post_flr(p: SignedUnloadProof, f: PostFlrFacts) -> Result<ResetProof, Reject> {
    if f.nonce != p.nonce
        || f.epoch != p.epoch
        || !f.flr_attempted_once
        || !f.settled_100ms
        || f.gpu_id != GPU_ID
        || f.hda_id != HDA_ID
        || !f.bars_restored
        || !f.bus_master_off
        || !f.transactions_clear
        || f.boot0 != BOOT0
        || f.wpr2_hi_first != 0
        || f.wpr2_hi_second != 0
        || f.riscv_cpuctl & (1 << 7) != 0
        || f.flush_low != 0
        || f.flush_high != 0
        || !f.stable_guarded_reads
        || !f.old_dma_still_mapped_and_quarantined
    {
        return Err(Reject::Reset);
    }
    Ok(ResetProof {
        nonce: p.nonce,
        epoch: p.epoch,
        old_dma: p.old_dma,
    })
}

pub(crate) fn admit_new_epoch(
    ledger: &mut RecoveryLedger,
    p: ResetProof,
    f: VtdRetirementFacts,
) -> Result<NewEpochGrant, Reject> {
    if ledger.active_nonce != Some(p.nonce) {
        return Err(Reject::Reused);
    }
    if f.nonce != p.nonce
        || f.epoch != p.epoch
        || f.old_dma != p.old_dma
        || !f.requester_detached
        || !f.context_invalidated
        || !f.iotlb_invalidated
        || f.faults != 0
        || f.pending_fault
        || !f.old_dma_still_quarantined
    {
        return Err(Reject::Vtd);
    }
    let epoch = p.epoch.checked_add(1).ok_or(Reject::Vtd)?;
    ledger.active_nonce = None;
    Ok(NewEpochGrant {
        nonce: p.nonce,
        epoch,
    })
}
