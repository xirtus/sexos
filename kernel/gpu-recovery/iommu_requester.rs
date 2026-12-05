// SPDX-License-Identifier: GPL-3.0-only
//! VT-d requester detach and reattach for the discrete GPU after a proven reset (child of `iommu`).
//! Diagnostic: built only with `diagnostic-gpu-recovery`. Moved here unchanged.
use super::*;

/// After a separately proven GA104 FLR and BAR0 postflight, invalidate the
/// GPU requester's VT-d context and IOTLB. The BOOT DMA pool and its page
/// tables stay allocated: no new driver generation is admitted here.
pub(crate) fn detach_x17_gpu_requester_after_reset(
    bdf: Bdf,
) -> Result<crate::gpu_iommu_detach::GpuDetachReceipt, &'static str> {
    use crate::gpu_iommu_detach as model;
    use core::cell::RefCell;
    if (bdf.bus, bdf.dev, bdf.func) != (1, 0, 0) { return Err("wrong_gpu_requester"); }
    let custody = observe_gpu_dma_custody(bdf)?;
    if !custody.pool_intact || custody.requester_count != 1 || custody.loans != 0
        || custody.stuck_pages != 0 || custody.faults != 0
        || custody.page_zero_reads != 0 || custody.overflows != 0 || custody.pending_fault
    { return Err("gpu_dma_custody_not_quiet"); }
    let mut guard = STATE.lock();
    let s = guard.as_mut().ok_or("iommu_unavailable")?;
    if s.vendor != Vendor::Intel { return Err("x17_vtd_only"); }
    let domains: Vec<_> = s.domains.iter().map(|d| model::DomainEntry { pd: d.pd, did: d.did }).collect();
    let devices: Vec<_> = s.devices.iter().map(|d| model::RequesterEntry {
        bdf: d.bdf.sid(), pd: d.pd, unit: d.unit,
    }).collect();
    let units: Vec<_> = s.units.iter().enumerate().map(|(index, u)| model::UnitStatus {
        unit: index,
        enabled: u.enabled,
        faults: s.domains.iter().find(|d| d.did == custody.did).map_or(u64::MAX, |d| d.faults),
        overflows: u.vtd_fault_overflows,
        pending_fault: u.r32(vtd::FSTS) & (vtd::FSTS_PPF | vtd::FSTS_PFO) != 0,
    }).collect();
    let cell = RefCell::new(s);
    model::detach_gpu_requesters(
        model::GPU_PD, bdf.sid(), true, &domains, &devices, &units,
        |raw, unit, did| {
            if raw != bdf.sid() || did != custody.did {
                return model::DetachOutcome::Rejected;
            }
            let mut borrow = cell.borrow_mut();
            let s: &mut State = &mut borrow;
            if unit >= s.units.len() || !s.units[unit].enabled {
                return model::DetachOutcome::Rejected;
            }
            let levels = s.levels;
            let (units, frames) = (&mut s.units, &mut s.frames);
            if !units[unit].attach(frames, bdf, None, levels) {
                return model::DetachOutcome::TimedOut;
            }
            let Hw::Vtd { contexts, .. } = &units[unit].hw else {
                return model::DetachOutcome::Rejected;
            };
            let table = contexts[bdf.bus as usize];
            let at = bdf.devfn() as usize * 2;
            if table == 0 || frames.read(table, at) != 0 || frames.read(table, at + 1) != 0 {
                return model::DetachOutcome::Rejected;
            }
            model::DetachOutcome::Confirmed
        },
        |unit| {
            let borrow = cell.borrow();
            let s: &State = &borrow;
            let u = s.units.get(unit)?;
            Some(model::UnitStatus {
                unit,
                enabled: u.enabled,
                faults: s.domains.iter().find(|d| d.did == custody.did)?.faults,
                overflows: u.vtd_fault_overflows,
                pending_fault: u.r32(vtd::FSTS) & (vtd::FSTS_PPF | vtd::FSTS_PFO) != 0,
            })
        },
    ).map_err(|e| e.reason())
}

/// Restore only the exact BOOT GPU domain context after a confirmed detach.
/// The caller must keep PCI Bus Master off and retain every old pool page.
pub(crate) fn reattach_x17_gpu_requester_after_reset(
    bdf: Bdf,
) -> Result<(u16, usize), &'static str> {
    use sex_pdx::nvidia_gpu as gpu;
    if (bdf.bus, bdf.dev, bdf.func) != (1, 0, 0) { return Err("wrong_gpu_requester"); }
    let custody = observe_gpu_dma_custody(bdf)?;
    if custody.requester_count != 1 || !custody.pool_intact || custody.loans != 0
        || custody.stuck_pages != 0 || custody.faults != 0
        || custody.page_zero_reads != 0 || custody.overflows != 0 || custody.pending_fault
    { return Err("gpu_dma_custody_not_quiet"); }
    let mut guard = STATE.lock();
    let s = guard.as_mut().ok_or("iommu_unavailable")?;
    if s.vendor != Vendor::Intel { return Err("x17_vtd_only"); }
    let domain = s.domains.iter().find(|d| d.pd == gpu::GPU_PD && d.did == custody.did)
        .ok_or("gpu_domain_changed")?;
    let root = domain.table.root;
    let did = domain.did;
    let targets: Vec<_> = s.devices.iter().filter(|d| d.pd == gpu::GPU_PD).collect();
    if targets.len() != 1 || targets[0].bdf != bdf { return Err("gpu_requester_set_changed"); }
    let unit = targets[0].unit;
    if s.devices.iter().any(|d| d.pd != gpu::GPU_PD && d.bdf == bdf)
        || !s.units.get(unit).is_some_and(|u| u.enabled && u.vtd_fault_overflows == 0)
    { return Err("gpu_requester_or_unit_changed"); }
    let levels = s.levels;
    let (units, frames) = (&mut s.units, &mut s.frames);
    let u = &mut units[unit];
    let Hw::Vtd { contexts, .. } = &u.hw else { return Err("x17_vtd_only"); };
    let table = contexts[bdf.bus as usize];
    let at = bdf.devfn() as usize * 2;
    if table == 0 || frames.read(table, at) != 0 || frames.read(table, at + 1) != 0 {
        return Err("gpu_context_not_detached");
    }
    if !u.attach(frames, bdf, Some((root, did)), levels) {
        return Err("gpu_context_or_iotlb_invalidation_failed");
    }
    let aw = if levels == 4 { 2 } else { 1 };
    let expected = vtd::context_entry(root, aw, did);
    if frames.read(table, at) != expected.0 || frames.read(table, at + 1) != expected.1 {
        return Err("gpu_context_reattach_readback_mismatch");
    }
    if u.r32(vtd::FSTS) & (vtd::FSTS_PPF | vtd::FSTS_PFO) != 0
        || u.vtd_fault_overflows != 0
    { return Err("gpu_unit_fault_after_reattach"); }
    Ok((did, unit))
}
