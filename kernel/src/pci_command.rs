// SPDX-License-Identifier: GPL-3.0-only
//! Transition mechanism for immutable device-command authority, not a PCI API.
use crate::capability::{CapabilityData,ProtectionDomain};
use sex_pdx::{pci_command as w,memory_region as m};

#[derive(Clone, Copy)]
struct NvidiaFlrAttempt {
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
static NVIDIA_FLR_ATTEMPT: spin::Mutex<Option<NvidiaFlrAttempt>> = spin::Mutex::new(None);
// Bell keeps its BOOT PCI capability and DMA pool while frozen. The token
// blocks its Bus Master command until a later admitted GPU epoch; it does not
// by itself reclassify the foreign owner for FLR.
static NVIDIA_HDA_FREEZE: spin::Mutex<Option<crate::gpu_hda_freeze::Freeze>> = spin::Mutex::new(None);

fn held(pd:&ProtectionDomain,slot:u64,set:u64,clear:u64)->Option<(u32,w::Update)> {
    held_device(pd,slot,set,clear).map(|(slot,update,_)|(slot,update))
}

fn held_device(pd:&ProtectionDomain,slot:u64,set:u64,clear:u64)->Option<(u32,w::Update,crate::capability::PciCapData)> {
    let slot=crate::capability_slot::decode_capability_slot(slot)?;
    let CapabilityData::Pci(device)=pd.find_capability(slot)?.data else {return None;};
    let update=w::authorize(device.command.as_ref(),pd.id,set,clear).ok()?;
    let g=update.grant();
    if (g.bus,g.device,g.function,g.vendor_id,g.device_id)!=(device.bus,device.dev,device.func,device.vendor_id,device.device_id) {return None;}
    let view=device.bar0_view?;
    let expected=pd.id.checked_mul(1024).and_then(|n|n.checked_add(0x10000)).and_then(|n|n.checked_add(slot));
    if expected!=Some(view.region_id) || m::resolve_info(Some(&view)).is_err()
        || view.rights!=m::QUERY_VIEW|m::READ|m::WRITE || view.dma_base.is_some() || view.peer_pd.is_some()
        || view.length>crate::device_lease::Kind::of_class(device.class).map_or(65536,|k|k.view_max()) {return None;}
    // A virtio lease is sized by its register layout, a NIC's by its fixed registers.
    let complete=match device.virtio {
        Some(layout)=>crate::virtio_boot::supported(device.vendor_id,device.device_id)&&layout.valid(view.length),
        None=>match crate::device_lease::Kind::of_class(device.class) {
            Some(kind)=>view.length>=kind.registers_end(),
            None=>view.length>=crate::nic_boot::registers_end(device.vendor_id,device.device_id),
        },
    };
    if !complete {return None;}
    Some((slot,update,device))
}

pub fn identity(pd:&ProtectionDomain,slot:u64,a:u64,b:u64,c:u64,d:u64)->[u64;5] {
    let fail=[w::DENIED,0,0,0,0];
    if a==w::QUERY_WINDOW && b|c|d==0 { return window(pd,slot); }
    if a==w::QUERY_SUBSYSTEM && b|c|d==0 { return subsystem(pd,slot); }
    if a==sex_pdx::nvidia_gpu::QUERY_BARS && b|c|d==0 { return nvidia_bars(pd,slot); }
    if a==sex_pdx::nvidia_gpu::QUERY_BOOT_CONSOLE && b|c|d==0 {
        let [status, _, fb, inst, _] = nvidia_bars(pd,slot);
        if status != 0 { return fail; }
        return match crate::boot_display::nvidia_console(fb,inst) {
            Some([count,base,pitch,height]) => [0,count,base,pitch,height],
            None => fail,
        };
    }
    if a == sex_pdx::nvidia_gpu::QUERY_BOOT_FRAMEBUFFERS_DISJOINT && b | c | d == 0 {
        let [status, bar0, bar1, bar3, _] = nvidia_bars(pd, slot);
        if status != 0 { return fail; }
        return match crate::boot_display::nvidia_framebuffers_disjoint([bar0, bar1, bar3]) {
            Some(disjoint) => [0, u64::from(disjoint), 0, 0, 0],
            None => fail,
        };
    }
    if a == sex_pdx::nvidia_gpu::QUERY_PCIE_STATUS && b | c | d == 0 {
        return nvidia_pcie_status(pd, slot);
    }
    if a == sex_pdx::nvidia_gpu::QUERY_BAR0_POST_UNLOAD && b | c | d == 0 {
        return nvidia_post_unload_bar0(pd, slot);
    }
    if a == sex_pdx::nvidia_gpu::QUERY_FLR_BEGIN && b | c | d == 0 {
        return nvidia_flr_begin(pd, slot);
    }
    if a == sex_pdx::nvidia_gpu::QUERY_FLR_PCI_AFTER && b | c | d == 0 {
        return nvidia_flr_pci_after(pd, slot);
    }
    if a == sex_pdx::nvidia_gpu::QUERY_FLR_RESTORE_BARS && b | c | d == 0 {
        return nvidia_flr_restore_bars(pd, slot);
    }
    if a == sex_pdx::nvidia_gpu::QUERY_FLR_VTD_REATTACH && b | c | d == 0 {
        return nvidia_flr_vtd_reattach(pd, slot);
    }
    if a == sex_pdx::nvidia_gpu::QUERY_FRESH_EPOCH && b | c | d == 0 {
        return nvidia_fresh_epoch(pd, slot);
    }
    if a == sex_pdx::nvidia_gpu::QUERY_CURRENT_EPOCH && b | c | d == 0 {
        return nvidia_current_epoch(pd, slot);
    }
    if a == sex_pdx::nvidia_gpu::QUERY_HDA_FREEZE && b | c | d == 0 {
        return nvidia_hda_freeze(pd, slot);
    }
    if a == sex_pdx::nvidia_gpu::QUERY_HDA_THAW && b | c | d == 0 {
        return nvidia_hda_thaw(pd, slot);
    }
    #[cfg(feature = "diagnostic-gpu-bar3-page")]
    if matches!(a, sex_pdx::nvidia_gpu::QUERY_BAR3_PAGE_MAP
        | sex_pdx::nvidia_gpu::QUERY_BAR3_PAGE_RELEASE | sex_pdx::nvidia_gpu::QUERY_BAR3_RESOURCE_BYTES)
    {
        return nvidia_bar3_page(pd, slot, a, b, c, d);
    }
    if a|b|c|d!=0{return fail;}
    let Some((slot,vendor,product))=held(pd,slot,0,0).map(|(s,u)|(s,u.grant().vendor_id,u.grant().device_id)).or_else(||display_registers(pd,slot))else{return fail;};
    crate::serial_println!("[pci.device.identity] pd={} slot={} vendor={} product={} runtime_mint=0",pd.id,slot,vendor,product);[0,vendor as u64,product as u64,0,0]
}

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

fn nvidia_current_epoch(pd: &ProtectionDomain, slot: u64) -> [u64; 5] {
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT};
    let deny = [w::DENIED, 0, 0, 0, 0];
    if !cfg!(any(feature = "diagnostic-gpu-elf-swap", feature = "diagnostic-gpu-bar3-page"))
        || pd.id != GPU_PD || slot != SLOT
    {
        return deny;
    }
    let Some((_, _, _device)) = held_device(pd, slot, 0, 0) else { return deny; };
    #[cfg(feature = "diagnostic-gpu-bar3-page")]
    if !cfg!(feature = "diagnostic-gpu-elf-swap") && !crate::gpu_bar3_page::is_target(
        _device.bus, _device.dev, _device.func, _device.vendor_id, _device.device_id,
    ) {
        return deny;
    }
    match firmware_epoch(*NVIDIA_FLR_ATTEMPT.lock()) {
        Some(epoch) => [0, epoch, 0, 0, 0],
        None => [w::IO, 0, 0, 0, 0],
    }
}

fn firmware_epoch(attempt: Option<NvidiaFlrAttempt>) -> Option<u64> {
    match attempt {
        None => Some(1),
        Some(a) if a.fresh_epoch_granted => Some(a.epoch),
        Some(_) => None,
    }
}

fn held_x17_bell_hda(pd: &ProtectionDomain, slot: u64) -> Option<u32> {
    use sex_pdx::nvidia_gpu::{BELL_GPU_STATE_SLOT, GPU_PD};
    let (decoded, _, device) = held_device(pd, slot, 0, 0)?;
    if (device.bus, device.dev, device.func, device.vendor_id, device.device_id)
        != (1, 0, 1, 0x10de, 0x228b)
        || u64::from(decoded) < sex_pdx::device::EXTRA_SLOT_BASE
        || !matches!(pd.find_capability(BELL_GPU_STATE_SLOT as u32).map(|c| c.data),
            Some(CapabilityData::Domain(GPU_PD)))
    { return None; }
    let CapabilityData::Region(dma) = pd.find_capability(w::SLOT_DISPLAY_HDA_DMA as u32)?.data
        else { return None; };
    if dma.region_id != w::DISPLAY_HDA_DMA_REGION_ID
        || dma.length != w::DISPLAY_HDA_DMA_BYTES || dma.peer_pd.is_some()
        || m::resolve_view(Some(&dma), m::ViewRequest { offset: 0, length: dma.length,
            rights: m::QUERY_VIEW | m::READ | m::WRITE | m::DMA_ADDRESS }).is_err()
    { return None; }
    Some(decoded)
}

fn read_quiet_x17_hda() -> bool {
    let gpu_id = unsafe { crate::hal::pci::pci_config_read(1, 0, 0, 0) };
    crate::gpu_sibling_receipt::read_x17_ga104_sibling(1, 0, gpu_id, |at| unsafe {
        crate::hal::pci::pci_config_read(1, 0, 1, at)
    }).is_ok_and(|s| s.quiet_in_d0() && s.mem_decode && s.bar0 != 0)
}

/// Bell first closes the HDA route in its own PD. The kernel then rechecks
/// exact lease and PCI quiet state while serializing Bus Master mutations.
/// No FLR authorization or DMA unmap follows from this receipt alone.
fn nvidia_hda_freeze(pd: &ProtectionDomain, slot: u64) -> [u64; 5] {
    let deny = [w::DENIED, 0, 0, 0, 0];
    if !cfg!(feature = "diagnostic-gpu-hda-freeze") { return deny; }
    let Some(decoded) = held_x17_bell_hda(pd, slot) else { return deny; };
    let attempt = NVIDIA_FLR_ATTEMPT.lock();
    let Some(epoch) = firmware_epoch(*attempt) else { return deny; };
    let mut freeze = NVIDIA_HDA_FREEZE.lock();
    if freeze.is_some() || !read_quiet_x17_hda() { return deny; }
    let Some(token) = crate::gpu_hda_freeze::Freeze::new(pd.id, decoded, epoch) else { return deny; };
    *freeze = Some(token);
    crate::serial_println!("[nvidia.hda.freeze] owner={} slot={} gpu_epoch={} bm_off=1 pending=0 d0=1 dma_retained=1 flr_admitted=0",
        pd.id, decoded, epoch);
    [0, epoch, u64::from(decoded), 0, 0]
}

/// A failed or pending reset leaves Bell frozen. A newer admitted firmware
/// epoch permits a later ELD verification and route reopen.
fn nvidia_hda_thaw(pd: &ProtectionDomain, slot: u64) -> [u64; 5] {
    let deny = [w::DENIED, 0, 0, 0, 0];
    if !cfg!(feature = "diagnostic-gpu-hda-freeze") { return deny; }
    let Some(decoded) = held_x17_bell_hda(pd, slot) else { return deny; };
    let attempt = NVIDIA_FLR_ATTEMPT.lock();
    let admitted = firmware_epoch(*attempt);
    let mut freeze = NVIDIA_HDA_FREEZE.lock();
    let Some(token) = *freeze else { return deny; };
    if !token.may_thaw(pd.id, decoded, admitted) || !read_quiet_x17_hda() { return deny; }
    *freeze = None;
    let epoch = admitted.unwrap();
    crate::serial_println!("[nvidia.hda.thaw] owner={} slot={} old_epoch={} new_epoch={} bm_off=1 dma_retained=1",
        pd.id, decoded, token.gpu_epoch, epoch);
    [0, epoch, u64::from(decoded), 0, 0]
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

fn display_registers(pd:&ProtectionDomain,raw:u64)->Option<(u32,u16,u16)>{use sex_pdx::display_frames as df;let max=match raw{df::INTEL_SLOT=>df::INTEL_REGISTERS,df::AMD_SLOT=>df::AMD_REGISTERS,_=>return None};let slot=crate::capability_slot::decode_capability_slot(raw)?;let CapabilityData::Pci(d)=pd.find_capability(slot)?.data else {return None;};let v=d.bar0_view?;
    (d.command.is_none()&&d.virtio.is_none()&&d.class>>16==0x03&&!matches!(d.vendor_id,0|0xffff)&&v.region_id==pd.id*1024+0x10000+slot&&m::resolve_info(Some(&v)).is_ok()&&v.rights==m::QUERY_VIEW|m::READ|m::WRITE&&v.dma_base.is_none()&&v.peer_pd.is_none()&&v.length>0&&v.length<=max).then_some((slot,d.vendor_id,d.device_id))} // command-less Intel/AMD display register lease, which held_device refuses

/// Where the held virtio device's register blocks sit inside its leased view.
pub fn virtio_layout(pd:&ProtectionDomain,slot:u64,page:u64,a:u64,b:u64,c:u64)->[u64;5]{
    let fail=[w::DENIED,0,0,0,0];
    if a|b|c!=0{return fail;}
    let Some((_,_,device))=held_device(pd,slot,0,0)else{return fail;};
    let Some(words)=device.virtio.and_then(|layout|layout.page(page))else{return fail;};
    [0,words[0],words[1],words[2],words[3]]
}

/// A USB network adapter's frames come through BOOT's shared region with SexUSB, not a
/// PCI lease: holding that exact region also lets the network owner read its settings.
fn usb_link(pd:&ProtectionDomain,slot:u64)->bool{
    slot==sex_pdx::usb_net::SLOT&&matches!(pd.find_capability(slot as u32).map(|c|c.data),
        Some(CapabilityData::Region(g)) if g.region_id==sex_pdx::usb_net::REGION_ID&&g.length==sex_pdx::usb_net::BYTES)
}

/// Read BOOT data only after the exact held device lease passes sex-pdx checks.
pub fn network_config(pd:&ProtectionDomain,slot:u64,a:u64,b:u64,c:u64,d:u64)->[u64;5]{
    let fail=[w::DENIED,0,0,0,0];
    if a|b|c|d!=0||(held(pd,slot,0,0).is_none()&&!usb_link(pd,slot)){return fail;}
    let Some(words)=crate::boot_network::query(pd.id)else{return fail;};
    crate::serial_println!("[pci.network.config] pd={} slot={} origin=boot_descriptor runtime_mint=0",pd.id,slot);
    [0,words[0],words[1],words[2],words[3]]
}

pub fn invoke(pd:&ProtectionDomain,slot:u64,set:u64,clear:u64,reserved0:u64,reserved1:u64)->[u64;5] {
    let fail=[w::DENIED,0,0,0,0];
    if reserved0!=0 || reserved1!=0 { return fail; }
    let Some((slot,update,device))=held_device(pd,slot,set,clear)else{return fail;};
    let display_hda = device.vendor_id == 0x10de && device.device_id == 0x228b
        && device.bus == 1 && device.dev == 0 && device.func == 1
        && u64::from(slot) >= sex_pdx::device::EXTRA_SLOT_BASE;
    // Hold this guard through the PCI write. A concurrent freeze cannot
    // publish between the check and a Bus Master enable.
    let hda_freeze_guard = if display_hda && update.needs_dma() {
        Some(NVIDIA_HDA_FREEZE.lock())
    } else { None };
    if hda_freeze_guard.as_ref().is_some_and(|f| f.is_some()) { return fail; }
    let (region_id,bytes)=if display_hda {(w::DISPLAY_HDA_DMA_REGION_ID,w::DISPLAY_HDA_DMA_BYTES)}
        else if device.virtio.is_some() && device.device_id != sex_pdx::virtio::NET {(sex_pdx::virtio::DMA_REGION_ID,sex_pdx::virtio::DMA_BYTES)}
        else if let Some(kind)=crate::device_lease::Kind::of_class(device.class){kind.dma()}
        else{(w::DMA_REGION_ID,w::DMA_BYTES)};
    // Only bus-master enable needs DMA authority; querying or disabling a
    // controller remains possible when DMA metadata is absent or invalid.
    let dma_slot=if display_hda { w::SLOT_DISPLAY_HDA_DMA } else {
        crate::device_lease::Kind::of_class(device.class).map_or(sex_pdx::SLOT_DMA_REGION,|k|k.dma_slot())
    };
    if update.needs_dma() {
        let dma=match pd.find_capability(dma_slot as u32).map(|c|c.data) {
            Some(CapabilityData::Region(g))=>g,_=>return fail,
        };
        if dma.region_id!=region_id || dma.length!=bytes || dma.peer_pd.is_some()
            || m::resolve_view(Some(&dma),m::ViewRequest {offset:0,length:dma.length,
                rights:m::QUERY_VIEW|m::READ|m::WRITE|m::DMA_ADDRESS}).is_err() {return fail;}
    }
    // Serialize Memory Decode changes against publication and require a
    // completed CPU unmap before the lease holder can turn decoding off.
    #[cfg(feature = "diagnostic-gpu-bar3-page")]
    let _epoch_guard = if pd.id == sex_pdx::nvidia_gpu::GPU_PD
        && u64::from(slot) == sex_pdx::nvidia_gpu::SLOT && clear & u64::from(w::MEMORY) != 0
    {
        let guard = NVIDIA_FLR_ATTEMPT.lock();
        if crate::gpu_bar3_page::active() { return fail; }
        Some(guard)
    } else {
        None
    };
    match crate::hal::pci::apply_command(update) {
        Ok(r)=>{
            crate::serial_println!("[pci.command.apply] pd={} slot={} before={} after={} set={} clear={} changed={}",pd.id,slot,r.before,r.after,set,clear,r.changed as u8);
            [0,r.before as u64,r.after as u64,r.changed as u64,0]
        },
        Err(error)=>[error,0,0,0,0],
    }
}

/// When the kernel restarts a service, devices it held stop DMA first: the new run
/// finds them idle, as at BOOT, and proves custody again before enabling them.
pub fn quiesce(pd:&ProtectionDomain){
    for slot in 0..1024u32 {
        let Some(CapabilityData::Pci(device))=pd.find_capability(slot).map(|c|c.data)else{continue};
        let Ok(update)=w::authorize(device.command.as_ref(),pd.id,0,w::BUS_MASTER as u64)else{continue};
        match crate::hal::pci::apply_command(update) {
            Ok(r)=>{crate::serial_println!("[pci.command.quiesce] pd={} slot={} before={} after={}",pd.id,slot,r.before,r.after);}
            Err(error)=>{crate::serial_println!("[pci.command.quiesce] pd={} slot={} error={}",pd.id,slot,error);}
        }
    }
}

/// Exact NVIDIA PF containment observation after the ordinary quiesce pass.
/// It is read-only and cannot prove reset or DMA retirement.
pub struct GpuQuiesceReceipt {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub config_command: u16,
    pub transaction_pending: bool,
    pub contained: bool,
    pub bar0: u64,
    pub bar1: u64,
    pub bar3: u64,
}

pub fn observe_gpu_quiesce(pd: &ProtectionDomain) -> Result<GpuQuiesceReceipt, &'static str> {
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT};
    use crate::pci_flr_receipt::{pcie_capability, read_flr, read_ga104_bars};
    if pd.id != GPU_PD { return Err("wrong_domain"); }
    let Some((_, _, device)) = held_device(pd, SLOT, 0, 0)
        else { return Err("missing_gpu_lease"); };
    if device.vendor_id != 0x10de
        || crate::device_lease::Kind::of_class(device.class)
            != Some(crate::device_lease::Kind::NvidiaGpu)
    { return Err("wrong_gpu_lease"); }
    let expected = u32::from(device.vendor_id) | (u32::from(device.device_id) << 16);
    let read = |offset| unsafe {
        crate::hal::pci::pci_config_read(device.bus, device.dev, device.func, offset)
    };
    let status = read_flr(expected, pcie_capability(read), read).map_err(|e| e.reason())?;
    let bars = read_ga104_bars(expected, read).map_err(|e| e.reason())?;
    let status_after = read_flr(expected, pcie_capability(read), read).map_err(|e| e.reason())?;
    if status.command != status_after.command
        || status.device_status != status_after.device_status
        || status.capability != status_after.capability
    { return Err("pci_state_changed"); }
    Ok(GpuQuiesceReceipt {
        bus: device.bus, device: device.dev, function: device.func,
        config_command: status.command,
        transaction_pending: status.transaction_pending(),
        contained: status.contained_after(status.command),
        bar0: bars.bar0, bar1: bars.bar1, bar3: bars.bar3,
    })
}

/// Read-only PCI state observation of the x17 GA104 sibling function `01:00.1` (`10de:228b`),
/// strictly bound to `01:00.0` (`10de:24dd`). Performs zero PCI config writes.
pub fn observe_gpu_sibling(pd: &ProtectionDomain) -> Result<(u8, u8, u8, crate::gpu_sibling_receipt::SiblingPciReceipt), &'static str> {
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT};
    if pd.id != GPU_PD { return Err("wrong_domain"); }
    let Some((_, _, device)) = held_device(pd, SLOT, 0, 0)
        else { return Err("missing_gpu_lease"); };
    if device.vendor_id != 0x10de
        || crate::device_lease::Kind::of_class(device.class)
            != Some(crate::device_lease::Kind::NvidiaGpu)
    { return Err("wrong_gpu_lease"); }
    let func0_id = unsafe { crate::hal::pci::pci_config_read(device.bus, device.dev, 0, 0x00) };
    let sib_func = 1u8;
    let receipt = crate::gpu_sibling_receipt::read_x17_ga104_sibling(
        device.bus,
        device.dev,
        func0_id,
        |offset| unsafe {
            crate::hal::pci::pci_config_read(device.bus, device.dev, sib_func, offset)
        },
    )
    .map_err(|e| e.reason())?;
    Ok((device.bus, device.dev, sib_func, receipt))
}

/// Where the held device's registers sit inside its leased view: the whole view,
/// or for a BAR smaller than a page, its offset and length inside that page.
/// Subsystem vendor and device (config offset 0x2c) of the exact held device.
fn subsystem(pd:&ProtectionDomain,slot:u64)->[u64;5]{
    let Some((_,_,device))=held_device(pd,slot,0,0)else{return [w::DENIED,0,0,0,0];};
    let id=unsafe{crate::hal::pci::pci_config_read(device.bus,device.dev,device.func,0x2c)};
    [0,(id&0xffff) as u64,(id>>16) as u64,0,0]
}

fn window(pd:&ProtectionDomain,slot:u64)->[u64;5]{
    let Some((_,_,device))=held_device(pd,slot,0,0)else{return [w::DENIED,0,0,0,0];};
    let Some(view)=device.bar0_view else{return [w::DENIED,0,0,0,0];};
    let (offset,length)=match device.window { (0,0)=>(0,view.length), (o,l)=>(o as u64,l as u64) };
    [0,offset,length,0,0]
}

/// The held NVIDIA GPU's BAR0, BAR1 and BAR3 bus addresses and bus/devfn: GSP-RM is
/// told them at boot (`GSP_SET_SYSTEM_INFO`). Read-only facts, no mapping.
fn nvidia_bars(pd:&ProtectionDomain,slot:u64)->[u64;5]{
    let Some((_,_,device))=held_device(pd,slot,0,0)else{return [w::DENIED,0,0,0,0];};
    if crate::device_lease::Kind::of_class(device.class)!=Some(crate::device_lease::Kind::NvidiaGpu)||device.vendor_id!=0x10de{return [w::DENIED,0,0,0,0];}
    let bar=|n:u8|->u64{
        let at=0x10+4*n;
        let lo=unsafe{crate::hal::pci::pci_config_read(device.bus,device.dev,device.func,at)};
        if lo&1!=0{return 0;}
        let hi=if (lo>>1)&3==2{unsafe{crate::hal::pci::pci_config_read(device.bus,device.dev,device.func,at+4)}}else{0};
        (hi as u64)<<32|(lo&!0xf) as u64
    };
    // GA10x: BAR0 32-bit registers, BAR1 64-bit framebuffer (config 0x14), BAR3 64-bit
    // instance memory (config 0x1c).
    [0,bar(0),bar(1),bar(3),(device.bus as u64)<<8|(device.dev as u64)<<3|device.func as u64]
}
