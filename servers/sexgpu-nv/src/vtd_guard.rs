// SPDX-License-Identifier: GPL-3.0-only
//! Shared classified VT-d and RM event guards for opt-in GPU diagnostics.

use sex_gpu_nv::{rm::Session, Clock, Error};
use sex_pdx::{dma_lend::{self, VtdFaultCounts}, serial_record as log};

use super::{park, reject_unimplemented_requests, Bar0, Tsc};

pub(super) const QUIET_MS: u64 = 250;
const PREFLIGHT_MS: u64 = 5_000;
const TIMER_SLICE_MS: u64 = 10;
const EVENT_BUDGET: u32 = 64;

pub(super) fn snapshot(label: &str) -> Result<VtdFaultCounts, Error> {
    drained_snapshot(label)?.ok_or(Error::Gsp("VT-d fault record pending during GPU diagnostic"))
}

fn drained_snapshot(label: &str) -> Result<Option<VtdFaultCounts>, Error> {
    let counters = match dma_lend::drained_vtd_fault_counts() {
        Ok(counters) => counters,
        Err(dma_lend::VTD_PENDING) => return Ok(None),
        Err(dma_lend::VTD_ACTIVE_LOANS) => return Err(Error::Gsp("VT-d DMA loans are active")),
        Err(_) => return Err(Error::Gsp("Intel VT-d drained fault classification unavailable")),
    };
    if counters.unit_overflows.is_none() {
        return Err(Error::Gsp("Intel VT-d unit overflow count unavailable"));
    }
    if counters.domain == 0 {
        return Err(Error::Gsp("invalid VT-d DMA domain"));
    }
    if counters.drained != counters.page_zero_reads {
        log!("{} vtd did={} drained={} classified_zero={}",
            label, counters.domain, counters.drained, counters.page_zero_reads);
        return Err(Error::Gsp("VT-d faults outside classified page-zero reads"));
    }
    Ok(Some(counters))
}

pub(super) struct GuardClock(pub(super) VtdFaultCounts, pub(super) &'static str);

impl GuardClock {
    pub(super) fn check(&self) -> Result<(), Error> {
        let current = snapshot(self.1)?;
        if current != self.0 {
            log!("{} vtd_changed did={}->{} drained={}->{} zero={}->{} pfo={:?}->{:?}",
                self.1, self.0.domain, current.domain, self.0.drained, current.drained,
                self.0.page_zero_reads, current.page_zero_reads,
                self.0.unit_overflows, current.unit_overflows);
            return Err(Error::Gsp("VT-d counters changed during GPU diagnostic"));
        }
        Ok(())
    }

    pub(super) fn pause(&self) -> Result<(), Error> {
        self.pause_for(TIMER_SLICE_MS)
    }

    pub(super) fn pause_for(&self, ticks: u64) -> Result<(), Error> {
        reject_unimplemented_requests();
        self.wait_for(ticks)
    }

    /// The active NVK dispatcher owns PD53 while waiting for completion.
    #[cfg(any(feature = "nvk-submit-service", feature = "nvk-resource-v2-plan"))]
    pub(super) fn wait(&self) -> Result<(), Error> {
        self.wait_for(TIMER_SLICE_MS)
    }

    fn wait_for(&self, ticks: u64) -> Result<(), Error> {
        sex_pdx::sys_wait_self_ticks(ticks).map_err(|_| Error::Gsp("GPU diagnostic timer failed"))?;
        self.check()
    }
}

impl Clock for GuardClock {
    fn checkpoint(&mut self) -> Result<(), Error> { self.check() }

    fn delay_us(&mut self, us: u32) {
        if let Err(error) = self.check() {
            #[cfg(feature = "diagnostic-ce2-irq-msi")]
            let _ = sex_pdx::device::irq_mask(sex_pdx::nvidia_gpu::SLOT, 0);
            #[cfg(all(feature = "diagnostic-sysmem-sweep", not(feature = "diagnostic-gsp-reload")))]
            super::copy_status::stop(error);
            // An RM reply is outstanding. Park without issuing further RPCs.
            log!("{} stopped waiting_for_rm reason={:?} pool=retained", self.1, error);
            park();
        }
        #[cfg(all(feature = "diagnostic-sysmem-sweep", not(feature = "diagnostic-gsp-reload")))]
        super::copy_status::poll_waiting();
        Tsc.delay_us(us);
    }
}

pub(super) fn check_events(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
) -> Result<(), Error> {
    if session.poll_events(bar0, clock, EVENT_BUDGET)? == EVENT_BUDGET || session.first_fault().is_some() {
        return Err(Error::Gsp("RM fault or event backlog during GPU diagnostic"));
    }
    clock.check()
}

pub(super) fn establish_baseline(session: &mut Session<'_, '_>, bar0: &mut Bar0, label: &str) -> Result<VtdFaultCounts, Error> {
    let started = sex_pdx::get_ticks();
    let mut candidate = None;
    loop {
        if session.poll_events(bar0, &mut Tsc, EVENT_BUDGET)? == EVENT_BUDGET || session.first_fault().is_some() {
            return Err(Error::Gsp("RM fault or event backlog before GPU diagnostic"));
        }
        let current = drained_snapshot(label)?;
        let now = sex_pdx::get_ticks();
        match (current, candidate) {
            (Some(current), Some((previous, since))) if current == previous => {
                if now.wrapping_sub(since) >= QUIET_MS {
                    return Ok(current);
                }
            }
            (current, _) => candidate = current.map(|counts| (counts, now)),
        }
        if now.wrapping_sub(started) >= PREFLIGHT_MS {
            return Err(Error::Gsp("VT-d did not reach a quiet preflight window"));
        }
        reject_unimplemented_requests();
        sex_pdx::sys_wait_self_ticks(TIMER_SLICE_MS).map_err(|_| Error::Gsp("GPU diagnostic timer failed"))?;
    }
}
