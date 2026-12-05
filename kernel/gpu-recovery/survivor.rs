// SPDX-License-Identifier: GPL-3.0-only
//! After a verified cold wake of a quarantined discrete GPU: read back what survived
//! (x17 receipt v233). Diagnostic: built only with `diagnostic-gpu-recovery`, a child of
//! `hal::dgpu`. Moved here unchanged.
use super::*;

/// Snapshot the quarantined function group around the guarded BAR0 reads.
fn survivor_custody() -> Result<(
    crate::gpu_sibling_receipt::SiblingPciReceipt,
    crate::gpu_survivor_readback::Dma,
), &'static str> {
    if !crate::service_restart::gpu_crash_power_cut_ready() {
        return Err("quarantine_not_held");
    }
    let pd = crate::ipc::DOMAIN_REGISTRY.get(sex_pdx::nvidia_gpu::GPU_PD)
        .ok_or("missing_gpu_domain")?;
    let (bus, dev, func, sibling) = crate::pci_command::observe_gpu_sibling(pd)?;
    if (bus, dev, func) != (1, 0, 1) || !sibling.quiet_in_d0() {
        return Err("sibling_not_quiet_after_wake");
    }
    let dma = crate::iommu::observe_gpu_dma_custody(sex_iommu::Bdf::new(1, 0, 0))?;
    Ok((sibling, crate::gpu_survivor_readback::Dma {
        did: dma.did, requester_count: dma.requester_count,
        pool_base: dma.pool_base, pool_bytes: dma.pool_bytes,
        pool_intact: dma.pool_intact, loans: dma.loans, stuck_pages: dma.stuck_pages,
        faults: dma.faults, page_zero_reads: dma.page_zero_reads,
        overflows: dma.overflows, pending_fault: dma.pending_fault,
    }))
}

/// The explicit cold-wake diagnostic is past quarantine and verified physical power loss.
pub(super) fn report(o: &Off) {
        // The explicit cold-wake diagnostic is past quarantine and
        // verified physical power loss. Observe reset state without
        // granting an epoch or changing the old DMA custody.
        use crate::gpu_survivor_readback as survivor;
        match survivor::measure(survivor_custody, || {
            crate::gpu_bar0_boot_adapter::observe_runtime_bar0_after_containment(
                o.gpu.bus, o.gpu.dev, o.gpu.func,
            )
        }) {
            Ok((s, dma)) => {
                serial_println!(
                    "[gpu.recovery.bar0] boot0={:#010x} wpr2_lo={:#010x} wpr2_hi={:#010x} riscv_cpuctl={:#010x} flush_low={:#010x} flush_high={:#010x} reset_verified=0 quarantine_changed=0",
                    s.boot0, s.wpr2_lo, s.wpr2_hi, s.gsp_riscv_cpuctl, s.flush_low, s.flush_high,
                );
                let reason = survivor::classify(survivor::Bar0 {
                    boot0: s.boot0, wpr2_hi: s.wpr2_hi, riscv_cpuctl: s.gsp_riscv_cpuctl,
                    flush_low: s.flush_low, flush_high: s.flush_high,
                });
                serial_println!(
                    "[gpu.recovery.survivor] result={} cold_generation={} did={} pool={:#x}+{:#x} intact={} faults={} pending={} sibling_quiet=1 reset_verified=0 dma_reusable=0",
                    reason, o.cold_generation, dma.did, dma.pool_base, dma.pool_bytes,
                    dma.pool_intact as u8, dma.faults, dma.pending_fault as u8,
                );
            }
            Err(reason) => {
                serial_println!(
                    "[gpu.recovery.survivor] unavailable={} cold_generation={} reset_verified=0 dma_reusable=0",
                    reason, o.cold_generation,
                );
            }
        }
}
