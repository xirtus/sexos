// SPDX-License-Identifier: GPL-3.0-only
//! One allocation per boot, with explicitly enabled retirement after postflight.

use sex_gpu_nv::{boot::{self, Report}, chip::{Chip, GA104_LAPTOP_IDS}, rm::{Session, StaticInfo},
    rm_vram::CopyVramAllocation, Error, Mmio};
use sex_pdx::{device, nvidia_gpu as n, pci_command::Identity, serial_record as log};

use super::{park, vtd_guard::{self, check_events, GuardClock, QUIET_MS}, Bar0};

const LABEL: &str = "[nvidia.vram.alloc]";
const CLASS: u32 = 0x0040;

pub(super) fn probe(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report, chip: Chip,
    info: &StaticInfo, id: Identity, bars: n::Bars,
) -> ! {
    let mut owner = CopyVramAllocation::default();
    match preflight(session, bar0, report, chip, info, id, bars) {
        Ok(mut clock) => {
            let baseline = clock.0;
            log!("{} attempt class={:#x} handle={:#x} fw={} boot0={:#x} bdf={:02x}:{:02x}.{}",
                LABEL, CLASS, owner.handle(), boot::FW_VERSION, chip.boot0,
                bars.bus, bars.devfn >> 3, bars.devfn & 7);
            log!("{} baseline did={} drained={} page_zero={} overflows={:?}",
                LABEL, baseline.domain, baseline.drained, baseline.page_zero_reads, baseline.unit_overflows);
            // SAFETY: the sole BOOT owner runs this branch once. The dedicated
            // handle is unused by bringup and no other diagnostic is compiled in.
            let result = unsafe { owner.allocate(session, bar0, &mut clock, info.fb_length) };
            // A failed allocation may have left an outstanding reply. Avoid
            // processing any further RM work on that path.
            match result {
                Ok(()) => {
                    let checked = observe_after_allocation(session, bar0, &mut clock)
                        .and_then(|()| owner.extent().ok_or(Error::Gsp("missing verified VRAM extent")));
                    match checked {
                        Ok(extent) => {
                            log!("{} complete handle={:#x} addr={:#x} bytes={} pool=retained",
                                LABEL, owner.handle(), extent.addr, extent.size);
                            #[cfg(feature = "diagnostic-vram-retire")]
                            {
                                // SAFETY: the allocation-only probe does not map,
                                // bind or submit the extent and uses the same session.
                                match unsafe { owner.retire_never_bound(session, bar0, &mut clock) } {
                                    Ok(receipt) => log!("{} retired client={:#x} handle={:#x} never_bound=1",
                                        LABEL, receipt.client, receipt.handle),
                                    Err(reason) => log!("{} stopped step=retire reason={:?} pool=retained",
                                        LABEL, reason),
                                }
                            }
                        }
                        Err(reason) => log!("{} stopped step=postflight reason={:?} pool=retained", LABEL, reason),
                    }
                }
                Err(reason) => log!("{} stopped step=allocate reason={:?} stable_vtd={} pool=retained",
                    LABEL, reason, clock.check().is_ok() as u8),
            }
        }
        Err(reason) => log!("{} unavailable reason={:?}", LABEL, reason),
    }
    park()
}

fn preflight(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report, chip: Chip,
    info: &StaticInfo, id: Identity, bars: n::Bars,
) -> Result<GuardClock, Error> {
    let lease = device::at_slot(n::SLOT).ok_or(Error::Gsp("missing NVIDIA BOOT PCI lease"))?;
    if id.vendor != 0x10de || !GA104_LAPTOP_IDS.contains(&id.product)
        || lease.vendor != id.vendor || lease.device != id.product || lease.class >> 16 != 3
        || lease.bus != bars.bus || (lease.dev << 3 | lease.func) != bars.devfn
        || n::bars(n::SLOT) != Ok(bars) || chip.chipset != 0x174 || report.chipset != chip.chipset
        || report.boot0 != chip.boot0 || bar0.read(sex_gpu_nv::regs::PMC_BOOT_0) != chip.boot0
        || boot::FW_VERSION != "535.113.01" || !report.init_done || report.unloaded_wpr2
        || report.boot_fault_seen || session.first_fault().is_some()
        || !info.vbios_valid || info.fb_length != report.fb_size
    {
        return Err(Error::Gsp("unqualified fresh GA104/R535 identity or prior firmware fault"));
    }
    let mut clock = GuardClock(vtd_guard::establish_baseline(session, bar0, LABEL)?, LABEL);
    let supported = session.device_classes(bar0, &mut clock, sex_gpu_nv::rm::CLIENT, sex_gpu_nv::rm::DEVICE)?
        .entries().contains(&CLASS);
    check_events(session, bar0, &mut clock)?;
    if !supported {
        return Err(Error::Gsp("RM device did not advertise NV01_MEMORY_LOCAL_USER"));
    }
    Ok(clock)
}

fn observe_after_allocation(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
) -> Result<(), Error> {
    let started = sex_pdx::get_ticks();
    loop {
        check_events(session, bar0, clock)?;
        if sex_pdx::get_ticks().wrapping_sub(started) >= QUIET_MS {
            return Ok(());
        }
        clock.pause()?;
    }
}
