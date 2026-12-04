// SPDX-License-Identifier: GPL-3.0-only
//! Read-only proof of the R535 NV40_I2C object and its port inventory.

use sex_gpu_nv::{chip::Chip, rm::Session, scdc, Error};
use sex_pdx::serial_record as log;
use super::{vtd_guard::{self, GuardClock}, Bar0};

const LABEL: &str = "[nvidia.i2c.402c]";

pub(super) fn probe(session: &mut Session<'_, '_>, bar0: &mut Bar0, chip: Chip) -> ! {
    match run(session, bar0, chip) {
        Ok(()) => log!("{} complete transactions=0 writes=0", LABEL),
        Err(error) => log!("{} stopped reason={:?} transactions=0 writes=0", LABEL, error),
    }
    super::park()
}

fn run(session: &mut Session<'_, '_>, bar0: &mut Bar0, chip: Chip) -> Result<(), Error> {
    if chip.chipset != 0x174 || session.first_fault().is_some() {
        return Err(Error::Gsp("NV40_I2C inventory requires fault-free GA104 GSP-RM"));
    }
    let baseline = vtd_guard::establish_baseline(session, bar0, LABEL)?;
    log!("{} vtd_baseline did={} drained={} page_zero={} overflows={:?}", LABEL,
        baseline.domain, baseline.drained, baseline.page_zero_reads, baseline.unit_overflows);
    if baseline.drained != 0 || baseline.page_zero_reads != 0 || baseline.unit_overflows != Some(0) {
        return Err(Error::Gsp("NV40_I2C inventory requires zero VT-d faults"));
    }
    let mut clock = GuardClock(baseline, LABEL);
    let info = session.nv402c_port_info(bar0, &mut clock)?;
    clock.check()?;
    let mut implemented = 0;
    let mut ddc = 0;
    let mut valid = 0;
    for (port, flags) in info.iter().copied().enumerate() {
        log!("{} port={} flags={:#04x} implemented={} dcb={} ddc={} valid={}", LABEL,
            port, flags,
            flags & scdc::NV402C_PORT_IMPLEMENTED != 0,
            flags & scdc::NV402C_PORT_DCB_DECLARED != 0,
            flags & scdc::NV402C_PORT_DDC_CHANNEL != 0,
            flags & scdc::NV402C_PORT_VALID != 0);
        implemented += u32::from(flags & scdc::NV402C_PORT_IMPLEMENTED != 0);
        ddc += u32::from(flags & scdc::NV402C_PORT_DDC_CHANNEL != 0);
        valid += u32::from(flags & scdc::NV402C_PORT_VALID != 0);
    }
    log!("{} summary implemented={} ddc={} valid={} transactions=0 writes=0", LABEL,
        implemented, ddc, valid);
    Ok(())
}
