// SPDX-License-Identifier: GPL-3.0-only
//! One-shot R535 golden GR setup. No GPFIFO entry or GR work is submitted.

use sex_gpu_nv::{
    boot::Report, chip::Chip,
    display_vram::{qualify_boot_copy_pool, DisplayVram, HostVramEpoch},
    gr_context, gr_golden::{GoldenContext, GoldenPlan}, gr_vm,
    rm::{self, Session, StaticInfo}, Dma, Error,
};
use sex_pdx::{nvidia_gpu as n, serial_record as log};
use super::{graphics_smoke, park, Bar0, Tsc};

static mut ZERO_PAGE: [u8; 4096] = [0; 4096];
const LABEL: &str = "[nvidia.gr.golden]";

pub(super) fn probe(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report,
    chip: Chip, info: &StaticInfo, vendor: u16, product: u16,
    bars: n::Bars, framebuffer_disjoint: Option<bool>, runtime_dma: Dma<'static>,
) -> ! {
    let mut owner = DisplayVram::default();
    let mut retained = None;
    match run_once(session, bar0, report, chip, info, vendor, product, bars,
        framebuffer_disjoint, runtime_dma, &mut owner, &mut retained) {
        Ok(()) => log!("{} complete context=promoted c797=initialized submission=none", LABEL),
        Err(error) => log!("{} stopped reason={:?} backing=retained submission=none", LABEL, error),
    }
    // The allocator, RM session and DMA pool remain live in this GPU epoch.
    park()
}

fn run_once<'a>(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report,
    chip: Chip, info: &'a StaticInfo, vendor: u16, product: u16,
    bars: n::Bars, framebuffer_disjoint: Option<bool>, runtime_dma: Dma<'static>,
    owner: &'a mut DisplayVram, retained: &mut Option<GoldenContext<'a>>,
) -> Result<(), Error> {
    graphics_smoke::preflight(session, bar0, report, chip, info, vendor, product, bars)?;
    let service_epoch = sex_pdx::crash_log::self_epoch()
        .map_err(|_| Error::Gsp("missing golden GR service epoch"))?;
    if service_epoch != 1 { return Err(Error::Gsp("golden GR requires first GPU epoch")); }
    let host = qualify_boot_copy_pool(info, report)?;
    let mut clock = Tsc;
    let display = session.display_static_info(bar0, &mut clock, info)?;
    let heads = session.ga104_head_modes(bar0, &mut clock, chip, info, &display)?;
    // SAFETY: the read-only preflight proved the fresh, exclusive GA104 lease
    // and clean VT-d counters; no host VRAM allocations precede this branch.
    let epoch = unsafe { HostVramEpoch::establish(owner, info, report,
        framebuffer_disjoint, heads, &[]) }?;
    let raw = session.gr_context_info(bar0, &mut clock,
        info.internal_client, info.internal_subdevice)?;
    let requirements = gr_context::parse(raw, 0)?;
    let plan = GoldenPlan::from_kgr(requirements)?;
    log!("{} phase=reserve kgr_bytes={} host_base={:#x} host_bytes={:#x}",
        LABEL, plan.total_reserve_bytes, host.addr, host.size);
    *retained = Some(GoldenContext::reserve(epoch, plan)?);
    let golden = retained.as_mut().unwrap();
    for slot in golden.plan().slots {
        let extent = golden.extent(slot.id).ok_or(Error::Gsp("missing golden extent"))?;
        if extent.addr < host.addr || extent.end() > host.end() {
            return Err(Error::Gsp("golden extent outside host VRAM region"));
        }
        log!("{} phase=buffer id={} phys={:#x} bytes={} alignment={}",
            LABEL, slot.id, extent.addr, extent.size, slot.alignment);
    }
    let backing = golden.channel_backing();
    if backing.addr < host.addr || backing.end() > host.end() {
        return Err(Error::Gsp("golden C56F backing outside host VRAM region"));
    }
    // SAFETY: all extents are freshly allocated in the sole host epoch; no
    // channel can address them until the later, acknowledged C56F allocation.
    let scratch = unsafe { &mut *core::ptr::addr_of_mut!(ZERO_PAGE) };
    unsafe { golden.stage_initial_memory(bar0, scratch) }?;
    log!("{} phase=pramin_zero verified=1", LABEL);
    let required = gr_vm::TABLE_PAGES * 4096;
    if runtime_dma.bus % 4096 != 0 || runtime_dma.len() < required {
        return Err(Error::Gsp("insufficient private golden GR table DMA"));
    }
    let (table_bytes, unused) = runtime_dma.cpu.split_at_mut(required);
    #[cfg(feature = "diagnostic-compute-gr-child")]
    let child_dma = Dma::new(unused, runtime_dma.bus + required as u64);
    #[cfg(not(feature = "diagnostic-compute-gr-child"))]
    let _ = unused;
    let tables = Dma::new(table_bytes, runtime_dma.bus);
    // SAFETY: fresh mapped extents and the private table image remain pinned
    // in GoldenContext through the final park, including RPC errors. In the
    // local-root variant, every VRAM table page is read-back verified first.
    #[cfg(feature = "diagnostic-gr-golden-local-root")]
    let root = {
        let mut trace = sex_gpu_nv::gr_golden::LocalRootTrace::default();
        let result = unsafe { golden.stage_and_attach_local(session, bar0, &mut clock,
            0xf1e0_0000, tables, 0x0200_0000, &mut trace) };
        log!("{} phase=vas_local_stage stage={} pages_verified={} extent={:?} root={:?}",
            LABEL, trace.stage, trace.pages_verified, trace.extent, trace.root);
        result?
    };
    #[cfg(not(feature = "diagnostic-gr-golden-local-root"))]
    let root = unsafe { golden.stage_and_attach(session, bar0, &mut clock,
        0xf1e0_0000, tables, 0x0200_0000) }?;
    #[cfg(feature = "diagnostic-gr-golden-local-root")]
    if let Some(extent) = golden.local_table_extent() {
        log!("{} phase=vas_table phys={:#x} bytes={} aperture=local_vram staged_verified=1",
            LABEL, extent.addr, extent.size);
    }
    log!("{} phase=vas attached=1 root={:#x} aperture={}", LABEL, root,
        if cfg!(feature = "diagnostic-gr-golden-local-root") { "local_vram" } else { "coherent_sysmem" });
    let mut allocation = None;
    let allocated = unsafe { golden.allocate_channel(session, bar0, &mut clock,
        0xf1f0_0000, &mut allocation) };
    if let Some(record) = allocation {
        log!("{} phase=channel_reply bytes={} expected={} status={:?} params={:?} changes={} captured={}",
            LABEL, record.reply_len, record.expected_len, record.reply_status,
            record.reply_param_bytes, record.changed_words, record.captured_changes);
        for change in record.changed.into_iter().flatten() {
            log!("{} phase=channel_reply_diff offset={:#x} request={:#x} reply={:#x}",
                LABEL, change.offset, change.requested, change.returned);
        }
    }
    allocated?;
    log!("{} phase=channel allocated=1 handle={:#x} submission=none", LABEL, 0xf1f0_0000u32);
    let mapped = golden.mapping_plan(0x0200_0000)?.mapped_va;
    // KGR inventory is an internal-client query. Promotion targets the
    // subdevice owned by this golden VAS/channel's client, as in Nouveau.
    log!("{} phase=promotion_target client={:#x} subdevice={:#x} channel={:#x}",
        LABEL, rm::CLIENT, rm::SUBDEVICE, 0xf1f0_0000u32);
    let mut promotion_request = None;
    let promoted = unsafe { golden.promote(session, bar0, &mut clock,
        rm::CLIENT, rm::SUBDEVICE, 0xf1f0_0000, mapped,
        &mut promotion_request) };
    if let Some(request) = promotion_request {
        log!("{} phase=promotion_request bytes={} rows={} control={:#x}", LABEL,
            request.len(), request.len() / 16, gr_context::PROMOTE_CTX);
        for (index, row) in request.chunks_exact(16).enumerate() {
            log!("{} phase=promotion_request_row offset={:#04x} data={:02x?}",
                LABEL, index * 16, row);
        }
    }
    let receipt = promoted?;
    log!("{} phase=promotion client={:#x} channel={:#x} entries={}",
        LABEL, receipt.client(), receipt.channel(), receipt.entries());
    let free = unsafe { golden.initialize_object(session, bar0, &mut clock,
        0xf1f0_0000, 0xf1f0_0001) }?;
    if golden.lease().is_none() { return Err(Error::Gsp("golden GR lease not ready")); }
    log!("{} phase=c797 initialized=1 free={:?} submission=none", LABEL, free);
    #[cfg(feature = "diagnostic-compute-gr-child")]
    super::compute_child::probe(session, bar0, report, chip, info, golden,
        requirements, child_dma);
    #[cfg(not(feature = "diagnostic-compute-gr-child"))]
    Ok(())
}
