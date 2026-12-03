// SPDX-License-Identifier: GPL-3.0-only
//! Side-effect-free conversion of kernel observations into the v152 ticket facts.
use crate::gpu_crash_recovery_policy as p;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub nonce: u64,
    pub epoch: u64,
    pub recovery_pd: u32,
    pub recovery_pd_unoccupied: bool,
    pub crash_contained: bool,
    pub workers_reaped: bool,
    pub cold_generation: u64,
    pub cold_confirmed: bool,
    pub restored_functions: usize,
    pub gpu_id: u32,
    pub hda_id: u32,
    pub bus_master_off: bool,
    pub transactions_clear: bool,
    pub boot0: u32,
    pub wpr2_lo: u32,
    pub wpr2_hi: u32,
    pub riscv_cpuctl: u32,
    pub flush_low: u32,
    pub flush_high: u32,
    pub stable_bar0_and_pci: bool,
    pub dma_base: u64,
    pub dma_len: u64,
    pub dma_requesters: usize,
    pub dma_intact: bool,
    pub dma_loans: usize,
    pub dma_stuck: u64,
    pub dma_faults: u64,
    pub dma_page_zero: u64,
    pub dma_overflows: u64,
    pub dma_pending: bool,
}

pub(crate) fn facts(s: Snapshot) -> Result<p::CrashFacts, &'static str> {
    if s.nonce == 0
        || s.epoch == 0
        || !s.crash_contained
        || !s.workers_reaped
        || s.cold_generation == 0
        || !s.cold_confirmed
        || s.restored_functions != 2
        || !s.bus_master_off
        || !s.transactions_clear
        || !s.stable_bar0_and_pci
    {
        return Err("crash_or_cold_wake_unqualified");
    }
    if s.dma_requesters != 1
        || !s.dma_intact
        || s.dma_loans != 0
        || s.dma_stuck != 0
        || s.dma_faults != 0
        || s.dma_page_zero != 0
        || s.dma_overflows != 0
        || s.dma_pending
    {
        return Err("old_dma_not_quiet_and_quarantined");
    }
    Ok(p::CrashFacts {
        nonce: s.nonce,
        gpu_epoch: s.epoch,
        crashed_pd: p::GPU_PD,
        recovery_pd: s.recovery_pd,
        recovery_pd_unoccupied: s.recovery_pd_unoccupied,
        worker_reaped: s.workers_reaped,
        cold_cut_verified: s.cold_confirmed && s.cold_generation != 0,
        same_boot_wake: s.restored_functions == 2,
        gpu_id: s.gpu_id,
        hda_id: s.hda_id,
        boot0: s.boot0,
        wpr2_lo: s.wpr2_lo,
        wpr2_hi: s.wpr2_hi,
        riscv_cpuctl: s.riscv_cpuctl,
        flush_low: s.flush_low,
        flush_high: s.flush_high,
        stable_guarded_reads: s.stable_bar0_and_pci,
        old_dma: p::DmaRange {
            base: s.dma_base,
            len: s.dma_len,
        },
        old_dma_mapped: s.dma_requesters == 1 && s.dma_intact,
        old_dma_quarantined: s.crash_contained,
        old_dma_loans: 0,
        iommu_faults: 0,
        iommu_pending: s.dma_pending,
    })
}
