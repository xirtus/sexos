// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in R535 child GR admission after golden C797 initialization.
//! Separate opt-in features select one C7C0 or C797 control submission.

use sex_gpu_nv::{
    channel::{HostChannelReservation, HostCopyChannels},
    chip::Chip, fifo::GrRoute, gr_vm::MappedExtent, pte::{Access, Aperture},
    rm::{self, Session, StaticInfo}, Clock, Dma, Error, Mmio,
};
#[cfg(feature = "diagnostic-compute-gr-child")]
use sex_gpu_nv::{
    boot::Report, gr_channel_context::ChannelContextOwner,
    gr_child_dma::ChildDma, gr_context::ContextRequirements, gr_golden::GoldenContext,
};
#[cfg(feature = "diagnostic-graphics-gr-control")]
use sex_gpu_nv::{graphics_offscreen::GraphicsObjectReceipt, graphics_probe::AMPERE_B};
use sex_pdx::serial_record as log;

use super::Bar0;
#[cfg(feature = "diagnostic-compute-gr-child")]
use super::{park, vtd_guard::{self, check_events, GuardClock}};

#[cfg(all(feature = "diagnostic-compute-gr-child", not(feature = "diagnostic-graphics-gr-control")))]
const LABEL: &str = "[nvidia.compute.child]";
#[cfg(feature = "diagnostic-graphics-gr-control")]
const LABEL: &str = "[nvidia.graphics.child]";
pub(super) const CHID: u16 = 32;
#[cfg(feature = "diagnostic-compute-gr-child")]
const VAS: u32 = 0xf1e0_0020;
const COMMAND_VA: u64 = 0x0060_0000;
pub(super) const CONTEXT_VA: u64 = 0x0200_0000;
#[cfg(all(feature = "diagnostic-compute-gr-child", not(feature = "diagnostic-graphics-gr-control")))]
const OBJECT: u32 = 0xc7c0_0020;
#[cfg(feature = "diagnostic-graphics-gr-control")]
const OBJECT: u32 = 0xc797_0020;
#[cfg(not(feature = "diagnostic-graphics-gr-control"))]
const CLASS: u32 = 0xc7c0;
#[cfg(feature = "diagnostic-graphics-gr-control")]
const CLASS: u32 = AMPERE_B;
#[cfg(any(feature = "diagnostic-compute-gr-control", feature = "diagnostic-graphics-gr-control"))]
const CONTROL_IDLE_WAIT_MS: u64 = 250;
#[cfg(feature = "diagnostic-compute-gr-child")]
static mut ZERO_PAGE: [u8; 4096] = [0; 4096];

pub(super) fn command_spans(dma: &Dma<'_>) -> Result<[MappedExtent; 8], Error> {
    if dma.bus == 0 || dma.bus % 4096 != 0 || dma.len() != 8 * 4096 {
        return Err(Error::Gsp("invalid private GR command DMA"));
    }
    Ok(core::array::from_fn(|index| {
        let bus = dma.bus + (index * 4096) as u64;
        MappedExtent { gpu_va: COMMAND_VA + (index * 4096) as u64,
            backing: bus..bus + 4096, aperture: Aperture::CoherentSystem,
            access: if matches!(index, 2 | 3 | 4 | 6 | 7) {
                Access::ReadWrite } else { Access::ReadOnly }, privileged: false }
    }))
}

pub(super) fn reserve_route(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut impl Clock,
    chip: Chip, info: &StaticInfo, channels: &mut HostCopyChannels,
) -> Result<(GrRoute, HostChannelReservation), Error> {
    let classes = session.device_classes(bar0, clock, rm::CLIENT, rm::DEVICE)?;
    if !classes.entries().contains(&0xc56f) || !classes.entries().contains(&CLASS) {
        return Err(Error::Gsp("GA104 C56F or GR control class unavailable"));
    }
    let mut base = 0;
    let mut selected = None;
    loop {
        let page = session.fifo_devices(bar0, clock, info, base)?;
        for route in page.gr_routes() {
            if route.ga104_geometry(bar0, chip).is_ok() {
                if selected.is_some() {
                    return Err(Error::Gsp("ambiguous GA104 GR route"));
                }
                selected = Some(route);
            }
        }
        let Some(next) = page.next_base() else { break };
        base = next;
    }
    let route = selected.ok_or(Error::Gsp("GA104 GR route unavailable"))?;
    if route.index != 0 { return Err(Error::Gsp("GR0 route unavailable")); }
    let geometry = route.ga104_geometry(bar0, chip)?;
    if u32::from(CHID) >= geometry.channels
        || bar0.read(geometry.channel_ram + u32::from(CHID) * 4) != 0 {
        return Err(Error::Gsp("private GR CHRAM slot occupied"));
    }
    Ok((route, channels.reserve_gr(bar0, chip, &route, CHID)?))
}

pub(super) fn log_allocation_reply(label: &str, reply: Option<rm::GrAllocTelemetry>) {
    if let Some(record) = reply {
        log!("{} phase=c56f_reply bytes={} status={:?} params={:?} changes={}",
            label, record.reply_len, record.reply_status,
            record.reply_param_bytes, record.changed_words);
        for change in record.changed.into_iter().flatten() {
            log!("{} phase=c56f_reply_word at={:#x} request={:#x} reply={:#x}",
                label, change.offset, change.requested, change.returned);
        }
    }
}

/// This function never returns, so the child owner and host channel
/// reservation remain live even when an RM transaction fails.
#[cfg(feature = "diagnostic-compute-gr-child")]
pub(super) fn probe<'g, 'epoch>(session: &mut Session<'_, '_>, bar0: &mut Bar0,
    report: &Report, chip: Chip, info: &StaticInfo,
    golden: &'g mut GoldenContext<'epoch>, requirements: ContextRequirements,
    tail: Dma<'static>) -> ! {
    let mut channels = unsafe { HostCopyChannels::new() };
    let mut retained: Option<ChannelContextOwner<'g, 'epoch, 'static>> = None;
    let result = run(session, bar0, report, chip, info, golden, requirements,
        tail, &mut channels, &mut retained);
    match result {
        #[cfg(not(feature = "diagnostic-graphics-gr-control"))]
        Ok(submission) => log!("{} complete c7c0=allocated submission={} backing=retained", LABEL, submission),
        #[cfg(feature = "diagnostic-graphics-gr-control")]
        Ok(submission) => log!("{} complete c797=allocated submission={} backing=retained", LABEL, submission),
        Err(error) => log!("{} stopped reason={:?} backing=retained", LABEL, error),
    }
    park()
}

#[cfg(feature = "diagnostic-compute-gr-child")]
fn run<'g, 'epoch>(session: &mut Session<'_, '_>, bar0: &mut Bar0,
    report: &Report, chip: Chip, info: &StaticInfo,
    golden: &'g mut GoldenContext<'epoch>, requirements: ContextRequirements,
    tail: Dma<'static>, channels: &mut HostCopyChannels,
    retained: &mut Option<ChannelContextOwner<'g, 'epoch, 'static>>,
) -> Result<&'static str, Error> {
    if chip.chipset != 0x174 || report.chipset != chip.chipset || !report.init_done
        || report.boot_fault_seen || report.unloaded_wpr2 || golden.lease().is_none() {
        return Err(Error::Gsp("unqualified golden GR child epoch"));
    }
    let baseline = vtd_guard::establish_baseline(session, bar0, LABEL)?;
    if baseline.drained != 0 || baseline.page_zero_reads != 0
        || baseline.unit_overflows != Some(0) {
        return Err(Error::Gsp("GR child requires zero VT-d faults"));
    }
    let mut clock = GuardClock(baseline, LABEL);
    let (route, reservation) = reserve_route(session, bar0, &mut clock, chip, info, channels)?;
    let method_bytes = session.copy_fault_method_buffer_size(bar0, &mut clock, info)?;
    // Nouveau's ordinary R535 FIFO channels use this shared CE fault-method
    // size. The privileged golden channel separately uses 0x5000 VRAM bytes.
    *retained = Some(ChannelContextOwner::reserve(golden, requirements, CONTEXT_VA)?);
    let (child, _unused) = ChildDma::reserve(tail, method_bytes)?;
    let spans = command_spans(&child.command)?;
    let owner = retained.as_mut().unwrap();
    let scratch = unsafe { &mut *core::ptr::addr_of_mut!(ZERO_PAGE) };
    unsafe { owner.stage_private_memory(bar0, scratch) }?;
    log!("{} phase=private_zero verified=1 main_patch=2", LABEL);
    let root = unsafe { owner.stage_and_attach(session, bar0, &mut clock, VAS,
        child.command, child.tables, child.channel, &spans) }?;
    check_events(session, bar0, &mut clock)?;
    log!("{} phase=vas attached=1 root={:#x} method_bytes={}", LABEL, root, method_bytes);
    let mut reply = None;
    let allocation = unsafe {
        owner.allocate_channel(session, bar0, &mut clock, &reservation, &route, &mut reply)
    };
    log_allocation_reply(LABEL, reply);
    let channel = allocation?;
    check_events(session, bar0, &mut clock)?;
    let bound = unsafe { session.bind_gr_channel(bar0, &mut clock, channel, 1) }?;
    check_events(session, bar0, &mut clock)?;
    log!("{} phase=bound channel={:#x} engine={}", LABEL, bound.channel(), bound.engine());
    let scheduled = unsafe { session.schedule_gr_channel(bar0, &mut clock, bound) }?;
    check_events(session, bar0, &mut clock)?;
    log!("{} phase=scheduled channel={:#x} engine={}", LABEL,
        scheduled.channel(), scheduled.engine());
    let promotion = unsafe { owner.promote(session, bar0, &mut clock, rm::SUBDEVICE, scheduled) }?;
    log!("{} phase=promoted channel={:#x} entries={}", LABEL,
        promotion.channel(), promotion.entries());
    let promoted = owner.promoted_identity()
        .ok_or(Error::Gsp("GR promotion admission missing"))?;
    #[cfg(not(feature = "diagnostic-graphics-gr-control"))]
    let object = unsafe { session.alloc_compute_object(bar0, &mut clock,
        scheduled, promoted, OBJECT) }?;
    #[cfg(feature = "diagnostic-graphics-gr-control")]
    let object = unsafe {
        GraphicsObjectReceipt::allocate(session, bar0, &mut clock, promoted, scheduled, OBJECT)
    }?;
    check_events(session, bar0, &mut clock)?;
    #[cfg(not(feature = "diagnostic-graphics-gr-control"))]
    log!("{} phase=c7c0_allocated channel={:#x} object={:#x} publish=0", LABEL,
        object.channel(), object.object());
    #[cfg(feature = "diagnostic-graphics-gr-control")]
    log!("{} phase=c797_allocated channel={:#x} object={:#x} publish=0", LABEL,
        object.channel(), object.object());
    #[cfg(any(feature = "diagnostic-compute-gr-control", feature = "diagnostic-graphics-gr-control"))]
    {
        let ready_started = sex_pdx::get_ticks();
        loop {
            check_events(session, bar0, &mut clock)?;
            let idle = route.ga104_channel_ready(bar0, chip, CHID)?;
            if sex_pdx::get_ticks().wrapping_sub(ready_started) >= CONTROL_IDLE_WAIT_MS {
                return Err(Error::Gsp("GR control channel did not reach idle before publication"));
            }
            if idle {
                break;
            }
            clock.pause()?;
        }
        let rm_token = session.channel_work_submit_token(bar0, &mut clock, object.client(), object.channel())
            .and_then(|token| {
                check_events(session, bar0, &mut clock)?;
                Ok(token)
            });
        log!("{} phase=control_attempt runlist={} chid={} rm_token={:x?}", LABEL, route.runlist, CHID, rm_token);
        #[cfg(not(feature = "diagnostic-graphics-gr-control"))]
        let control = unsafe { owner.submit_compute_control(bar0, chip, &reservation, &route, object, rm_token) }?;
        #[cfg(feature = "diagnostic-graphics-gr-control")]
        let control = unsafe {
            owner.submit_graphics_control(bar0, chip, &reservation, &route, object, rm_token)
        }?;
        log!("{} phase=control_published prior_get=0 prior_put=0 prior_fence=0 put=1 shader_dispatches=0", LABEL);
        let started = sex_pdx::get_ticks();
        let mut quiet_since = None;
        loop {
            check_events(session, bar0, &mut clock)?;
            let completed = control.completed(bar0)?;
            let idle = route.ga104_channel_ready(bar0, chip, CHID)?;
            let now = sex_pdx::get_ticks();
            if now.wrapping_sub(started) >= 1_000 {
                return Err(Error::Gsp("GR control completion timeout"));
            }
            if completed && idle {
                let since = *quiet_since.get_or_insert(now);
                if now.wrapping_sub(since) >= vtd_guard::QUIET_MS {
                    log!("{} phase=control_fenced get=1 put=1 fence={:#x} fault_free=1 quiet_ms={}",
                        LABEL, control.fence_token(), vtd_guard::QUIET_MS);
                    return Ok("control_fenced");
                }
            } else {
                quiet_since = None;
            }
            clock.pause()?;
        }
    }
    #[cfg(not(any(feature = "diagnostic-compute-gr-control", feature = "diagnostic-graphics-gr-control")))]
    Ok("none")
}
