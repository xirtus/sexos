// SPDX-License-Identifier: GPL-3.0-only
//! Run a bounded Spindle-requested sweep on the resident firmware session.

use sex_gpu_nv::{boot::Report, chip::Chip, rm::{Session, StaticInfo}, Dma};
use sex_pdx::{nvidia_gpu as n, serial_record as log};

use super::{sysmem_copy::Sweep, Bar0, Tsc};

pub(super) fn serve(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report, chip: Chip,
    info: &StaticInfo, vendor: u16, product: u16, bars: n::Bars, tail: Dma<'_>,
) -> ! {
    let mut sweep = Sweep::new(tail);
    let mut stopped = false;
    let mut accepted = [0; sex_pdx::app_catalog::SPINDLE_TARGETS.len()];
    log!("[nvidia.copy.sweep] ready");
    loop {
        if let Some(message) = sex_pdx::pdx_try_listen_raw(0) {
            let caller = message.caller_pd;
            if let Some(request) = n::SweepRequest::from_message(message) {
                let index = sex_pdx::app_catalog::SPINDLE_TARGETS.iter().position(|&pd| pd == caller).unwrap();
                let refusal = if request.sequence <= accepted[index] {
                    Some("replayed_request")
                } else if stopped {
                    Some("stopped")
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
                let _ = sex_pdx::pdx_reply(caller, request.sequence);
                log!("[nvidia.copy.sweep] accepted caller={} sequence={} seed={}",
                    caller, request.sequence, request.seed);
                match sweep.run_batch(session, bar0, report, chip, info, vendor, product, bars, request.seed) {
                    Ok(()) => log!("[nvidia.copy.sweep] complete caller={} sequence={} pool=retained",
                        caller, request.sequence),
                    Err(error) => {
                        stopped = true;
                        log!("[nvidia.copy.sweep] stopped caller={} sequence={} reason={:?} pool=retained",
                            caller, request.sequence, error);
                    }
                }
                continue;
            }
            if message.type_id > 1 {
                let _ = sex_pdx::pdx_reply(caller, u64::MAX);
            }
            continue;
        }
        let _ = sex_pdx::device::irq_take();
        if !stopped && (!matches!(session.poll_events(bar0, &mut Tsc, 64), Ok(0..=63))
            || session.first_fault().is_some())
        {
            stopped = true;
            log!("[nvidia.copy.sweep] stopped reason=idle_rm_events pool=retained");
        }
        let _ = sex_pdx::sys_wait_self_ticks(sex_pdx::SELF_WAIT_MAX_TICKS);
    }
}
