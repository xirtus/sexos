// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in BOOT capture adapter for the 4-page GA104 BAR0 supervisor UC window.
//!
//! Enabled only when `feature = "diagnostic-gpu-bar0-boot-window"` is explicitly
//! passed to `sex-kernel`. Runs during `BootPhase::RegistryBuild`, verifies exact
//! x17 `01:00.0 = 10de:24dd` identity and 16 MiB-aligned BAR0, reads `IA32_PAT`
//! (`MSR 0x277`), checks PAT entry 3 == UC before mapping, maps only the four
//! 4 KiB pages via fallible `boot_memory::try_kernel_mmio` (leaving any partial
//! mappings reserved without sealing), verifies every PTE via
//! `BootBar0Window::seal_verified` + `memory::manager::read_pte_flags`, and
//! re-reads function-0 PCI ID and BAR0 after mapping to reject unstable capture.
//!
//! Performs **zero** GPU MMIO reads, triggers **no** FLR, and does **not**
//! clear `GPU_QUARANTINED`.

use core::sync::atomic::Ordering;
use spin::Mutex;
use x86_64::{registers::model_specific::Msr, VirtAddr};

use crate::gpu_bar0_window::{
    plan_boot_bar0_pages, verify_pat_entry3_uc, BootBar0Window, IA32_PAT_MSR, PAGE_BYTES,
};
use crate::hal::pci::PciDevice;
use crate::ipc::BootPhase;

static BOOT_BAR0_WINDOW: Mutex<Option<BootBar0Window>> = Mutex::new(None);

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
        supervisor_vas[i] = crate::boot_memory::try_kernel_mmio(pa, PAGE_BYTES)?;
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
