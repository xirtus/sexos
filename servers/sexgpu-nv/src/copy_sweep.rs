// SPDX-License-Identifier: GPL-3.0-only
//! Run a bounded Spindle-requested sweep on the resident firmware session.

use sex_gpu_nv::{boot::Report, chip::Chip, rm::{Session, StaticInfo}, Dma};
use sex_pdx::{nvidia_gpu as n, serial_record as log};

use super::{copy_status, sysmem_copy::{BatchOutcome, Sweep}, Bar0, HdmiHotplug, IdleDiagnostics, Tsc};

pub(super) fn serve(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report, chip: Chip,
    info: &StaticInfo, vendor: u16, product: u16, bars: n::Bars, tail: Dma<'_>,
    hotplug: &mut [HdmiHotplug],
) -> ! {
    let mut sweep = Sweep::new(tail);
    let mut diagnostics = IdleDiagnostics::new(session);
    let mut stopped = false;
    let mut ready = false;
    let mut copy_started = false;
    let mut accepted = [0; sex_pdx::app_catalog::SPINDLE_TARGETS.len()];
    loop {
        if let Some(message) = sex_pdx::pdx_try_listen_raw(0) {
            let caller = message.caller_pd;
            if let Some(request) = n::SweepRequest::from_message(message) {
                let index = sex_pdx::app_catalog::SPINDLE_TARGETS.iter().position(|&pd| pd == caller).unwrap();
                let refusal = if request.sequence <= accepted[index] {
                    Some("replayed_request")
                } else if stopped {
                    Some("stopped")
                } else if !ready {
                    Some("collecting_idle_baseline")
                } else if !sweep.can_run_batch() {
                    Some("pool_budget_exhausted")
                } else {
                    None
                };
                if let Some(reason) = refusal {
                    log!("[nvidia.copy.sweep] rejected caller={} sequence={} reason={}",
                        caller, request.sequence, reason);
                    let _ = sex_pdx::pdx_reply(caller, u64::MAX);
                    continue;
                }
                accepted[index] = request.sequence;
                copy_status::accepted(index, request.sequence);
                let _ = sex_pdx::pdx_reply(caller, request.sequence);
                log!("[nvidia.copy.sweep] accepted caller={} sequence={} seed={} engine={:?}",
                    caller, request.sequence, request.seed, request.engine);
                match sweep.run_batch(session, bar0, report, chip, info, vendor, product, bars, request) {
                    Ok(BatchOutcome::Complete) => {
                        copy_status::finish(n::SweepOutcome::Complete, n::SweepReason::None);
                        copy_started = true;
                        log!("[nvidia.copy.sweep] complete caller={} sequence={} pool=retained",
                            caller, request.sequence);
                    }
                    Ok(BatchOutcome::UnsupportedEngine) => {
                        copy_status::finish(n::SweepOutcome::Skipped, n::SweepReason::EngineUnsupported);
                        log!("[nvidia.copy.sweep] skipped caller={} sequence={} reason=unsupported_engine",
                            caller, request.sequence);
                    }
                    Err(error) => {
                        copy_status::stop(error);
                        stopped = true;
                        log!("[nvidia.copy.sweep] stopped caller={} sequence={} reason={:?} pool=retained",
                            caller, request.sequence, error);
                    }
                }
                continue;
            }
            super::reply_or_reject(message);
            continue;
        }
        let _ = sex_pdx::device::irq_take();
        if !stopped && (!matches!(session.poll_events(bar0, &mut Tsc, 64), Ok(0..=63))
            || session.first_fault().is_some())
        {
            stopped = true;
            log!("[nvidia.copy.sweep] stopped reason=idle_rm_events pool=retained");
        }
        if !stopped {
            // Keep monitor RPC traffic out of the epoch once a copy has run.
            diagnostics.tick(session, bar0, hotplug, !copy_started);
            if !ready && diagnostics.baseline_complete() {
                ready = true;
                log!("[nvidia.copy.sweep] ready");
            }
        }
        let _ = sex_pdx::sys_wait_self_ticks(sex_pdx::SELF_WAIT_MAX_TICKS);
    }
}
