// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in BOOT capture adapter for the 4-page GA104 BAR0 supervisor UC window.
//!
//! Enabled only when `feature = "diagnostic-gpu-bar0-boot-window"` is explicitly
//! passed to `sex-kernel`. Runs during `BootPhase::RegistryBuild`, verifies exact
//! x17 `01:00.0 = 10de:24dd` identity and 16 MiB-aligned BAR0, reads `IA32_PAT`
//! (`MSR 0x277`), checks PAT entry 3 == UC before mapping, maps only the four
//! 4 KiB pages read-only via fallible `boot_memory::try_kernel_mmio_readonly`
//! (leaving any partial mappings reserved without sealing), verifies every PTE via
//! `BootBar0Window::seal_verified` + `memory::manager::read_pte_flags`, and
//! re-reads function-0 PCI ID and BAR0 after mapping to reject unstable capture.
//!
//! Performs **zero** GPU MMIO reads, triggers **no** FLR, and does **not**
//! clear `GPU_QUARANTINED`.

use core::sync::atomic::Ordering;
use spin::Mutex;
use x86_64::{registers::model_specific::Msr, VirtAddr};

use crate::gpu_bar0_window::{
    plan_boot_bar0_pages, verify_pat_entry3_uc, Bar0WindowError, BootBar0Window,
    RuntimeBar0Observation, RuntimePciGuard, IA32_PAT_MSR, PAGE_BYTES,
};
use crate::hal::pci::PciDevice;
use crate::ipc::BootPhase;

static BOOT_BAR0_WINDOW: Mutex<Option<BootBar0Window>> = Mutex::new(None);

#[cfg(feature = "diagnostic-gpu-bar0-boot-window")]
fn capture_inner(
    dev: &PciDevice,
    mapped_pages: &mut usize,
) -> Result<(BootBar0Window, u64, [u64; 4], [u64; 4]), &'static str> {
    if crate::ipc::BOOT_PHASE.load(Ordering::Acquire) != BootPhase::RegistryBuild as u8 {
        return Err("not_in_registry_build");
    }
    if BOOT_BAR0_WINDOW.lock().is_some() {
        return Err("already_sealed");
    }
    let bdf = (u16::from(dev.bus) << 8) | (u16::from(dev.dev) << 3) | u16::from(dev.func);
    let pci_id = dev.read_u32(0x00);
    let bar0_raw = dev.read_u32(0x10);
    if bar0_raw == u32::MAX || (bar0_raw & 0x7) != 0 {
        return Err("invalid_bar0_raw");
    }
    let boot_bar0 = u64::from(bar0_raw & !0xf);
    let plan = plan_boot_bar0_pages(bdf, pci_id, boot_bar0).map_err(|e| e.reason())?;

    let ia32_pat = unsafe { Msr::new(IA32_PAT_MSR).read() };
    verify_pat_entry3_uc(ia32_pat).map_err(|e| e.reason())?;

    let mut supervisor_vas = [0u64; 4];
    for (i, &pa) in plan.physical_pages.iter().enumerate() {
        supervisor_vas[i] = crate::boot_memory::try_kernel_mmio_readonly(pa, PAGE_BYTES)?;
        *mapped_pages = i + 1;
    }

    let window = BootBar0Window::seal_verified(plan, supervisor_vas, ia32_pat, |va| {
        crate::memory::manager::read_pte_flags(VirtAddr::new(va))
    })
    .map_err(|e| e.reason())?;

    // Re-read function-0 PCI ID and BAR0 after mapping & PTE checks; reject unstable capture.
    let pci_id_after = dev.read_u32(0x00);
    let bar0_raw_after = dev.read_u32(0x10);
    if pci_id_after != pci_id || bar0_raw_after != bar0_raw {
        return Err("pci_changed_during_capture");
    }

    let mut slot = BOOT_BAR0_WINDOW.lock();
    if slot.is_some() {
        return Err("already_sealed");
    }
    *slot = Some(window);
    Ok((window, ia32_pat, plan.physical_pages, supervisor_vas))
}

/// Opt-in BOOT capture hook called during `devmgr` when `Lease::NvidiaGpu` succeeds.
/// Logs an explicit receipt on both success and failure; never reads GPU MMIO.
#[cfg(feature = "diagnostic-gpu-bar0-boot-window")]
pub(crate) fn capture_x17_boot_bar0_window(dev: &PciDevice) {
    let mut mapped_pages = 0usize;
    match capture_inner(dev, &mut mapped_pages) {
        Ok((_window, ia32_pat, pages, vas)) => {
            let pat3 = ((ia32_pat >> 24) & 0xff) as u8;
            crate::serial_println!(
                "[boot.gpu.bar0_window] ok=1 bdf={:02x}:{:02x}.{} id={:#010x} bar0={:#x} ia32_pat={:#018x} pat3={:#04x} pages=[{:#x},{:#x},{:#x},{:#x}] vas=[{:#x},{:#x},{:#x},{:#x}] mmio_read=0 flr=0 quarantine_changed=0",
                dev.bus, dev.dev, dev.func,
                u32::from(dev.vendor_id) | (u32::from(dev.device_id) << 16),
                pages[0], ia32_pat, pat3,
                pages[0], pages[1], pages[2], pages[3],
                vas[0], vas[1], vas[2], vas[3],
            );
        }
        Err(reason) => {
            crate::serial_println!(
                "[boot.gpu.bar0_window] ok=0 bdf={:02x}:{:02x}.{} mapped={} sealed=0 reason={} mmio_read=0 flr=0 quarantine_changed=0",
                dev.bus, dev.dev, dev.func, mapped_pages, reason,
            );
        }
    }
}

#[allow(dead_code)]
fn find_pci_cap_readonly(
    target_id: u8,
    read: &mut impl FnMut(u8) -> u32,
) -> Result<Option<u8>, Bar0WindowError> {
    let status = read(0x04);
    if status == u32::MAX {
        return Err(Bar0WindowError::PciConfigUnavailable);
    }
    if status & (1 << 20) == 0 {
        return Ok(None);
    }
    let ptr = read(0x34);
    if ptr == u32::MAX {
        return Err(Bar0WindowError::PciConfigUnavailable);
    }
    let mut at = (ptr as u8) & !3;
    let mut seen = 0u64;
    while at != 0 {
        if at < 0x40 || seen & (1u64 << (at / 4)) != 0 {
            return Err(Bar0WindowError::PciConfigUnavailable);
        }
        seen |= 1u64 << (at / 4);
        let header = read(at);
        if header == u32::MAX {
            return Err(Bar0WindowError::PciConfigUnavailable);
        }
        if (header as u8) == target_id {
            if at.checked_add(8).is_none() {
                return Err(Bar0WindowError::PciConfigUnavailable);
            }
            return Ok(Some(at));
        }
        at = ((header >> 8) as u8) & !3;
    }
    Ok(None)
}

#[allow(dead_code)]
pub(crate) fn read_fn0_runtime_guard(bus: u8, dev: u8, func: u8) -> Result<RuntimePciGuard, Bar0WindowError> {
    let mut read = |offset: u8| unsafe { crate::hal::pci::pci_config_read(bus, dev, func, offset) };
    let pci_id = read(0x00);
    let cmd_status = read(0x04);
    let bar0_raw = read(0x10);
    if pci_id == u32::MAX || cmd_status == u32::MAX || bar0_raw == u32::MAX {
        return Err(Bar0WindowError::PciConfigUnavailable);
    }
    if (bar0_raw & 0x7) != 0 {
        return Err(Bar0WindowError::InvalidBootBar0(u64::from(bar0_raw)));
    }
    let pcie_cap = find_pci_cap_readonly(0x10, &mut read)?
        .ok_or(Bar0WindowError::PcieCapabilityUnavailable)?;
    let devctl_devsta = read(pcie_cap + 8);
    if devctl_devsta == u32::MAX {
        return Err(Bar0WindowError::PcieCapabilityUnavailable);
    }
    let devsta = (devctl_devsta >> 16) as u16;
    let transactions_pending = (devsta & (1 << 5)) != 0;

    let pmcsr = match find_pci_cap_readonly(0x01, &mut read)? {
        Some(pm_cap) => {
            let word = read(pm_cap + 4);
            if word == u32::MAX {
                None
            } else {
                Some(word as u16)
            }
        }
        None => None,
    };

    let bdf = (u16::from(bus) << 8) | (u16::from(dev) << 3) | u16::from(func);
    Ok(RuntimePciGuard {
        bdf,
        pci_id,
        current_bar0: u64::from(bar0_raw & !0xf),
        config_command: cmd_status as u16,
        transactions_pending,
        pmcsr,
    })
}

/// Strictly read-only runtime BAR0 postflight observation using the sealed
/// BOOT-time 4-page supervisor UC window.
///
/// **Uninvoked until reviewed and authorized.**
/// **Placement constraint:** **Never** invoke this on the mandatory
/// `service_restart::poll_one` crash-containment path before
/// `GPU_QUARANTINED.store(true, ...)`. PCI config showing D0, Memory decode
/// ON, Bus Master OFF, and TRPND clear does not bound MMIO completion time on
/// a wedged GPU; a stalled BAR0 read there would block the quarantine store
/// and halt containment. Mandatory containment must set and log quarantine
/// first; this observer may only be invoked afterward from a separate,
/// explicit, opt-in one-shot diagnostic path on a known-responsive device,
/// and its receipt must always report `reset_verified=0 quarantine_changed=0`.
///
/// Performs **zero** BAR0 MMIO reads if:
/// - the BOOT window was never sealed,
/// - any of the 4 supervisor PTEs fails live UC/supervisor/NX/PA verification,
/// - current CPU `IA32_PAT` entry 3 is not UC (`0x00`), or
/// - function-0 PCI identity, BAR0, Command (MEM=1, BM=0), PCIe TRPND=0, or
///   PCI PM D0 gate is unavailable or fails.
#[allow(dead_code)]
pub(crate) fn observe_runtime_bar0_after_containment(
    bus: u8,
    dev: u8,
    func: u8,
) -> Result<RuntimeBar0Observation, &'static str> {
    let window = (*BOOT_BAR0_WINDOW.lock()).ok_or("boot_window_unsealed")?;
    window
        .verify_ptes(|va| crate::memory::manager::read_pte_flags(VirtAddr::new(va)))
        .map_err(|e| e.reason())?;
    let ia32_pat = unsafe { Msr::new(IA32_PAT_MSR).read() };
    let before = read_fn0_runtime_guard(bus, dev, func).map_err(|e| e.reason())?;
    window
        .sample_runtime_guarded(
            ia32_pat,
            before,
            |va| unsafe { core::ptr::read_volatile(va as *const u32) },
            || read_fn0_runtime_guard(bus, dev, func),
        )
        .map_err(|e| e.reason())
}
