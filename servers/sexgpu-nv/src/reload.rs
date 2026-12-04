// SPDX-License-Identifier: GPL-3.0-only
//! Explicit diagnostic build only. No external client is ever accepted by
//! this sole BOOT-leased loader. A copy diagnostic may invoke unload only
//! after its channels and mappings have returned identified retirement replies.
use super::{park, reject_unimplemented_requests, vtd_guard::{self, check_events, GuardClock},
    Bar0, Chip, Session, Vbios};
use sex_gpu_nv::{boot::{self, Step}, rpc, wpr2_readback, Error};
use sex_pdx::{dma_lend::VtdFaultCounts, serial_record as log};

const LABEL: &str = "[nvidia.reload]";

pub(super) fn initial_vtd() -> Result<VtdFaultCounts, Error> {
    vtd_guard::snapshot(LABEL)
}

pub(super) fn unload(
    mut session: Session<'_, '_>,
    bar: &mut Bar0,
    chip: Chip,
    initial: Result<VtdFaultCounts, Error>,
    bios: &Vbios,
    image: &[u8],
) -> Result<GuardClock, Error> {
    // An unchanged post-boot classified baseline is enough for observation.
    // Only the pre-boot, fault-and-overflow-free baseline can authorize unload.
    let baseline = vtd_guard::establish_baseline(&mut session, bar, LABEL)?;
    let mut clock = GuardClock(baseline, LABEL);
    log!("{} observation_vtd initial={:?} current={:?}", LABEL, initial, baseline);

    let can_unload = initial == Ok(baseline) && baseline.drained == 0 && baseline.unit_overflows == Some(0);
    if can_unload {
        let start = sex_pdx::get_ticks();
        loop {
            reject_unimplemented_requests();
            check_events(&mut session, bar, &mut clock)?;
            if sex_pdx::get_ticks().wrapping_sub(start) >= 5000 {
                break;
            }
            sex_pdx::sys_wait_self_ticks(50).map_err(|_| Error::Gsp("reload poll timer failed"))?;
        }
    }

    let info = session.static_info(bar, &mut clock)?;
    check_events(&mut session, bar, &mut clock)?;
    let display = session.display_static_info(bar, &mut clock, &info)?;
    check_events(&mut session, bar, &mut clock)?;
    let heads = session.ga104_head_modes(bar, &mut clock, chip, &info, &display)?;
    check_events(&mut session, bar, &mut clock)?;

    // The pinned GET_ACTIVE control includes inherited firmware routes. It
    // identifies active displays but does not certify an otherwise opaque SOR.
    let active = session.inspect_active_displays(bar, &mut clock, heads.present);
    log!("{} display present={:#x} sleep={:#x} snooze={:#x} awake={:#x} active_with_cleanup={:x?}",
        LABEL, heads.present, heads.sleep, heads.snooze, heads.awake, active);
    let active = active?;
    check_events(&mut session, bar, &mut clock)?;
    // Keep the raw BAR0 ambiguity separate from RM's saved crossbar map.
    // Neither observation alone authorizes display teardown.
    #[cfg(feature = "diagnostic-copy-gsp-unload")]
    let routes = session.inspect_sor_routes(bar, &mut clock, heads.present)?;
    #[cfg(feature = "diagnostic-copy-gsp-unload")]
    {
        log!("{} sor_routes active={:?} saved={:?}", LABEL, routes.active, routes.saved);
        check_events(&mut session, bar, &mut clock)?;
    }
    let mut raw_sors = [0; 4];
    let mut seen_sors = [false; 4];
    let sors = heads.armed_sors_observed(bar, |id, word| {
        raw_sors[id] = word;
        seen_sors[id] = true;
        log!("{} raw_armed_sor id={} word={:#010x}", LABEL, id, word);
    });
    if heads.sleep != heads.present || heads.snooze != 0 || heads.awake != 0
        || active.iter().any(Option::is_some)
    {
        return Err(Error::Gsp("active display or non-sleeping head"));
    }
    #[cfg(feature = "diagnostic-copy-gsp-unload-rm-zero-map")]
    {
        // R535 Nouveau unloads without consulting the armed BAR0 bank. On
        // this x17 that bank has impossible owner bits even before GSP boot.
        // Accept an opaque bank only for a stable repeat sample and an RM map
        // with no active routes. Never accept an all-ones MMIO read.
        if routes.active.iter().any(Option::is_some)
            || !routes.saved.as_ref().is_ok_and(|map| map.entries.iter().all(|&(display, _)| display == 0))
            || seen_sors != [true; 4]
            || raw_sors.iter().any(|&word| word == u32::MAX)
        {
            return Err(Error::Gsp("RM SOR map or BAR0 is not idle for unload"));
        }
        let mut repeat = [0; 4];
        let mut seen_repeat = [false; 4];
        let second = heads.armed_sors_observed(bar, |id, word| {
            repeat[id] = word;
            seen_repeat[id] = true;
        });
        if seen_repeat != [true; 4] || second.is_err() != sors.is_err() || repeat != raw_sors {
            return Err(Error::Gsp("unstable armed SOR readback before unload"));
        }
        match (sors, second) {
            (Ok(sors), Ok(_)) if sors.control.iter().all(|&word| word as u8 == 0) => {}
            (Err(Error::Gsp("invalid GA104 armed SOR owner mask")),
             Err(Error::Gsp("invalid GA104 armed SOR owner mask"))) => {
                log!("{} opaque_armed_sor accepted_by_zero_rm_map=1", LABEL);
            }
            _ => return Err(Error::Gsp("armed SOR not qualified for unload")),
        }
    }
    #[cfg(not(feature = "diagnostic-copy-gsp-unload-rm-zero-map"))]
    if sors?.control.iter().any(|&word| word as u8 != 0) {
        return Err(Error::Gsp("armed SOR in use"));
    }
    if !can_unload {
        return Err(Error::Gsp("no unchanged fault-free pre-boot VT-d baseline for unload"));
    }

    check_events(&mut session, bar, &mut clock)?;
    session.close_device_and_unload(bar, &mut clock, bios, image)?;
    // The unload helper already requires WPR2_HI=0. Take a second, stable
    // LO/HI pair while the old BOOT DMA pool is still mapped, so a later
    // replacement or crash-survivor trace can compare this exact boundary
    // with its pre-GSP and post-reset observations. A drifting PCIe decode
    // must stop here rather than issuing an apparent unload receipt.
    let post = wpr2_readback::observe_stable(bar, chip.boot0)?;
    if post.hi != 0 { return Err(Error::Wpr2Busy(post.hi)); }
    clock.check()?;
    log!("{} phase=post_unload_wpr2 boot0={:#010x} wpr2_lo={:#010x} wpr2_hi={:#010x} pool=retained reset_verified=0",
        LABEL, chip.boot0, post.lo, post.hi);
    Ok(clock)
}

pub(super) struct RepackLog<'a>(pub &'a GuardClock, pub super::BootLog);

impl RepackLog<'_> {
    fn check(&self, stage: &str) {
        if let Err(error) = self.0.check() {
            log!("{} stopped repack_step={} reason={:?} pool=retained", LABEL, stage, error);
            park()
        }
    }
}

impl boot::Log for RepackLog<'_> {
    fn step(&mut self, step: Step, report: &boot::Report) {
        self.check(step.name());
        self.1.step(step, report);
    }

    fn init_checkpoint(&mut self, mem: &boot::Memory<'_>, event: Option<sex_gpu_nv::msgq::Rpc>) {
        self.check("init");
        if event.is_some_and(|msg| matches!(msg.function, rpc::EV_RC_TRIGGERED | rpc::EV_MMU_FAULT_QUEUED)) {
            log!("{} stopped fault_during_fresh_init pool=retained", LABEL);
            park()
        }
        self.1.init_checkpoint(mem, event);
    }

    fn sequencer(&mut self, msg: &sex_gpu_nv::msgq::Rpc, result: Option<&Result<u32, Error>>) {
        self.check("sequencer");
        self.1.sequencer(msg, result);
    }
}
