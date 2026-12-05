// SPDX-License-Identifier: GPL-3.0-only
//! The discrete GPU's reset, fresh-epoch and ELF-swap chain (x17 receipts v143, v146).
//! Diagnostic: built only with `diagnostic-gpu-recovery`, a child of `pci_command`.
//! Moved here unchanged from `kernel/src/pci_command.rs`.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct NvidiaFlrAttempt {
    epoch: u64,
    started: u64,
    old_flush_low: u32,
    boot0: u32,
    bars: [u64; 3],
    bars_raw: [u32; 5],
    sibling_bar0: u32,
    pci_observed: bool,
    restored: bool,
    vtd_detached: bool,
    vtd_reattach_attempted: bool,
    vtd_reattached: bool,
    fresh_epoch_granted: bool,
}

// An incomplete attempt keeps the old DMA generation quarantined. The opt-in
// ELF swap diagnostic can start a later attempt only after the preceding reset
// was admitted and a fresh unload passes the full live preflight again.
pub(super) static NVIDIA_FLR_ATTEMPT: spin::Mutex<Option<NvidiaFlrAttempt>> = spin::Mutex::new(None);

/// The chain's operations of `identity`; None when `a` is none of them.
pub(super) fn query(pd: &ProtectionDomain, slot: u64, a: u64, b: u64, c: u64, d: u64) -> Option<[u64; 5]> {
    if a == sex_pdx::nvidia_gpu::QUERY_PCIE_STATUS && b | c | d == 0 {
        return Some(nvidia_pcie_status(pd, slot));
    }
    if a == sex_pdx::nvidia_gpu::QUERY_BAR0_POST_UNLOAD && b | c | d == 0 {
        return Some(nvidia_post_unload_bar0(pd, slot));
    }
    if a == sex_pdx::nvidia_gpu::QUERY_FLR_BEGIN && b | c | d == 0 {
        return Some(nvidia_flr_begin(pd, slot));
    }
    if a == sex_pdx::nvidia_gpu::QUERY_FLR_PCI_AFTER && b | c | d == 0 {
        return Some(nvidia_flr_pci_after(pd, slot));
    }
    if a == sex_pdx::nvidia_gpu::QUERY_FLR_RESTORE_BARS && b | c | d == 0 {
        return Some(nvidia_flr_restore_bars(pd, slot));
    }
    if a == sex_pdx::nvidia_gpu::QUERY_FLR_VTD_REATTACH && b | c | d == 0 {
        return Some(nvidia_flr_vtd_reattach(pd, slot));
    }
    if a == sex_pdx::nvidia_gpu::QUERY_FRESH_EPOCH && b | c | d == 0 {
        return Some(nvidia_fresh_epoch(pd, slot));
    }
    #[cfg(feature = "diagnostic-gpu-bar3-page")]
    if matches!(a, sex_pdx::nvidia_gpu::QUERY_BAR3_PAGE_MAP
        | sex_pdx::nvidia_gpu::QUERY_BAR3_PAGE_RELEASE | sex_pdx::nvidia_gpu::QUERY_BAR3_RESOURCE_BYTES)
    {
        return Some(nvidia_bar3_page(pd, slot, a, b, c, d));
    }
    None
}
pub(super) fn firmware_epoch_now() -> Option<u64> { firmware_epoch(*NVIDIA_FLR_ATTEMPT.lock()) }

#[cfg(feature = "diagnostic-gpu-bar3-page")]
fn nvidia_bar3_page(pd: &ProtectionDomain, slot: u64, op: u64, epoch: u64, offset: u64, reserved: u64) -> [u64; 5] {
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT, QUERY_BAR3_PAGE_RELEASE, QUERY_BAR3_RESOURCE_BYTES};

    let denied = [w::DENIED, 0, 0, 0, 0];
    if pd.id != GPU_PD || slot != SLOT || reserved != 0 || epoch == 0 {
        return denied;
    }
    let Some((_, _, device)) = held_device(pd, slot, 0, 0) else { return denied; };
    if !crate::gpu_bar3_page::is_target(
        device.bus, device.dev, device.func, device.vendor_id, device.device_id,
    ) {
        return denied;
    }
    if op == QUERY_BAR3_PAGE_RELEASE {
        if offset != 0 || !crate::gpu_bar3_page::release(Some(epoch)) { return denied; }
        return [0; 5];
    }
    let attempt = NVIDIA_FLR_ATTEMPT.lock();
    if firmware_epoch(*attempt) != Some(epoch) || crate::service_restart::down(pd.id) {
        return denied;
    }
    if op == QUERY_BAR3_RESOURCE_BYTES {
        if offset != 0 { return denied; }
        let Some(bytes) = crate::gpu_bar3_page::resource_bytes() else { return denied; };
        return [0, bytes, epoch, 0, 0];
    }
    let Some(va) = crate::gpu_bar3_page::map(epoch, offset) else { return denied; };
    [0, va, 4096, epoch, offset]
}

fn nvidia_pcie_status(pd: &ProtectionDomain, slot: u64) -> [u64; 5] {
    use crate::pci_flr_receipt::{pcie_capability, read_flr};
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT};

    let deny = [w::DENIED, 0, 0, 0, 0];
    if pd.id != GPU_PD || slot != SLOT { return deny; }
    let Some((_, _, device)) = held_device(pd, slot, 0, 0) else { return deny; };
    if device.vendor_id != 0x10de || crate::device_lease::Kind::of_class(device.class) != Some(crate::device_lease::Kind::NvidiaGpu) {
        return deny;
    }
    let expected = u32::from(device.vendor_id) | (u32::from(device.device_id) << 16);
    let read = |offset| unsafe { crate::hal::pci::pci_config_read(device.bus, device.dev, device.func, offset) };
    match read_flr(expected, pcie_capability(read), read) {
        Ok(status) => [0, status.capability.into(), status.device_capabilities.into(), status.device_status.into(), status.command.into()],
        Err(_) => [w::IO, 0, 0, 0, 0],
    }
}

fn nvidia_post_unload_bar0(pd: &ProtectionDomain, slot: u64) -> [u64; 5] {
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT};
    let deny = [w::DENIED, 0, 0, 0, 0];
    if !cfg!(feature = "diagnostic-gpu-bar0-post-unload") || pd.id != GPU_PD || slot != SLOT {
        return deny;
    }
    let Some((_, _, device)) = held_device(pd, slot, 0, 0) else { return deny; };
    if (device.bus, device.dev, device.func, device.vendor_id, device.device_id)
        != (1, 0, 0, 0x10de, 0x24dd)
    {
        return deny;
    }
    match crate::gpu_bar0_boot_adapter::observe_runtime_bar0_after_containment(
        device.bus, device.dev, device.func,
    ) {
        Ok(s) => {
            crate::serial_println!(
                "[nvidia.kernel_bar0.post_unload] pd={} boot0={:#010x} wpr2_hi={:#010x} riscv_cpuctl={:#010x} flush_low={:#010x} flush_high={:#010x} reset_verified=0 pool_reusable=0",
                pd.id, s.boot0, s.wpr2_hi, s.gsp_riscv_cpuctl, s.flush_low, s.flush_high,
            );
            match observe_gpu_quiesce(pd) {
                Ok(gpu) => { crate::serial_println!(
                    "[nvidia.kernel_preflr.gpu] pd={} bdf={:02x}:{:02x}.{} command={:#06x} pending={} contained={} bars=[{:#x},{:#x},{:#x}] reset_verified=0",
                    pd.id, gpu.bus, gpu.device, gpu.function, gpu.config_command,
                    gpu.transaction_pending as u8, gpu.contained as u8,
                    gpu.bar0, gpu.bar1, gpu.bar3,
                ); }
                Err(reason) => { crate::serial_println!(
                    "[nvidia.kernel_preflr.gpu] pd={} unavailable={} reset_verified=0", pd.id, reason,
                ); }
            }
            match observe_gpu_sibling(pd) {
                Ok((bus, dev, func, sib)) => { crate::serial_println!(
                    "[nvidia.kernel_preflr.sibling] pd={} bdf={:02x}:{:02x}.{} id={:#010x} command={:#06x} pm={:?} pending={:?} bar0={:#x} reset_verified=0",
                    pd.id, bus, dev, func, sib.pci_id, sib.command, sib.pm,
                    sib.transactions_pending, sib.bar0,
                ); }
                Err(reason) => { crate::serial_println!(
                    "[nvidia.kernel_preflr.sibling] pd={} unavailable={} reset_verified=0", pd.id, reason,
                ); }
            }
            let bdf = sex_iommu::Bdf::new(device.bus, device.dev, device.func);
            match crate::iommu::observe_gpu_dma_custody(bdf) {
                Ok(dma) => { crate::serial_println!(
                    "[nvidia.kernel_preflr.dma] pd={} did={} requesters={} pool={:#x}+{:#x} intact={} loans={} stuck={} faults={} zero={} overflows={} pending={} reset_verified=0",
                    pd.id, dma.did, dma.requester_count, dma.pool_base, dma.pool_bytes,
                    dma.pool_intact as u8, dma.loans, dma.stuck_pages, dma.faults,
                    dma.page_zero_reads, dma.overflows, dma.pending_fault as u8,
                ); }
                Err(reason) => { crate::serial_println!(
                    "[nvidia.kernel_preflr.dma] pd={} unavailable={} reset_verified=0", pd.id, reason,
                ); }
            }
            match nvidia_qualify_pre_flr(pd, s) {
                Ok(_) => { crate::serial_println!(
                    "[nvidia.kernel_preflr.policy] pd={} eligible=1 flr=0 reset_verified=0 pool_reusable=0", pd.id,
                ); }
                Err(reason) => { crate::serial_println!(
                    "[nvidia.kernel_preflr.policy] pd={} eligible=0 reason={} flr=0 reset_verified=0 pool_reusable=0", pd.id, reason,
                ); }
            }
            [0, s.boot0.into(), s.wpr2_hi.into(), s.gsp_riscv_cpuctl.into(), s.flush_low.into()]
        }
        Err(reason) => {
            crate::serial_println!(
                "[nvidia.kernel_bar0.post_unload] pd={} unavailable={} reset_verified=0 pool_reusable=0",
                pd.id, reason,
            );
            [w::IO, 0, 0, 0, 0]
        }
    }
}

/// Phase one only: qualified PCIe FLR. BARs, VT-d, and the old DMA pool are
/// intentionally left untouched. A later postflight must prove reset safety.
fn nvidia_flr_begin(pd: &ProtectionDomain, slot: u64) -> [u64; 5] {
    use core::sync::atomic::Ordering;
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT};
    let deny = [w::DENIED, 0, 0, 0, 0];
    if !cfg!(feature = "diagnostic-gpu-flr-pci") || pd.id != GPU_PD || slot != SLOT {
        return deny;
    }
    let Some((_, _, device)) = held_device(pd, slot, 0, 0) else { return deny; };
    if (device.bus, device.dev, device.func, device.vendor_id, device.device_id)
        != (1, 0, 0, 0x10de, 0x24dd) { return deny; }
    let mut attempt = NVIDIA_FLR_ATTEMPT.lock();
    #[cfg(feature = "diagnostic-gpu-bar3-page")]
    if crate::gpu_bar3_page::active() { return deny; }
    let prior = attempt.as_ref().map(|a| (a.epoch, a.fresh_epoch_granted));
    if prior.is_some() && !cfg!(feature = "diagnostic-gpu-elf-swap") {
        return deny;
    }
    let Some(epoch) = crate::gpu_flr_policy::next_firmware_epoch(prior) else { return deny; };
    let Ok(bar0) = crate::gpu_bar0_boot_adapter::observe_runtime_bar0_after_containment(1, 0, 0)
    else { return [w::IO, 0, 0, 0, 0]; };
    let plan = match nvidia_qualify_pre_flr(pd, bar0) {
        Ok(plan) => plan,
        Err(reason) => {
            crate::serial_println!("[nvidia.kernel_flr.begin] eligible=0 reason={} flr=0 pool_reusable=0", reason);
            return [w::DENIED, 0, 0, 0, 0];
        }
    };
    let read = |offset| unsafe { crate::hal::pci::pci_config_read(1, 0, 0, offset) };
    let Ok(status) = crate::pci_flr_receipt::read_flr(
        crate::gpu_flr_policy::X17_GPU_PCI_ID,
        crate::pci_flr_receipt::pcie_capability(read), read,
    ) else { return [w::IO, 0, 0, 0, 0]; };
    let Some(write) = status.reset_write() else { return [w::DENIED, 0, 0, 0, 0]; };
    let bars_raw = [read(0x10), read(0x14), read(0x18), read(0x1c), read(0x20)];
    if bars_raw.contains(&u32::MAX)
        || u64::from(bars_raw[0] & !0xf) != plan.pre_gpu_bars[0]
        || ((u64::from(bars_raw[2]) << 32) | u64::from(bars_raw[1] & !0xf)) != plan.pre_gpu_bars[1]
        || ((u64::from(bars_raw[4]) << 32) | u64::from(bars_raw[3] & !0xf)) != plan.pre_gpu_bars[2]
    { return [w::IO, 0, 0, 0, 0]; }
    let at = status.capability + 8;
    // Device Control low half only: upper Device Status RW1C half is zero.
    // Publish the attempt with a post-write tick while holding its lock.
    unsafe { crate::hal::pci::pci_config_write(1, 0, 0, at, write); }
    let started = crate::interrupts::TICKS.load(Ordering::Acquire);
    *attempt = Some(NvidiaFlrAttempt {
        epoch, started, old_flush_low: bar0.flush_low, boot0: bar0.boot0,
        bars: plan.pre_gpu_bars, bars_raw,
        sibling_bar0: plan.pre_sibling_bar0 as u32,
        pci_observed: false, restored: false,
        vtd_detached: false, vtd_reattach_attempted: false,
        vtd_reattached: false, fresh_epoch_granted: false,
    });
    drop(attempt);
    crate::serial_println!(
        "[nvidia.kernel_flr.begin] pd={} epoch={} bdf=01:00.0 devctl_at={:#x} tick={} old_flush_low={:#x} flr=1 reset_verified=0 pool_reusable=0",
        pd.id, epoch, at, started, bar0.flush_low,
    );
    [0, started, u64::from(bar0.flush_low), u64::from(at), 0]
}

/// Phase two is a PCI-only receipt after the mandatory 100 ms FLR settle.
/// It never restores BARs, touches BAR0, invalidates VT-d, or releases DMA.
fn nvidia_flr_pci_after(pd: &ProtectionDomain, slot: u64) -> [u64; 5] {
    use core::sync::atomic::Ordering;
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT};
    if !cfg!(feature = "diagnostic-gpu-flr-pci") || pd.id != GPU_PD || slot != SLOT {
        return [w::DENIED, 0, 0, 0, 0];
    }
    // Keep the attempt stable through the PCI reads and receipt publication.
    let mut attempt = NVIDIA_FLR_ATTEMPT.lock();
    let Some(a) = attempt.as_mut() else { return [w::DENIED, 0, 0, 0, 0]; };
    let elapsed = crate::interrupts::TICKS.load(Ordering::Acquire).saturating_sub(a.started);
    if !crate::gpu_flr_policy::flr_settled(elapsed, crate::apic::TICK_US) {
        return [w::IO, elapsed, 0, 0, 0];
    }
    let read = |f, at| unsafe { crate::hal::pci::pci_config_read(1, 0, f, at) };
    let gpu_id = read(0, 0);
    let sibling_id = read(1, 0);
    let gpu_command = read(0, 4);
    let sibling_command = read(1, 4);
    let gpu_bar0 = read(0, 0x10);
    let gpu_bar1 = read(0, 0x14);
    let gpu_bar1_hi = read(0, 0x18);
    let gpu_bar3 = read(0, 0x1c);
    let gpu_bar3_hi = read(0, 0x20);
    let sibling_bar0 = read(1, 0x10);
    let valid = gpu_id == crate::gpu_flr_policy::X17_GPU_PCI_ID
        && sibling_id == crate::gpu_flr_policy::X17_HDA_PCI_ID
        && gpu_command as u16 & 0x6 == 0
        && sibling_command as u16 & 0x4 == 0
        && sibling_bar0 & !0xf == a.sibling_bar0
        && [gpu_bar0, gpu_bar1, gpu_bar1_hi, gpu_bar3, gpu_bar3_hi]
            == [0, a.bars_raw[1] & 0xf, 0, a.bars_raw[3] & 0xf, 0];
    let old_flush_low = a.old_flush_low;
    if valid {
        a.pci_observed = true;
    }
    drop(attempt);
    crate::serial_println!(
        "[nvidia.kernel_flr.pci_after] pd={} elapsed={} gpu_id={:#010x} sibling_id={:#010x} gpu_command={:#010x} sibling_command={:#010x} gpu_bars_raw=[{:#010x},{:#010x},{:#010x},{:#010x},{:#010x}] sibling_bar0_raw={:#010x} old_flush_low={:#x} reset_verified=0 pool_reusable=0",
        pd.id, elapsed, gpu_id, sibling_id, gpu_command, sibling_command,
        gpu_bar0, gpu_bar1, gpu_bar1_hi, gpu_bar3, gpu_bar3_hi,
        sibling_bar0, old_flush_low,
    );
    if !valid {
        return [w::IO, elapsed, u64::from(gpu_id), u64::from(sibling_id), 0];
    }
    [0, elapsed, u64::from(gpu_command), u64::from(sibling_command), u64::from(gpu_bar0)]
}

/// Restore BOOT's exact address BARs after the observed reset. The GPU remains
/// unable to bus master. BAR0 postflight is read only and never releases DMA.
fn nvidia_flr_restore_bars(pd: &ProtectionDomain, slot: u64) -> [u64; 5] {
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT};
    if !cfg!(feature = "diagnostic-gpu-flr-pci") || pd.id != GPU_PD || slot != SLOT {
        return [w::DENIED, 0, 0, 0, 0];
    }
    let mut state = NVIDIA_FLR_ATTEMPT.lock();
    let Some(ref mut a) = *state else { return [w::DENIED, 0, 0, 0, 0]; };
    if !a.pci_observed || a.restored { return [w::DENIED, 0, 0, 0, 0]; }
    // Mark attempted before any write. A partial restore is quarantined and
    // cannot be retried by a second userspace request.
    a.restored = true;
    let saved = *a;
    drop(state);
    let read = |f, at| unsafe { crate::hal::pci::pci_config_read(1, 0, f, at) };
    if read(0, 0) != crate::gpu_flr_policy::X17_GPU_PCI_ID
        || read(1, 0) != crate::gpu_flr_policy::X17_HDA_PCI_ID
        || read(0, 4) as u16 & 0x6 != 0
        || read(1, 4) as u16 & 0x4 != 0
        || read(1, 0x10) & !0xf != saved.sibling_bar0
        || [read(0, 0x10), read(0, 0x14), read(0, 0x18), read(0, 0x1c), read(0, 0x20)]
            != [0, saved.bars_raw[1] & 0xf, 0, saved.bars_raw[3] & 0xf, 0]
    {
        crate::serial_println!("[nvidia.kernel_flr.restore] stopped=pre_restore_pci_drift pool_reusable=0");
        return [w::IO, 0, 0, 0, 0];
    }
    // Decode is off. Program each 64-bit BAR high dword first, then its low
    // dword; write the 32-bit BAR0 last. Status RW1C bits stay zero.
    for (at, value) in [
        (0x18, saved.bars_raw[2]), (0x14, saved.bars_raw[1]),
        (0x20, saved.bars_raw[4]), (0x1c, saved.bars_raw[3]),
        (0x10, saved.bars_raw[0]),
    ] {
        unsafe { crate::hal::pci::pci_config_write(1, 0, 0, at, value); }
    }
    if [read(0, 0x10), read(0, 0x14), read(0, 0x18), read(0, 0x1c), read(0, 0x20)] != saved.bars_raw {
        crate::serial_println!("[nvidia.kernel_flr.restore] stopped=bar_readback_mismatch pool_reusable=0");
        return [w::IO, 0, 0, 0, 0];
    }
    unsafe { crate::hal::pci::pci_config_write(1, 0, 0, 0x04, 0x0002); }
    let command = read(0, 4) as u16;
    if command & 0x6 != 0x2 {
        crate::serial_println!("[nvidia.kernel_flr.restore] stopped=command_readback command={:#x} pool_reusable=0", command);
        return [w::IO, 0, 0, 0, 0];
    }
    crate::serial_println!(
        "[nvidia.kernel_flr.restore] pd={} command={:#06x} bars=[{:#x},{:#x},{:#x}] bus_master=0 pool_reusable=0",
        pd.id, command, saved.bars[0], saved.bars[1], saved.bars[2],
    );
    let observed = match crate::gpu_bar0_boot_adapter::observe_runtime_bar0_after_containment(1, 0, 0) {
        Ok(v) => v,
        Err(reason) => {
            crate::serial_println!("[nvidia.kernel_flr.bar0_postflight] unavailable={} reset_verified=0 pool_reusable=0", reason);
            return [w::IO, 0, 0, 0, 0];
        }
    };
    let pci = crate::gpu_bar0_postflight::ObservedPci {
        pci_id: read(0, 0), config_command: read(0, 4) as u16,
        transactions_pending: match crate::pci_flr_receipt::read_flr(
            crate::gpu_flr_policy::X17_GPU_PCI_ID,
            crate::pci_flr_receipt::pcie_capability(|at| read(0, at)),
            |at| read(0, at),
        ) {
            Ok(v) => v.transaction_pending(),
            Err(_) => return [w::IO, 0, 0, 0, 0],
        },
        bars: match crate::pci_flr_receipt::read_ga104_bars(
            crate::gpu_flr_policy::X17_GPU_PCI_ID, |at| read(0, at),
        ) {
            Ok(v) => [v.bar0, v.bar1, v.bar3],
            Err(_) => return [w::IO, 0, 0, 0, 0],
        },
    };
    let expected = crate::gpu_bar0_postflight::ExpectedDevice {
        pci_id: crate::gpu_flr_policy::X17_GPU_PCI_ID,
        boot0: saved.boot0,
        bars: saved.bars,
        previous_flush_low: saved.old_flush_low,
    };
    // The BOOT window already sampled each MMIO word twice, with PCI guards
    // before and after. Feed its stable observation into the pure validator.
    let checked = crate::gpu_bar0_postflight::validate_bar0_postflight(expected, pci, |at| {
        use crate::gpu_bar0_postflight as g;
        match at {
            g::PMC_BOOT_0 => observed.boot0,
            g::PFB_WPR2_ADDR_HI => observed.wpr2_hi,
            g::GSP_RISCV_CPUCTL => observed.gsp_riscv_cpuctl,
            g::FLUSH_SYSMEM_LO => observed.flush_low,
            g::FLUSH_SYSMEM_HI => observed.flush_high,
            _ => u32::MAX,
        }
    });
    match checked {
        Ok(s) => {
            crate::serial_println!(
                "[nvidia.kernel_flr.bar0_postflight] ok=1 boot0={:#010x} wpr2_hi={:#010x} riscv_cpuctl={:#010x} flush_low={:#010x} flush_high={:#010x} reset_verified=0 pool_reusable=0",
                s.boot0, s.wpr2_hi, s.gsp_riscv_cpuctl, s.flush_low, s.flush_high,
            );
            if cfg!(feature = "diagnostic-gpu-vtd-detach") {
                let bdf = sex_iommu::Bdf::new(1, 0, 0);
                match crate::iommu::detach_x17_gpu_requester_after_reset(bdf) {
                    Ok(r) => {
                        if let Some(ref mut state) = *NVIDIA_FLR_ATTEMPT.lock() {
                            state.vtd_detached = true;
                        }
                        crate::serial_println!(
                        "[nvidia.kernel_flr.vtd_detach] ok=1 pd={} did={} requesters={} pool_preserved={} context_invalidated=1 iotlb_invalidated=1 pool_reusable=0",
                        r.pd, r.did, r.count, r.pool_preserved as u8,
                        );
                    }
                    Err(reason) => { crate::serial_println!(
                        "[nvidia.kernel_flr.vtd_detach] ok=0 reason={} pool_reusable=0", reason,
                    ); }
                }
            }
            [0, u64::from(s.boot0), u64::from(s.wpr2_hi), u64::from(s.flush_low), u64::from(s.flush_high)]
        }
        Err(e) => {
            crate::serial_println!(
                "[nvidia.kernel_flr.bar0_postflight] ok=0 reason={} boot0={:#010x} wpr2_hi={:#010x} riscv_cpuctl={:#010x} flush_low={:#010x} flush_high={:#010x} reset_verified=0 pool_reusable=0",
                e.reason(), observed.boot0, observed.wpr2_hi, observed.gsp_riscv_cpuctl,
                observed.flush_low, observed.flush_high,
            );
            [w::IO, 0, 0, 0, 0]
        }
    }
}

fn nvidia_flr_vtd_reattach(pd: &ProtectionDomain, slot: u64) -> [u64; 5] {
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT};
    if !cfg!(feature = "diagnostic-gpu-vtd-reattach") || pd.id != GPU_PD || slot != SLOT {
        return [w::DENIED, 0, 0, 0, 0];
    }
    let mut state = NVIDIA_FLR_ATTEMPT.lock();
    let Some(ref mut attempt) = *state else { return [w::DENIED, 0, 0, 0, 0]; };
    if !attempt.restored || !attempt.vtd_detached || attempt.vtd_reattach_attempted {
        return [w::DENIED, 0, 0, 0, 0];
    }
    attempt.vtd_reattach_attempted = true;
    drop(state);
    let read = |at| unsafe { crate::hal::pci::pci_config_read(1, 0, 0, at) };
    if read(0) != crate::gpu_flr_policy::X17_GPU_PCI_ID
        || read(4) as u16 & 0x6 != 0x2
    {
        return [w::IO, 0, 0, 0, 0];
    }
    let bdf = sex_iommu::Bdf::new(1, 0, 0);
    match crate::iommu::reattach_x17_gpu_requester_after_reset(bdf) {
        Ok((did, unit)) => {
            if let Some(ref mut state) = *NVIDIA_FLR_ATTEMPT.lock() {
                state.vtd_reattached = true;
            }
            crate::serial_println!(
                "[nvidia.kernel_flr.vtd_reattach] ok=1 pd={} did={} unit={} context_present=1 iotlb_invalidated=1 bus_master=0 pool_reusable=0",
                pd.id, did, unit,
            );
            [0, u64::from(did), unit as u64, 0, 0]
        }
        Err(reason) => {
            crate::serial_println!(
                "[nvidia.kernel_flr.vtd_reattach] ok=0 reason={} pool_reusable=0", reason,
            );
            [w::IO, 0, 0, 0, 0]
        }
    }
}

/// Single-use kernel admission for a same-PD fresh firmware epoch. This does
/// not authorize ELF replacement or a second PD owner.
fn nvidia_fresh_epoch(pd: &ProtectionDomain, slot: u64) -> [u64; 5] {
    nvidia_admit_epoch(pd, slot, false)
}

fn firmware_epoch(attempt: Option<NvidiaFlrAttempt>) -> Option<u64> {
    match attempt {
        None => Some(1),
        Some(a) if a.fresh_epoch_granted => Some(a.epoch),
        Some(_) => None,
    }
}

/// The live driver has completed the reset sequence and is still running.
/// This is only a staging hint; admission rechecks every hardware fact after
/// the old task and all its workers have stopped.
pub(crate) fn nvidia_swap_stage_ready(pd: &ProtectionDomain) -> Option<u64> {
    if !cfg!(feature = "diagnostic-gpu-elf-swap") || pd.id != sex_pdx::nvidia_gpu::GPU_PD {
        return None;
    }
    match *NVIDIA_FLR_ATTEMPT.lock() {
        Some(a) if a.restored && a.vtd_detached && a.vtd_reattached
            && !a.fresh_epoch_granted => Some(a.epoch),
        _ => None,
    }
}

/// Called only by the PD 53 restart path after a staged image exists and all
/// old workers have exited. The returned epoch is bound to this one reset.
pub(crate) fn nvidia_admit_swap_epoch(pd: &ProtectionDomain) -> Result<u64, &'static str> {
    let [status, epoch, _, _, _] = nvidia_admit_epoch(pd, sex_pdx::nvidia_gpu::SLOT, true);
    if status == 0 { Ok(epoch) } else { Err("gpu_reset_postflight_failed") }
}

fn nvidia_admit_epoch(pd: &ProtectionDomain, slot: u64, elf_swap: bool) -> [u64; 5] {
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT};
    if !cfg!(feature = "diagnostic-gpu-fresh-epoch")
        || (elf_swap && !cfg!(feature = "diagnostic-gpu-elf-swap"))
        || pd.id != GPU_PD || slot != SLOT {
        return [w::DENIED, 0, 0, 0, 0];
    }
    let Some((_, _, device)) = held_device(pd, slot, 0, 0) else {
        return [w::DENIED, 0, 0, 0, 0];
    };
    if (device.bus, device.dev, device.func, device.vendor_id, device.device_id)
        != (1, 0, 0, 0x10de, 0x24dd) { return [w::DENIED, 0, 0, 0, 0]; }
    let saved = match *NVIDIA_FLR_ATTEMPT.lock() {
        Some(a) if a.restored && a.vtd_detached && a.vtd_reattached
            && !a.fresh_epoch_granted => a,
        _ => return [w::DENIED, 0, 0, 0, 0],
    };
    let read = |f, at| unsafe { crate::hal::pci::pci_config_read(1, 0, f, at) };
    if read(0, 0) != crate::gpu_flr_policy::X17_GPU_PCI_ID
        || read(0, 4) as u16 & 0x6 != 0x2
        || [read(0, 0x10), read(0, 0x14), read(0, 0x18), read(0, 0x1c), read(0, 0x20)] != saved.bars_raw
    { return [w::IO, 0, 0, 0, 0]; }
    let Ok(bar0) = crate::gpu_bar0_boot_adapter::observe_runtime_bar0_after_containment(1, 0, 0)
    else { return [w::IO, 0, 0, 0, 0]; };
    if bar0.boot0 != saved.boot0 || bar0.wpr2_hi != 0
        || bar0.gsp_riscv_cpuctl & (1 << 7) != 0
        || bar0.flush_low != 0 || bar0.flush_high != 0
    { return [w::IO, 0, 0, 0, 0]; }
    let bdf = sex_iommu::Bdf::new(1, 0, 0);
    let Ok(dma) = crate::iommu::observe_gpu_dma_custody(bdf) else {
        return [w::IO, 0, 0, 0, 0];
    };
    if dma.requester_count != 1 || !dma.pool_intact || dma.loans != 0
        || dma.stuck_pages != 0 || dma.faults != 0 || dma.page_zero_reads != 0
        || dma.overflows != 0 || dma.pending_fault
    { return [w::IO, 0, 0, 0, 0]; }
    // The earlier FLR preflight's HDA receipt does not cover the next
    // owner's admission after VT-d reattachment and worker shutdown.
    let Ok((1, 0, 1, sibling)) = observe_gpu_sibling(pd) else {
        crate::serial_println!("[nvidia.kernel_fresh_epoch] stopped=sibling_pci_unavailable pool_reusable=0");
        return [w::IO, 0, 0, 0, 0];
    };
    if !sibling.quiet_in_d0() || sibling.bar0 != u64::from(saved.sibling_bar0) {
        crate::serial_println!(
            "[nvidia.kernel_fresh_epoch] stopped=sibling_pci_unqualified pm={:?} pending={:?} bus_master={} bar0={:#x} pool_reusable=0",
            sibling.pm, sibling.transactions_pending, sibling.bus_master as u8, sibling.bar0,
        );
        return [w::IO, 0, 0, 0, 0];
    }
    let (vector, vectors) = match crate::device_irq::rearm_x17_gpu_msi_masked() {
        Ok(v) => v,
        Err(reason) => {
            crate::serial_println!("[nvidia.kernel_fresh_epoch] stopped=msi_rearm reason={} pool_reusable=0", reason);
            return [w::IO, 0, 0, 0, 0];
        }
    };
    crate::serial_println!(
        "[nvidia.kernel_fresh_epoch.msi] pd={} vector={} vectors={} masked=1 bus_master=0",
        pd.id, vector, vectors,
    );
    let mut attempt = NVIDIA_FLR_ATTEMPT.lock();
    let Some(ref mut a) = *attempt else { return [w::DENIED, 0, 0, 0, 0]; };
    if a.fresh_epoch_granted || !a.vtd_reattached { return [w::DENIED, 0, 0, 0, 0]; }
    a.fresh_epoch_granted = true;
    crate::serial_println!(
        "[nvidia.kernel_fresh_epoch] pd={} epoch={} did={} boot0={:#010x} flush_low=0 flush_high=0 bus_master=0 pool_reusable=1 same_pd_only={} elf_swap={}",
        pd.id, a.epoch, dma.did, bar0.boot0, (!elf_swap) as u8, elf_swap as u8,
    );
    [0, a.epoch, u64::from(dma.did), dma.pool_base, dma.pool_bytes]
}

/// Bind the pure x17 FLR precondition model to kernel-owned, read-only facts.
/// This never writes config space or releases any DMA backing.
fn nvidia_qualify_pre_flr(
    pd: &ProtectionDomain,
    bar0: crate::gpu_bar0_window::RuntimeBar0Observation,
) -> Result<crate::gpu_flr_policy::QualifiedFlrPlan, &'static str> {
    use crate::gpu_flr_policy as p;
    use crate::gpu_sibling_receipt::PmState;
    use crate::pci_flr_receipt::{pcie_capability, read_flr, read_ga104_bars};
    let bdf = sex_iommu::Bdf::new(1, 0, 0);
    let dma = crate::iommu::observe_gpu_dma_custody(bdf)?;
    if dma.requester_count != 1 || !dma.pool_intact || dma.loans != 0 || dma.stuck_pages != 0
        || dma.faults != 0 || dma.page_zero_reads != 0 || dma.overflows != 0 || dma.pending_fault
    {
        return Err("gpu_dma_not_quiet_for_flr");
    }
    let guard = crate::gpu_bar0_boot_adapter::read_fn0_runtime_guard(1, 0, 0)
        .map_err(|e| e.reason())?;
    let read_gpu = |offset| unsafe { crate::hal::pci::pci_config_read(1, 0, 0, offset) };
    let flr = read_flr(p::X17_GPU_PCI_ID, pcie_capability(read_gpu), read_gpu)
        .map_err(|e| e.reason())?;
    let bars = read_ga104_bars(p::X17_GPU_PCI_ID, read_gpu).map_err(|e| e.reason())?;
    let (_, _, _, sibling) = observe_gpu_sibling(pd)?;

    let mut owner = None;
    for id in 1..crate::ipc::MAX_DOMAINS as u32 {
        let Some(domain) = crate::ipc::DOMAIN_REGISTRY.get(id) else { continue };
        for slot in 1..=1024u32 {
            let Some(CapabilityData::Pci(device)) = domain.find_capability(slot).map(|cap| cap.data) else { continue };
            if (device.bus, device.dev, device.func) != (1, 0, 1) { continue; }
            if owner.replace(id).is_some() { return Err("duplicate_gpu_sibling_lease"); }
        }
    }
    let owner = match owner {
        None => p::SiblingOwner::Unleased,
        Some(id) if id == p::GPU_PD => p::SiblingOwner::QuiescedGpuPd,
        Some(id) => p::SiblingOwner::ForeignPd(id),
    };
    let sibling_pmcsr = match sibling.pm {
        PmState::Present { pmcsr, .. } => Some(pmcsr),
        _ => None,
    };
    let pre = p::PreFlrSnapshot {
        gsp_unloaded: bar0.boot0 == 0xb740_00a1 && bar0.wpr2_hi == 0
            && bar0.gsp_riscv_cpuctl & (1 << 7) == 0 && bar0.flush_low != 0,
        gpu: p::GpuFunctionState {
            bdf: guard.bdf,
            pci_id: guard.pci_id,
            owner_pd: pd.id,
            config_command: guard.config_command,
            devcap: flr.device_capabilities,
            transactions_pending: guard.transactions_pending,
            pmcsr: guard.pmcsr,
            bars: [bars.bar0, bars.bar1, bars.bar3],
        },
        sibling: p::SiblingAudioState {
            bdf: p::X17_HDA_BDF,
            pci_id: sibling.pci_id,
            owner,
            config_command: sibling.command,
            transactions_pending: sibling.transactions_pending.ok_or("sibling_pending_unknown")?,
            pmcsr: sibling_pmcsr,
            bar0: sibling.bar0,
        },
    };
    p::qualify_pre_flr(pre).map_err(|e| e.reason())
}

