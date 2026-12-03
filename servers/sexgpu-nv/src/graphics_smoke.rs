// SPDX-License-Identifier: GPL-3.0-only
//! Default-off, read-only GA104 GR preflight before a first no-op/fence submit.
//!
//! This owns no channel, mapping, or packet. In particular, a class-list
//! receipt is not proof that GR was scheduled or executed.

use sex_gpu_nv::{boot::{self, Report}, chip::{self, Chip},
    fifo::GrRoute, gr_context, graphics_probe::AMPERE_B,
    rm::{self, Session, StaticInfo}, Error, Mmio};
use sex_pdx::{device, dma_lend, nvidia_gpu as n, serial_record as log};

use super::{Bar0, Tsc};

pub(super) fn preflight(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report,
    chip: Chip, info: &StaticInfo, vendor: u16, product: u16, bars: n::Bars,
) -> Result<GrRoute, Error> {
    let lease = device::at_slot(n::SLOT)
        .ok_or(Error::Gsp("missing NVIDIA BOOT PCI lease for GR preflight"))?;
    if vendor != 0x10de || !chip::GA104_LAPTOP_IDS.contains(&product)
        || lease.vendor != vendor || lease.device != product || lease.class >> 16 != 3
        || lease.bus != bars.bus || (lease.dev << 3 | lease.func) != bars.devfn
        || chip.chipset != 0x174 || report.chipset != chip.chipset
        || report.boot0 != chip.boot0 || bar0.read(sex_gpu_nv::regs::PMC_BOOT_0) != chip.boot0
        || boot::FW_VERSION != "535.113.01" || !report.init_done
        || report.unloaded_wpr2 || report.boot_fault_seen
        || session.first_fault().is_some() || !info.vbios_valid
        || info.fb_length != report.fb_size
    {
        return Err(Error::Gsp("GR preflight requires fresh GA104/R535 identity"));
    }
    let classes = session.device_classes(bar0, &mut Tsc, rm::CLIENT, rm::DEVICE)?;
    let entries = classes.entries();
    log!("[nvidia.gr.preflight] phase=class_list c56f={} c797={} count={}",
        entries.contains(&0xc56f) as u8, entries.contains(&AMPERE_B) as u8, entries.len());
    if !entries.contains(&0xc56f) || !entries.contains(&AMPERE_B) {
        return Err(Error::Gsp("R535 did not report both C56F and C797"));
    }
    clean_vtd()?;
    let mut selected: Option<GrRoute> = None;
    let mut base = 0;
    loop {
        let page = session.fifo_devices(bar0, &mut Tsc, info, base)?;
        for route in page.gr_routes() {
            if route.index != 0 { continue; }
            if selected.is_some() {
                return Err(Error::Gsp("duplicate R535 GR0 route"));
            }
            selected = Some(route);
        }
        let Some(next) = page.next_base() else { break };
        base = next;
    }
    let route = selected.ok_or(Error::Gsp("R535 GR0 route unavailable"))?;
    let geometry = route.ga104_geometry(bar0, chip)?;
    log!("[nvidia.gr.preflight] phase=route index={} descriptor={:#x} runlist={} base={:#x} channels={} chram={:#x} pbdma={:?}",
        route.index, route.descriptor, route.runlist, route.runlist_base,
        geometry.channels, geometry.channel_ram, geometry.pbdma);
    let raw = session.gr_context_info(bar0, &mut Tsc,
        info.internal_client, info.internal_subdevice)?;
    if raw.len() != gr_context::QUERY_BYTES {
        return Err(Error::Gsp("invalid R535 GR context info reply"));
    }
    // The v154 parser mislabeled 0x12 PAGEPOOL_GLOBAL as 0x0d PAGEPOOL.
    // Record both unparsed source slots before applying any GR plan.
    for source in [0x0dusize, 0x12] {
        let at = (route.index as usize * gr_context::ENGINE_IDS + source) * 8;
        let size = u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
        let alignment = u32::from_le_bytes(raw[at + 4..at + 8].try_into().unwrap());
        log!("[nvidia.gr.preflight] phase=kgr_raw source={:#x} size={} alignment={}",
            source, size, alignment);
    }
    let contexts = gr_context::parse(raw, route.index as u8)?;
    log!("[nvidia.gr.preflight] phase=context_info engine={} entries={} total_bytes={}",
        contexts.engine, contexts.buffers.len(), contexts.total_bytes);
    for buffer in contexts.buffers {
        log!("[nvidia.gr.ctx] source={} id={} bytes={} page={} align={} global={} init={} ro={}",
            buffer.source_engine_id, buffer.promote_id, buffer.bytes,
            buffer.page_shift, buffer.align_shift, buffer.global as u8,
            buffer.initialize as u8, buffer.read_only as u8);
    }
    // The route is a live capability, not permission to reuse Linux's v7r3
    // CHID or to assume a GR object is bound. A publish-capable diagnostic
    // still needs private DMA/USERD/VAS, a new channel, and a fence owner.
    log!("[nvidia.gr.preflight] phase=capability context=unpromoted object=unallocated fence=unmapped");
    let events = session.poll_events(bar0, &mut Tsc, 16)?;
    if events == 16 || session.first_fault().is_some() {
        return Err(Error::Gsp("GR preflight found a GSP fault or saturated event drain"));
    }
    Ok(route)
}

pub(super) fn clean_vtd() -> Result<(), Error> {
    let faults = dma_lend::drained_vtd_fault_counts()
        .map_err(|_| Error::Gsp("GR preflight VT-d counters unavailable"))?;
    log!("[nvidia.gr.preflight] phase=vtd domain={} drained={} zero={} overflow={:?}",
        faults.domain, faults.drained, faults.page_zero_reads, faults.unit_overflows);
    if faults.domain == 0 || faults.drained != 0 || faults.page_zero_reads != 0
        || faults.unit_overflows != Some(0)
    {
        return Err(Error::Gsp("GR preflight requires clean VT-d domain"));
    }
    Ok(())
}
