// SPDX-License-Identifier: GPL-3.0-only
//! Explicit diagnostic build only. No external client is ever accepted by
//! this sole BOOT-leased loader. Its first RM tree has no channels or mappings.
use super::{reject_unimplemented_requests, Bar0, Chip, Session, Tsc, Vbios};
use sex_gpu_nv::{Clock, Error};
use sex_pdx::dma_lend::{self, Info};

pub(super) fn quiet(initial: Info) -> bool {
    let now = dma_lend::info();
    initial.active
        && initial.domain != 0
        && initial.faults == 0
        && now.active
        && now.domain == initial.domain
        && now.faults == initial.faults
        && initial.pages_lent == 0
        && now.pages_lent == 0
}

/// A transition can spend seconds polling firmware. Recheck the domain whenever
/// the synchronous driver waits and park in place on any loss of evidence.
pub(super) struct GuardClock(pub Info);
impl Clock for GuardClock {
    fn delay_us(&mut self, us: u32) {
        if !quiet(self.0) {
            sex_pdx::serial_record!("[nvidia.reload] stopped fault_while_polling pool=retained");
            super::park();
        }
        Tsc.delay_us(us);
    }
}

pub(super) fn unload(
    mut session: Session<'_, '_>,
    bar: &mut Bar0,
    chip: Chip,
    initial: Info,
    bios: &Vbios,
    image: &[u8],
) -> Result<(), Error> {
    let mut clock = GuardClock(initial);
    let fault = Error::Gsp("unqualified IOMMU or RM event state");
    let start = sex_pdx::get_ticks();
    loop {
        reject_unimplemented_requests();
        if !quiet(initial) || session.first_fault().is_some() {
            return Err(fault);
        }
        let n = session.poll_events(bar, &mut clock, 64)?;
        if n == 64 || session.first_fault().is_some() || !quiet(initial) {
            return Err(fault);
        }
        if sex_pdx::get_ticks().wrapping_sub(start) >= 5000 {
            break;
        }
        sex_pdx::sys_wait_self_ticks(50).map_err(|_| Error::Gsp("reload poll timer failed"))?;
    }
    let info = session.static_info(bar, &mut clock)?;
    let display = session.display_static_info(bar, &mut clock, &info)?;
    let heads = session.ga104_head_modes(bar, &mut clock, chip, &info, &display)?;
    let sors = heads.armed_sors(bar)?;
    if heads.sleep != heads.present
        || heads.snooze != 0
        || heads.awake != 0
        || sors.control.iter().any(|&c| c & 0xff != 0)
    {
        return Err(Error::Gsp("display head or SOR in use"));
    }
    if session.poll_events(bar, &mut clock, 64)? == 64
        || session.first_fault().is_some()
        || !quiet(initial)
    {
        return Err(fault);
    }
    session.close_device_and_unload(bar, &mut clock, bios, image)?;
    if !quiet(initial) {
        return Err(fault);
    }
    Ok(())
}
