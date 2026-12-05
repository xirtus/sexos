// SPDX-License-Identifier: GPL-3.0-only
//! BOOT policy for controllers leased by PCI class rather than by product id:
//! Intel High Definition Audio (to the Bell service), AHCI SATA (to the drive
//! service), Intel Wi-Fi (to the network service) and NVIDIA GPUs (to sexgpu-nv, when the
//! boot entry starts it). Like the NIC and virtio leases, a driver sees only one BAR view, the
//! command bits BOOT granted, and its own DMA pool; it never names an address.
use crate::hal::pci::PciDevice;

pub use sex_pdx::lease_kind::Kind;
const _:()=assert!(sex_pdx::lease_kind::GENERIC_REGISTERS_END==sex_hwdb::manifest::GENERIC_REGISTERS_END);
/// Integrated Thunderbolt (Ice Lake and later): the controller's firmware runs only
/// while "force power" is raised in its vendor config word VS_CAP_22 (0xfc), with
/// Linux's DMA delay 0x22; it then sets FW_READY in VS_CAP_9 and the driver sees
/// the firmware status in BAR0. Drivers never see config space, so BOOT raises it.
pub fn force_power(dev: &PciDevice) -> u32 {
    let word = dev.read_u32(0xfc);
    dev.write_u32(0xfc, (word & 0x00ff_ffff) | 0x22 << 24 | 1 << 1);
    dev.read_u32(0xc8)
}

fn pm_cap(dev: &PciDevice) -> Option<u8> { capability(dev, 0x01) }

/// The config-space offset of the standard capability `cap_id`, if listed.
fn capability(dev: &PciDevice, cap_id: u32) -> Option<u8> {
    if dev.read_u32(0x04) >> 16 & 0x10 == 0 { return None; }
    let mut at = (dev.read_u32(0x34) & 0xfc) as u8;
    for _ in 0..48 {
        if at < 0x40 { return None; }
        let head = dev.read_u32(at);
        if head & 0xff == cap_id { return Some(at); }
        at = (head >> 8 & 0xfc) as u8;
    }
    None
}

/// AMD HD Audio (Radeon HDMI/DP audio, Ryzen platform audio) may mark its DMA "no
/// snoop", which skips the CPU caches, while Bell's rings sit in ordinary cached
/// memory. Clearing Enable No Snoop (PCIe Device Control bit 11) keeps every
/// transfer coherent. Returns whether the bit was set.
pub fn snoop_always(dev: &PciDevice) -> bool {
    let Some(at) = capability(dev, 0x10).and_then(|at| at.checked_add(8)) else { return false };
    let control = dev.read_u32(at);
    if control & 1 << 11 == 0 { return false; }
    // Device Status (upper half) is write-one-to-clear: write zeros there.
    dev.write_u32(at, control & 0xffff & !(1 << 11));
    true
}

/// Raw lower 16 bits of PMCSR, if the function advertises PCI Power Management.
pub fn pmcsr(dev: &PciDevice) -> Option<u32> {
    pm_cap(dev).map(|at| dev.read_u32(at + 4) & 0xffff)
}

/// PCI power management: firmware may leave a Serial IO, Wi-Fi, or GPU function in D3hot,
/// where its BARs or registers read invalid/all ones. Puts it in D0.
pub fn wake_d0(dev: &PciDevice) -> bool {
    let Some(at) = pm_cap(dev) else { return false };
    let pmcsr = dev.read_u32(at + 4);
    if pmcsr & 3 != 0 { dev.write_u32(at + 4, pmcsr & !3); return true; }
    false
}

/// HD Audio that only feeds a monitor: function 1+ of a graphics card (AMD and
/// NVIDIA put it beside the GPU) or Intel's Haswell/Broadwell HDMI controller.
/// Analog sound lives on the chipset's own controller. BOOT leases these after
/// every other device, so they never take the sound slot from analog sound; only
/// AMD's (Radeon 1002:xxxx) are leased so far, see [`display_audio_driven`].
pub fn display_audio(dev: &PciDevice) -> bool {
    if dev.vendor_id == 0x8086 && matches!(dev.device_id, 0x0a0c | 0x0c0c | 0x0d0c | 0x160c) { return true; }
    if dev.func == 0 { return false; }
    // Function 0 of the same device: through its ECAM page behind VMD, else the ports.
    let function0 = PciDevice { func: 0, ecam: if dev.ecam != 0 { dev.ecam - ((dev.func as u64) << 12) } else { 0 }, ..*dev };
    let class = function0.read_u32(0x08) >> 24;
    class == 0x03
}

/// Display audio Bell drives: Radeon HDMI/DP audio. On Ryzen laptops whose sound is
/// the Audio Coprocessor (the ASUS TUF A14) it is the only HD Audio controller, so
/// it holds the sound slot; beside a chipset controller it takes an extra slot.
/// NVIDIA's stays unleased until its GPU driver powers it.
pub fn display_audio_driven(dev: &PciDevice) -> bool { dev.vendor_id == 0x1002 }
