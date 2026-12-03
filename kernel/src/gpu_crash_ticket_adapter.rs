// SPDX-License-Identifier: GPL-3.0-only
//! Read-only kernel adapter for the first crash-recovery proof gate.
//!
//! Called only after the existing qualified D3cold/wake diagnostic has
//! restored the x17 PCI functions. It reads PCI, BAR0 and VT-d custody; it
//! never allocates staging DMA, runs firmware, performs FLR, or releases the
//! old quarantined pool. The ticket stays in kernel memory for a later,
//! separately reviewed recovery stage.

use crate::gpu_crash_recovery_policy as policy;
use crate::gpu_crash_ticket_snapshot as snapshot;
use spin::Mutex;

const RECOVERY_PD_SLOT: u32 = 900;
static LEDGER: Mutex<policy::RecoveryLedger> = Mutex::new(policy::RecoveryLedger::new());
static TICKET: Mutex<Option<policy::CrashTicket>> = Mutex::new(None);

pub(crate) fn observe_after_wake(
    cold_generation: u64,
    cold_confirmed: bool,
    restored_functions: usize,
    bar0: crate::gpu_bar0_window::RuntimeBar0Observation,
) -> Result<(u64, u64), &'static str> {
    use sex_iommu::Bdf;

    if TICKET.lock().is_some() {
        return Err("crash_ticket_already_issued");
    }
    let (nonce, epoch) = crate::service_restart::gpu_crash_containment_receipt()
        .ok_or("missing_kernel_crash_receipt")?;
    let gpu =
        crate::gpu_bar0_boot_adapter::read_fn0_runtime_guard(1, 0, 0).map_err(|e| e.reason())?;
    if gpu.bdf != 0x0100 || gpu.pci_id != policy::GPU_ID {
        return Err("gpu_pci_identity_changed");
    }
    let pd = crate::ipc::DOMAIN_REGISTRY
        .get(policy::GPU_PD)
        .ok_or("missing_crashed_gpu_domain")?;
    let (bus, dev, func, sibling) = crate::pci_command::observe_gpu_sibling(pd)?;
    if (bus, dev, func) != (1, 0, 1) {
        return Err("sibling_bdf_changed");
    }
    let dma = crate::iommu::observe_gpu_dma_custody(Bdf::new(1, 0, 0))?;
    let snap = snapshot::Snapshot {
        nonce,
        epoch,
        recovery_pd: RECOVERY_PD_SLOT,
        recovery_pd_unoccupied: crate::ipc::DOMAIN_REGISTRY.get(RECOVERY_PD_SLOT).is_none(),
        crash_contained: crate::service_restart::gpu_crash_power_cut_ready(),
        workers_reaped: crate::program_workers::all_dead(policy::GPU_PD),
        cold_generation,
        cold_confirmed,
        restored_functions,
        gpu_id: gpu.pci_id,
        hda_id: sibling.pci_id,
        bus_master_off: gpu.config_command & 4 == 0 && !sibling.bus_master,
        transactions_clear: !gpu.transactions_pending
            && sibling.transactions_pending == Some(false),
        boot0: bar0.boot0,
        wpr2_lo: bar0.wpr2_lo,
        wpr2_hi: bar0.wpr2_hi,
        riscv_cpuctl: bar0.gsp_riscv_cpuctl,
        flush_low: bar0.flush_low,
        flush_high: bar0.flush_high,
        stable_bar0_and_pci: true, // sealed two-pass BAR0 observer + guarded PCI reads
        dma_base: dma.pool_base,
        dma_len: dma.pool_bytes,
        dma_requesters: dma.requester_count,
        dma_intact: dma.pool_intact,
        dma_loans: dma.loans,
        dma_stuck: dma.stuck_pages,
        dma_faults: dma.faults,
        dma_page_zero: dma.page_zero_reads,
        dma_overflows: dma.overflows,
        dma_pending: dma.pending_fault,
    };
    let facts = snapshot::facts(snap)?;
    let mut ticket_slot = TICKET.lock();
    if ticket_slot.is_some() {
        return Err("crash_ticket_already_issued");
    }
    let ticket = policy::issue_ticket(&mut LEDGER.lock(), facts)
        .map_err(|_| "crash_ticket_policy_denied")?;
    *ticket_slot = Some(ticket);
    Ok((nonce, epoch))
}
