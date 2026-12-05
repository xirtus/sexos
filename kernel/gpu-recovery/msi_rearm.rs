// SPDX-License-Identifier: GPL-3.0-only
//! Reprogram the discrete GPU's BOOT-owned MSI, masked, after a qualified reset (child of `device_irq`).
//! Diagnostic: built only with `diagnostic-gpu-recovery`. Moved here unchanged.
use super::*;

/// Reprogram only the x17 GPU's BOOT-owned plain MSI after a qualified FLR.
/// Leave it masked; do not restore PCI Command, BARs, or Bus Master here.
pub(crate) fn rearm_x17_gpu_msi_masked() -> Result<(u8, u8), &'static str> {
    use sex_pdx::nvidia_gpu::{GPU_PD, SLOT};
    let records = RECORDS.lock();
    let mut matching = records.iter().flatten().filter(|r| {
        r.pd == GPU_PD && r.lease.slot == SLOT
            && (r.lease.bus, r.lease.dev, r.lease.func) == (1, 0, 0)
            && (r.lease.vendor, r.lease.device) == (0x10de, 0x24dd)
    });
    let r = matching.next().ok_or("gpu_msi_record_missing")?;
    if matching.next().is_some() || r.lease.mode != Mode::Msi
        || r.lease.vectors != 1 || r.msi == 0
    { return Err("gpu_msi_record_ambiguous"); }
    let dev = device(r);
    if dev.read_u32(0) != 0x24dd_10de || dev.read_u32(4) as u16 & 0x6 != 0x2 {
        return Err("gpu_msi_pci_state_changed");
    }
    let vector = FIRST_VECTOR as u32 + r.vector as u32;
    let target = address(crate::apic::local_id());
    let data_at = if r.msi_wide { r.msi + 12 } else { r.msi + 8 };
    if r.msi_wide { dev.write_u32(r.msi + 8, 0); }
    dev.write_u32(r.msi + 4, target);
    dev.write_u32(data_at, vector);
    let control = dev.read_u32(r.msi);
    if r.msi_masking {
        let mask_at = data_at + 4;
        dev.write_u32(mask_at, dev.read_u32(mask_at) | 1);
        dev.write_u32(r.msi, control | 1 << 16);
    } else {
        dev.write_u32(r.msi, control & !(1 << 16));
    }
    if dev.read_u32(r.msi + 4) != target
        || dev.read_u32(data_at) as u16 != vector as u16
        || (r.msi_masking && (dev.read_u32(data_at + 4) & 1 == 0
            || dev.read_u32(r.msi) & (1 << 16) == 0))
        || (!r.msi_masking && dev.read_u32(r.msi) & (1 << 16) != 0)
    { return Err("gpu_msi_rearm_readback_failed"); }
    PENDING[GPU_PD as usize].store(0, Ordering::Release);
    Ok((r.vector as u8, r.lease.vectors))
}
