// SPDX-License-Identifier: GPL-3.0-only
//! Default-off, one-shot GA104 GR admission. No BIND/SCHEDULE or GPFIFO write.
//! The BOOT DMA slot remains mapped while this server parks on every outcome.

use sex_gpu_nv::{boot::Report, channel::HostCopyChannels, chip::Chip,
    compute_channel::GrChannel, compute_probe::Windows,
    copy_vm::{self, Mapping}, external_vas::ExternalVas,
    fifo::GrRoute, gr_context, pte::{Access, Aperture}, rm::{self, Session, StaticInfo},
    tlb, Clock, Dma, Error, Mmio};
use sex_pdx::serial_record as log;

use super::{park, reject_unimplemented_requests, vtd_guard::{self, check_events, GuardClock}, Bar0};

const LABEL: &str = "[nvidia.compute.admission]";
const PAGE: usize = 4096;
const DATA_PAGES: usize = 8;
const TABLE_PAGES: usize = copy_vm::TABLE_PAGES;
const WINDOW: u64 = 0x0060_0000;
const VAS: u32 = 0x90fe_0080;
const CHID: u16 = 32;

fn route(session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut impl Clock,
         info: &StaticInfo, chip: Chip) -> Result<GrRoute, Error> {
    let mut base = 0;
    let mut chosen = None;
    loop {
        let page = session.fifo_devices(bar0, clock, info, base)?;
        for candidate in page.gr_routes() {
            if candidate.ga104_geometry(bar0, chip).is_ok() {
                if chosen.is_some() { return Err(Error::Gsp("multiple GR routes need explicit selection")); }
                chosen = Some(candidate);
            }
        }
        let Some(next) = page.next_base() else { break };
        base = next;
    }
    chosen.ok_or(Error::Gsp("no qualified GA104 GR route"))
}

fn admit(session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report,
         chip: Chip, info: &StaticInfo, tail: &mut Dma<'_>,
         host: &mut HostCopyChannels) -> Result<(), Error> {
    if chip.chipset != 0x174 || report.chipset != chip.chipset || !report.init_done
        || report.boot_fault_seen || report.unloaded_wpr2
        || session.first_fault().is_some() || tail.bus == 0 || tail.bus % PAGE as u64 != 0
        || tail.bus.checked_add(tail.len() as u64).is_none_or(|end| end > (1u64 << 47)) {
        return Err(Error::Gsp("unqualified GA104 compute epoch"));
    }
    let baseline = vtd_guard::establish_baseline(session, bar0, LABEL)?;
    if baseline.drained != 0 || baseline.page_zero_reads != 0
        || baseline.unit_overflows != Some(0) {
        return Err(Error::Gsp("compute admission requires zero VT-d faults"));
    }
    let mut clock = GuardClock(baseline, LABEL);
    let classes = session.device_classes(bar0, &mut clock, rm::CLIENT, rm::DEVICE)?;
    if !classes.entries().contains(&0xc56f) || !classes.entries().contains(&0xc7c0) {
        return Err(Error::Gsp("R535 lacks C56F or C7C0"));
    }
    let route = route(session, bar0, &mut clock, info, chip)?;
    if route.index != 0 { return Err(Error::Gsp("GR route is not GR0")); }
    let context_info = session.gr_context_info(bar0, &mut clock,
        info.internal_client, info.internal_subdevice)?;
    let context_bytes = context_info.len();
    if context_bytes != 1600 { return Err(Error::Gsp("short R535 GR context inventory")); }
    let requirements = gr_context::parse(context_info, route.index as u8)?;
    log!("{} context=required total_bytes={} gr={} buffers={}", LABEL,
        requirements.total_bytes, requirements.engine, gr_context::CONTEXT_COUNT);
    check_events(session, bar0, &mut clock)?;
    // A nonzero CHRAM state vetoes our one private fixed channel ID. The
    // reservation is held for this entire GPU epoch, even on RM failure.
    let geometry = route.ga104_geometry(bar0, chip)?;
    if u32::from(CHID) >= geometry.channels
        || bar0.read(geometry.channel_ram + u32::from(CHID) * 4) != 0 {
        return Err(Error::Gsp("GR candidate CHRAM is occupied or unreadable"));
    }
    let reservation = host.reserve_gr(bar0, chip, &route, CHID)?;
    // The CE query reports a FIFO fault-method buffer size; this is only a
    // staging upper bound here. Actual GR-specific size must be confirmed
    // before enabling `diagnostic-compute-gr-channel-alloc` on hardware.
    let method_bytes = session.copy_fault_method_buffer_size(bar0, &mut clock, info)?;
    let method_span = usize::try_from(method_bytes).ok()
        .and_then(|n| n.checked_next_multiple_of(PAGE))
        .ok_or(Error::Gsp("invalid GR method buffer size"))?;
    let required = (DATA_PAGES + TABLE_PAGES + 2) * PAGE + method_span;
    if method_bytes == 0 || method_span > 64 * 1024 || tail.len() < required {
        return Err(Error::BufferTooSmall { need: required, have: tail.len() });
    }
    let bus = tail.bus;
    let (data, rest) = tail.cpu.split_at_mut(DATA_PAGES * PAGE);
    let (tables, rest) = rest.split_at_mut(TABLE_PAGES * PAGE);
    let (instance, rest) = rest.split_at_mut(PAGE);
    let (userd, rest) = rest.split_at_mut(PAGE);
    let (method, _) = rest.split_at_mut(method_span);
    data.fill(0); tables.fill(0); instance.fill(0); userd.fill(0); method.fill(0);
    let table_bus = bus + (DATA_PAGES * PAGE) as u64;
    let instance_bus = table_bus + (TABLE_PAGES * PAGE) as u64;
    let userd_bus = instance_bus + PAGE as u64;
    let method_bus = userd_bus + PAGE as u64;
    let windows = Windows {
        program: WINDOW..WINDOW + PAGE as u64,
        root: WINDOW + PAGE as u64..WINDOW + (2 * PAGE) as u64,
        qmd: WINDOW + (2 * PAGE) as u64..WINDOW + (3 * PAGE) as u64,
        scratch: WINDOW + (3 * PAGE) as u64..WINDOW + (4 * PAGE) as u64,
        output: WINDOW + (4 * PAGE) as u64..WINDOW + (5 * PAGE) as u64,
        push: WINDOW + (5 * PAGE) as u64..WINDOW + (6 * PAGE) as u64,
        fence: WINDOW + (6 * PAGE) as u64..WINDOW + (7 * PAGE) as u64,
    };
    let ring = WINDOW + (7 * PAGE) as u64..WINDOW + (8 * PAGE) as u64;
    let mappings: [Mapping; DATA_PAGES] = core::array::from_fn(|index| {
        let addr = bus + (index * PAGE) as u64;
        Mapping { va: WINDOW + (index * PAGE) as u64,
            aperture: Aperture::CoherentSystem,
            backing: addr..addr + PAGE as u64, page: addr,
            access: if matches!(index, 2 | 3 | 4 | 6 | 7) { Access::ReadWrite } else { Access::ReadOnly } }
    });
    let mut table_dma = Dma::new(tables, table_bus);
    // SAFETY: the entire BOOT DMA slot is an exclusive, identity-mapped VT-d
    // lease retained by `serve`; no channel can walk these unpublished tables.
    let root = unsafe { copy_vm::stage_coherent(&mut table_dma, WINDOW, &mappings) }?;
    let mut vas = unsafe { ExternalVas::coherent_sysmem(VAS, root..root + PAGE as u64) }
        .ok_or(Error::Gsp("invalid GR coherent VAS root"))?;
    vas.allocate(session, bar0, &mut clock)?;
    // SAFETY: no channel uses this fresh VAS; all table and leaf pages remain
    // in the held BOOT DMA slot through process lifetime and reset.
    unsafe { vas.attach(session, bar0, &mut clock) }?;
    unsafe { tlb::invalidate_new(bar0, &mut clock, root, tlb::Aperture::CoherentSystem) }?;
    check_events(session, bar0, &mut clock)?;
    let plan = GrChannel { channel_id: CHID, runqueue: 0,
        ring_va: ring, aperture: Aperture::CoherentSystem,
        instance: instance_bus..instance_bus + PAGE as u64,
        userd_page: userd_bus..userd_bus + PAGE as u64,
        method_dma: method_bus..method_bus + u64::from(method_bytes),
        reported_method_bytes: method_bytes };
    let params = plan.prepare(&vas, &reservation, &route, &mappings, &windows)?;
    log!("{} stage=vas_attached gr={} runlist={} chid={} root={:#x} maps={} context_bytes={} method_bytes={} pool=retained",
        LABEL, route.index, route.runlist, CHID, root, mappings.len(), context_bytes, method_bytes);
    #[cfg(feature = "diagnostic-compute-gr-channel-alloc")]
    {
        // This flag is deliberately separate: C56F allocation does not
        // establish GR context promotion, schedule, or compute readiness.
        let handle = 0xf1f00000 | u32::from(CHID);
        let mut reply = None;
        let allocation = unsafe { session.alloc_gr_channel_observed(
            bar0, &mut clock, handle, 1 + route.index, &params, &mut reply,
        ) };
        if let Some(record) = reply {
            log!("{} stage=gr_alloc_reply bytes={} expected={} status={:?} param_bytes={:?} changed_words={} captured={}",
                LABEL, record.reply_len, record.expected_len, record.reply_status,
                record.reply_param_bytes, record.changed_words, record.captured_changes);
            for change in record.changed.iter().flatten() {
                log!("{} stage=gr_alloc_reply_word offset={:#x} request={:#010x} reply={:#010x}",
                    LABEL, change.offset, change.requested, change.returned);
            }
        }
        allocation?;
        check_events(session, bar0, &mut clock)?;
        log!("{} stage=gr_channel_allocated handle={:#x} scheduled=0 context_promoted=0 pool=retained",
            LABEL, handle);
    }
    #[cfg(not(feature = "diagnostic-compute-gr-channel-alloc"))]
    let _ = params;
    Ok(())
}

pub(super) fn serve(session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report,
                    chip: Chip, info: &StaticInfo, mut tail: Dma<'_>,
                    flush: Option<Dma<'_>>) -> ! {
    let Some(flush) = flush else {
        log!("{} stopped reason=missing_ga104_flush_lease", LABEL);
        park()
    };
    let mut host = unsafe { HostCopyChannels::new() };
    let result = admit(session, bar0, report, chip, info, &mut tail, &mut host);
    match result {
        Ok(()) => log!("{} complete channel_alloc={} published=0 pool=retained",
            LABEL, cfg!(feature = "diagnostic-compute-gr-channel-alloc") as u8),
        Err(error) => log!("{} stopped reason={:?} published=0 pool=retained", LABEL, error),
    }
    // No next user of this DMA lease exists. The PD and its VT-d mapping stay
    // live while parked; recovery must reset and retire this exact epoch.
    loop {
        // Keep the exact GA104 flush page, command tail and channel-key owner
        // reachable throughout this diagnostic PD's lifetime.
        core::hint::black_box((&tail, &flush, &host));
        reject_unimplemented_requests();
        sex_pdx::sys_wait_self();
    }
}
