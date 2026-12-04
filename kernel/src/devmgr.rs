use crate::hal::{HAL, HardwareAbstractionLayer};
use crate::serial_println;
use crate::ipc::DOMAIN_REGISTRY;
use crate::capability::{CapabilityData, PciCapData, InterruptCapData, ProtectionDomain};
use sex_hwdb::manifest::Lease;

// Which device goes to which service is data: the driver manifests in
// `sex_hwdb::manifest`. This file only builds leases of each kind.

pub fn init(sexdrive_pd_id: u32, sexdisplay_pd_id: u32, sexusb_pd_id: u32, sexnet_pd_id: u32, sexbell_pd_id: u32, sexinput_pd_id: u32, sexgpu_pd_id: u32) {
    serial_println!("DevMgr: Starting hardware discovery...");

    let mut devices = HAL.enumerate_pci();
    // Drives behind Intel VMD (RST "RAID On") join the list as ordinary devices.
    crate::vmd::expand(&mut devices);
    serial_println!("DevMgr: Enumerated {} PCI devices.", devices.len());
    // Link power states before any driver touches its device.
    crate::pci_power::boot(&devices);

    let mut census = sex_hwdb::Census::default();
    for dev in &devices { census_line(&mut census, dev); }
    serial_println!("[hw.census] devices={} working={} in_progress={} planned={} unsupported={} warnings={}",
        census.devices, census.working, census.in_progress, census.planned, census.unsupported, census.warnings);

    // Thunderbolt/USB4 and dock ports that take devices after BOOT.
    crate::hotplug::init(&devices);
    let behind_vmd = devices.iter().any(|d| sex_hwdb::is_vmd(id(d)));
    let services = Services { drive: sexdrive_pd_id, display: sexdisplay_pd_id, usb: sexusb_pd_id, net: sexnet_pd_id, bell: sexbell_pd_id, input: sexinput_pd_id, gpu: sexgpu_pd_id,
        // Saddle is optional: BOOT spawned it at its fixed id only when its module is present.
        saddle: sex_pdx::pci_command::SADDLE_PD };
    let mut held = [0u8; sex_hwdb::manifest::ALL.len()];
    let mut nvme = 0u32;
    let safe = crate::safe_start();
    if safe { serial_println!("[kernel.safe_start] skipped=dgpu_power_off,iommu,msi,wifi,sound,touchpad,intel_display"); }
    for dev in devices {
        // A service this boot did not start passes its devices on (the NVIDIA GPU to
        // Display) instead of leaving them unleased.
        let Some((manifest, entry)) = sex_hwdb::manifest::claim_present(id(&dev), |s| s != sex_hwdb::Service::Gpu || services.gpu != 0) else { continue };
        let index = sex_hwdb::manifest::ALL.iter().position(|m| m.service == manifest.service).unwrap_or(0);
        if entry.lease == Lease::Nvme { nvme += 1; }
        let owner = services.owner(manifest.service);
        let Some(pd) = DOMAIN_REGISTRY.get(owner).filter(|_| owner != 0) else {
            serial_println!("[devmgr.lease.skip] {:02x}:{:02x}.{} {:04x}:{:04x} service={} reason=service_absent",
                dev.bus, dev.dev, dev.func, dev.vendor_id, dev.device_id, manifest.service.name());
            continue;
        };
        if manifest.max_devices != 0 && held[index] >= manifest.max_devices {
            serial_println!("[devmgr.lease.skip] {:02x}:{:02x}.{} {:04x}:{:04x} service={} reason=manifest_limit max={}",
                dev.bus, dev.dev, dev.func, dev.vendor_id, dev.device_id, manifest.service.name(), manifest.max_devices);
            continue;
        }
        // The first device keeps the slot its driver always read; later ones of the same
        // service take the next free extra slot, so none ever replaces another.
        let slot = if entry.slot == 0 { 0 }
            else if pd.find_capability(entry.slot as u32).is_none() { entry.slot }
            else {
                let base = sex_pdx::device::EXTRA_SLOT_BASE;
                match (base..base + sex_pdx::device::EXTRA_SLOTS).find(|s| pd.find_capability(*s as u32).is_none()) {
                    Some(s) => s,
                    None => {
                        serial_println!("[devmgr.lease.skip] {:02x}:{:02x}.{} service={} reason=no_free_slot", dev.bus, dev.dev, dev.func, manifest.service.name());
                        continue;
                    }
                }
            };
        let first = slot == entry.slot;
        // Safe start: nothing that is new on real hardware and not needed to reach the
        // desktop and the disk. The firmware framebuffer still shows the picture.
        if safe && matches!(entry.lease, Lease::Wifi | Lease::Hda | Lease::SerialIo | Lease::IntelDisplay) {
            serial_println!("[devmgr.lease.skip] {:02x}:{:02x}.{} {:04x}:{:04x} service={} reason=safe_start",
                dev.bus, dev.dev, dev.func, dev.vendor_id, dev.device_id, manifest.service.name());
            continue;
        }
        let leased = match entry.lease {
            Lease::Nvme => nvme_lease(&dev, pd, slot),
            Lease::Xhci => xhci_lease(&dev, pd, slot),
            Lease::Nic => nic_lease(&dev, pd, slot),
            // HDMI/DisplayPort-only audio on a graphics card plays nothing from the
            // speakers; it must not take the sound slot.
            Lease::Hda if crate::device_lease::display_audio(&dev) => {
                let staged = crate::device_lease::staged_display_audio(&dev);
                serial_println!("[kernel.cap.class.{}] kind=Hda reason=display_audio_stage vendor={:04x} device={:04x}",
                    if staged { "probe" } else { "skip" }, dev.vendor_id, dev.device_id);
                if dev.vendor_id == 0x10de && dev.func == 1 {
                    let gpu_id = unsafe { crate::hal::pci::pci_config_read(dev.bus, dev.dev, 0, 0x00) };
                    match crate::gpu_sibling_receipt::read_x17_ga104_sibling(dev.bus, dev.dev, gpu_id, |off| dev.read_u32(off)) {
                        Ok(sr) => {
                            serial_println!(
                                "[devmgr.gpu_sibling] boot_epoch=1 gpu_bdf={:02x}:{:02x}.0 gpu_id={:#010x} bdf={:02x}:{:02x}.{} id={:#010x} command={:#06x} mem={} bm={} pm={:?} pcie_cap={:?} pending={:?} bar0={:#x} leased=0",
                                dev.bus, dev.dev, gpu_id, dev.bus, dev.dev, dev.func,
                                sr.pci_id, sr.command, sr.mem_decode as u8, sr.bus_master as u8,
                                sr.pm, sr.pcie_cap, sr.transactions_pending, sr.bar0,
                            );
                        }
                        Err(err) => {
                            serial_println!(
                                "[devmgr.gpu_sibling] boot_epoch=1 gpu_bdf={:02x}:{:02x}.0 gpu_id={:#010x} bdf={:02x}:{:02x}.{} unavailable={} leased=0",
                                dev.bus, dev.dev, gpu_id, dev.bus, dev.dev, dev.func, err.reason(),
                            );
                        }
                    }
                }
                if staged {
                    // The display codec gets a physically distinct pool; the laptop
                    // controller retains the ordinary HDA pool at SLOT_DMA_REGION.
                    let ok = class_lease(&dev, crate::device_lease::Kind::Hda, pd, slot, false);
                    if ok { crate::boot_memory::display_hda_dma(pd.id); }
                    ok
                } else { false }
            }
            Lease::Hda => class_lease(&dev, crate::device_lease::Kind::Hda, pd, slot, first),
            Lease::Ahci => class_lease(&dev, crate::device_lease::Kind::Ahci, pd, slot, first),
            Lease::Wifi => class_lease(&dev, crate::device_lease::Kind::Wifi, pd, slot, first),
            Lease::SerialIo => class_lease(&dev, crate::device_lease::Kind::SerialIo, pd, slot, first),
            Lease::Thunderbolt => class_lease(&dev, crate::device_lease::Kind::Thunderbolt, pd, slot, first),
            Lease::NvidiaGpu => {
                let ok = class_lease(&dev, crate::device_lease::Kind::NvidiaGpu, pd, slot, first);
                #[cfg(all(target_arch = "x86_64", feature = "diagnostic-gpu-bar0-boot-window"))]
                if ok {
                    crate::gpu_bar0_boot_adapter::capture_x17_boot_bar0_window(&dev);
                }
                ok
            }
            Lease::Generic => class_lease(&dev, crate::device_lease::Kind::Generic, pd, slot, first),
            Lease::Virtio => virtio(&dev, pd, slot, first),
            Lease::Display => display_lease(&dev, pd),
            Lease::IntelDisplay => display_registers_lease(&dev, pd, slot, 0, sex_pdx::display_frames::INTEL_REGISTERS),
            Lease::AmdDisplay => display_registers_lease(&dev, pd, slot, sex_pdx::display_frames::AMD_REGISTER_BAR, sex_pdx::display_frames::AMD_REGISTERS),
        };
        if !leased { continue; }
        held[index] += 1;
        serial_println!("[devmgr.lease] {:02x}:{:02x}.{} {:04x}:{:04x} service={} pd={} slot={} kind={:?} nth={}",
            dev.bus, dev.dev, dev.func, dev.vendor_id, dev.device_id, manifest.service.name(), owner, slot, entry.lease, held[index]);
        if slot != 0 { crate::device_irq::record(owner, slot, &dev, if safe { 0 } else { manifest.vectors }); }
    }
    for &(service, lines) in sex_hwdb::manifest::LINES {
        let index = sex_hwdb::manifest::ALL.iter().position(|m| m.service == service).unwrap_or(0);
        if held[index] != 0 { crate::device_irq::reserve_lines(services.owner(service), lines); }
    }
    let held_by = |s: sex_hwdb::Service| sex_hwdb::manifest::ALL.iter().position(|m| m.service == s).map_or(0, |i| held[i]);
    {
        use sex_hwdb::Service::*;
        serial_println!("[devmgr.manifest] services={} drive={} usb={} net={} bell={} display={} input={} gpu={} saddle={}",
            sex_hwdb::manifest::ALL.len(), held_by(Drive), held_by(Usb), held_by(Net), held_by(Bell), held_by(Display), held_by(Input), held_by(Gpu), held_by(Saddle));
    }

    if nvme == 0 {
        serial_println!("[kernel.pci.nvme.absent] behind_vmd={}", behind_vmd as u8);
    }
    serial_println!("DevMgr: Hardware discovery complete.");
}

fn id(dev: &crate::hal::pci::PciDevice) -> sex_hwdb::Id {
    sex_hwdb::Id { vendor: dev.vendor_id, device: dev.device_id, class: dev.class_id, subclass: dev.subclass_id, prog_if: dev.prog_if }
}

/// The domains BOOT started for each driver service.
struct Services { drive: u32, display: u32, usb: u32, net: u32, bell: u32, input: u32, gpu: u32, saddle: u32 }
impl Services {
    fn owner(&self, service: sex_hwdb::Service) -> u32 {
        use sex_hwdb::Service::*;
        match service {
            Drive => self.drive,
            // Older boot graphs ran the xHCI probe inside the drive service.
            Usb => if self.usb != 0 { self.usb } else { self.drive },
            Net => self.net,
            Bell => self.bell,
            Display => self.display,
            Input => self.input,
            Gpu => self.gpu,
            Saddle => self.saddle,
            _ => 0,
        }
    }
}

/// NVMe: BAR0 view; firmware may leave the controller cold with DMA off, so BOOT
/// turns memory space and bus mastering on (the status half is write-one-to-clear).
fn nvme_lease(dev: &crate::hal::pci::PciDevice, pd: &ProtectionDomain, slot: u64) -> bool {
    serial_println!("[kernel.pci.nvme.found] {:02x}:{:02x}.{} vendor={:04x} device={:04x} behind_vmd={}", dev.bus, dev.dev, dev.func, dev.vendor_id, dev.device_id, (dev.ecam != 0) as u8);
    dev.write_u32(0x04, (dev.read_u32(0x04) & 0xFFFF) | 0x0006);
    pd.grant_capability(slot, CapabilityData::Pci(PciCapData {
        bus: dev.bus, dev: dev.dev, func: dev.func, vendor_id: dev.vendor_id, device_id: dev.device_id,
        bar0_view: Some(crate::boot_memory::pci_bar0(pd, dev, slot)),
        command: None,
        virtio: None, class: 0, window: (0, 0),
    }));
    serial_println!("[kernel.cap.nvme_bar.grant] pd={} slot={}", pd.id, slot);
    true
}

/// xHCIs leased to SexUSB at BOOT (its DMA grant grows by 1 MiB for each extra one).
static XHCI_LEASES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub fn xhci_leases() -> u32 { XHCI_LEASES.load(core::sync::atomic::Ordering::Relaxed) }

fn xhci_lease(dev: &crate::hal::pci::PciDevice, pd: &ProtectionDomain, slot: u64) -> bool {
    let irq_line = (dev.read_u32(0x3C) & 0xFF) as u8;
    // Firmware may leave a controller it does not boot from (Tiger Lake's Type-C xHCI)
    // in D3hot or with memory decoding off; its registers then read all ones.
    let woke = crate::device_lease::wake_d0(dev);
    let command = dev.read_u32(0x04);
    dev.write_u32(0x04, (command & 0xFFFF) | 0x0006);
    serial_println!("[kernel.pci.xhci.power] {:02x}:{:02x}.{} woke_d0={} command={:#06x}", dev.bus, dev.dev, dev.func, woke as u8, command & 0xFFFF);
    serial_println!("DevMgr: Discovered USB XHCI ({:02x}:{:02x}.{}) vendor={:04x} device={:04x} bar0={:#x} irq_line={:#x}",
        dev.bus, dev.dev, dev.func, dev.vendor_id, dev.device_id, dev.get_bar(0), irq_line);
    // Strict lease boundary: one xHCI PCI capability per driver slot.
    pd.grant_capability(slot, CapabilityData::Pci(PciCapData {
        bus: dev.bus, dev: dev.dev, func: dev.func, vendor_id: dev.vendor_id, device_id: dev.device_id,
        bar0_view: Some(crate::boot_memory::pci_bar0(pd, dev, slot)),
        command: None,
        virtio: None, class: 0, window: (0, 0),
    }));
    pd.grant(CapabilityData::Interrupt(InterruptCapData { irq: irq_line }));
    XHCI_LEASES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    serial_println!("DevMgr: Leased XHCI to pd={} slot={}", pd.id, slot);
    true
}

/// Wired Ethernet: only parts whose register layout the driver ABI knows.
fn nic_lease(dev: &crate::hal::pci::PciDevice, pd: &ProtectionDomain, slot: u64) -> bool {
    serial_println!("[kernel.pci.nic.found] {:02x}:{:02x}.{} vendor={:04x} device={:04x}", dev.bus, dev.dev, dev.func, dev.vendor_id, dev.device_id);
    let Some((view, window)) = crate::boot_memory::nic_lease(pd, dev, slot) else {
        serial_println!("[kernel.cap.nic.skip] reason=unsupported_or_invalid_bar vendor={:04x} device={:04x}", dev.vendor_id, dev.device_id);
        return false;
    };
    pd.grant_capability(slot, CapabilityData::Pci(PciCapData {
        bus: dev.bus, dev: dev.dev, func: dev.func, vendor_id: dev.vendor_id, device_id: dev.device_id,
        bar0_view: Some(view),
        command: Some(crate::boot_memory::nic_command(pd, dev, slot, view)),
        virtio: None, class: 0, window,
    }));
    serial_println!("[kernel.cap.nic.grant] pd={} slot={} vendor={:04x} device={:04x} model={:?}", pd.id, slot,
        dev.vendor_id, dev.device_id, crate::nic_boot::model(dev.vendor_id, dev.device_id));
    true
}

/// Display controllers: identity only; the picture still comes from firmware.
fn display_lease(dev: &crate::hal::pci::PciDevice, pd: &ProtectionDomain) -> bool {
    serial_println!("DevMgr: Assigning GPU ({:02x}:{:02x}.{}) to sexdisplay", dev.bus, dev.dev, dev.func);
    pd.grant(CapabilityData::Pci(PciCapData {
        bus: dev.bus, dev: dev.dev, func: dev.func, vendor_id: dev.vendor_id, device_id: dev.device_id,
        bar0_view: None,
        command: None,
        virtio: None, class: 0, window: (0, 0),
    }));
    true
}

/// Intel or AMD display engine: a read/write view of its display registers so
/// Display can read what firmware lit and talk to the panel over AUX. No command
/// grant (firmware left memory decode on) and no DMA pool.
fn display_registers_lease(dev: &crate::hal::pci::PciDevice, pd: &ProtectionDomain, slot: u64, bar: u8, length: u64) -> bool {
    let Some(view) = crate::boot_memory::display_register_bar(pd, dev, slot, bar, length) else {
        serial_println!("[kernel.cap.display.skip] vendor={:04x} device={:04x} reason=bar{}", dev.vendor_id, dev.device_id, bar); return false;
    };
    pd.grant_capability(slot, CapabilityData::Pci(PciCapData {
        bus: dev.bus, dev: dev.dev, func: dev.func, vendor_id: dev.vendor_id, device_id: dev.device_id,
        bar0_view: Some(view), command: None, virtio: None, class: 0x03_00_00 | dev.prog_if as u32, window: (0, view.length as u32),
    }));
    serial_println!("[kernel.cap.display.grant] pd={} slot={} vendor={:04x} device={:04x} bar={} bytes={}", pd.id, slot, dev.vendor_id, dev.device_id, bar, view.length);
    if dev.vendor_id == 0x8086 { crate::boot_memory::intel_scanout(pd, dev); }
    true
}

/// One line per device naming it, the service that owns its kind, and how far that
/// support goes, so a first boot on new hardware says what works. Description only:
/// leases are decided below, never by the table.
pub(crate) fn census_line(census: &mut sex_hwdb::Census, dev: &crate::hal::pci::PciDevice) {
    let id = sex_hwdb::Id { vendor: dev.vendor_id, device: dev.device_id, class: dev.class_id, subclass: dev.subclass_id, prog_if: dev.prog_if };
    let d = census.add(id);
    let model = if d.model.is_empty() { sex_hwdb::class_name(id.class, id.subclass, id.prog_if) } else { d.model };
    serial_println!("[hw.device] {:02x}:{:02x}.{} {:04x}:{:04x} class={:02x}{:02x}{:02x} {} {} service={} support={}",
        dev.bus, dev.dev, dev.func, dev.vendor_id, dev.device_id, dev.class_id, dev.subclass_id, dev.prog_if,
        sex_hwdb::vendor_name(id.vendor), model, d.service.name(), d.support.name());
    if let Some(text) = sex_hwdb::advice(id) {
        serial_println!("[hw.warning] {:02x}:{:02x}.{} {}", dev.bus, dev.dev, dev.func, text);
    }
}

/// Modern virtio PCI: the one BAR holding all four register blocks.
fn virtio(dev: &crate::hal::pci::PciDevice, pd: &ProtectionDomain, slot: u64, first: bool) -> bool {
    serial_println!("[kernel.pci.virtio.found] {:02x}:{:02x}.{} product={:#06x}", dev.bus, dev.dev, dev.func, dev.device_id);
    let Some((bar, layout)) = crate::virtio_boot::layout(dev) else {
        serial_println!("[kernel.cap.virtio.skip] product={:#06x} reason=no_modern_layout", dev.device_id); return false;
    };
    let Some(view) = crate::boot_memory::virtio_bar(pd, dev, slot, bar, &layout) else {
        serial_println!("[kernel.cap.virtio.skip] product={:#06x} reason=invalid_bar bar={}", dev.device_id, bar); return false;
    };
    let command = crate::boot_memory::virtio_command(pd, dev, slot, view, &layout);
    pd.grant_capability(slot, CapabilityData::Pci(PciCapData {
        bus: dev.bus, dev: dev.dev, func: dev.func, vendor_id: dev.vendor_id, device_id: dev.device_id,
        bar0_view: Some(view), command: Some(command), virtio: Some(layout), class: 0, window: (0, 0),
    }));
    // One DMA pool per service: a second device shares the first one's.
    // sexnet already holds its 256 KiB DMA pool from `boot_memory::init`.
    if first && dev.device_id != sex_pdx::virtio::NET { crate::boot_memory::virtio_dma(pd.id); }
    serial_println!("[kernel.cap.virtio.grant] pd={} slot={} product={:#06x} bar={} common={:#x} notify={:#x} isr={:#x} device={:#x} multiplier={}",
        pd.id, slot, dev.device_id, bar, layout.common.offset, layout.notify.offset, layout.isr.offset, layout.device.offset, layout.notify_multiplier);
    true
}

/// HD Audio goes to the Bell service, AHCI to the drive service, Intel Wi-Fi to
/// the network service: one BAR view, memory and bus-master command bits, and
/// (for the first device) a DMA pool.
fn class_lease(dev: &crate::hal::pci::PciDevice, kind: crate::device_lease::Kind, pd: &ProtectionDomain, slot: u64, first: bool) -> bool {
    serial_println!("[kernel.pci.class.found] {:02x}:{:02x}.{} kind={:?} vendor={:04x} device={:04x}",
        dev.bus, dev.dev, dev.func, kind, dev.vendor_id, dev.device_id);
    // Firmware may leave a part it does not use in D3hot (its BARs or registers read invalid/all ones).
    if matches!(
        kind,
        crate::device_lease::Kind::SerialIo
            | crate::device_lease::Kind::Wifi
            | crate::device_lease::Kind::NvidiaGpu
            | crate::device_lease::Kind::Hda
    ) && crate::device_lease::wake_d0(dev)
    {
        crate::hal::acpi::stall_us(10_000);
        serial_println!("[kernel.pci.class.d0] {:02x}:{:02x}.{} kind={:?}", dev.bus, dev.dev, dev.func, kind);
    }
    // Firmware may also leave a Serial IO controller it does not use unassigned.
    if kind == crate::device_lease::Kind::SerialIo { let _ = dev.assign_boot_bar64(kind.bar()); }
    let Some((view, window)) = crate::boot_memory::class_bar(pd, dev, slot, kind) else {
        let bar = kind.bar();
        let at = 0x10 + bar * 4;
        let bar_lo = dev.read_u32(at);
        let bar_hi = if ((bar_lo >> 1) & 3) == 2 && bar < 5 { dev.read_u32(at + 4) } else { 0 };
        let cmd = dev.read_u32(0x04) & 0xffff;
        let pmcsr = crate::device_lease::pmcsr(dev).unwrap_or(0xffff);
        serial_println!("[kernel.cap.class.skip] {:02x}:{:02x}.{} kind={:?} reason=invalid_bar bar={} bar_lo={:#010x} bar_hi={:#010x} cmd={:#06x} pmcsr={:#06x}",
            dev.bus, dev.dev, dev.func, kind, bar, bar_lo, bar_hi, cmd, pmcsr);
        return false;
    };
    if kind == crate::device_lease::Kind::Thunderbolt {
        let ready = crate::device_lease::force_power(dev);
        serial_println!("[kernel.pci.tb.force_power] {:02x}:{:02x}.{} fw_ready={}", dev.bus, dev.dev, dev.func, ready >> 31);
    }
    let command = crate::boot_memory::class_command(pd, dev, slot, view, kind);
    pd.grant_capability(slot, CapabilityData::Pci(PciCapData {
        bus: dev.bus, dev: dev.dev, func: dev.func, vendor_id: dev.vendor_id, device_id: dev.device_id,
        bar0_view: Some(view), command: Some(command), virtio: None, class: kind.class(dev), window,
    }));
    #[cfg(feature = "diagnostic-gpu-bar3-page")]
    if kind == crate::device_lease::Kind::NvidiaGpu {
        crate::gpu_bar3_page::reserve(pd, slot, dev);
    }
    if first { crate::boot_memory::class_dma(pd.id, kind); }
    if first && kind == crate::device_lease::Kind::Hda { crate::boot_memory::hda_dsp(pd, dev, view.length); }
    serial_println!("[kernel.cap.class.grant] pd={} slot={} kind={:?} bytes={}", pd.id, slot, kind, view.length);
    true
}
