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
    let counters = dma_lend::vtd_fault_counts()
        .map_err(|_| Error::Gsp("Intel VT-d fault classification unavailable"))?;
    if counters.unit_overflows.is_none() {
        return Err(Error::Gsp("Intel VT-d unit overflow count unavailable"));
    }
    let binding = dma_lend::info();
    if !binding.active || binding.domain == 0 || binding.domain != counters.domain
        || binding.pages_lent != 0 || binding.faults != counters.drained
    {
        return Err(Error::Gsp("unstable VT-d domain or DMA loan state"));
    }
    if counters.drained != counters.page_zero_reads {
        log!("{} vtd did={} drained={} classified_zero={}",
            label, counters.domain, counters.drained, counters.page_zero_reads);
        return Err(Error::Gsp("VT-d faults outside classified page-zero reads"));
    }
    Ok(counters)
}

pub(super) struct GuardClock(pub(super) VtdFaultCounts, pub(super) &'static str);

impl GuardClock {
    pub(super) fn check(&self) -> Result<(), Error> {
        if snapshot(self.1)? != self.0 {
            return Err(Error::Gsp("VT-d counters changed during GPU diagnostic"));
        }
        Ok(())
    }

    pub(super) fn pause(&self) -> Result<(), Error> {
        reject_unimplemented_requests();
        sex_pdx::sys_wait_self_ticks(TIMER_SLICE_MS).map_err(|_| Error::Gsp("GPU diagnostic timer failed"))?;
        self.check()
    }
}

impl Clock for GuardClock {
    fn checkpoint(&mut self) -> Result<(), Error> { self.check() }

    fn delay_us(&mut self, us: u32) {
        if let Err(error) = self.check() {
            // An RM reply is outstanding. Park without issuing further RPCs.
            log!("{} stopped waiting_for_rm reason={:?} pool=retained", self.1, error);
            park();
        }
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
    let mut stable_since = started;
    let mut baseline = snapshot(label)?;
    loop {
        if session.poll_events(bar0, &mut Tsc, EVENT_BUDGET)? == EVENT_BUDGET || session.first_fault().is_some() {
            return Err(Error::Gsp("RM fault or event backlog before GPU diagnostic"));
        }
        let now = sex_pdx::get_ticks();
        let current = snapshot(label)?;
        if current != baseline {
            baseline = current;
            stable_since = now;
        }
        if now.wrapping_sub(stable_since) >= QUIET_MS {
            return Ok(baseline);
        }
        if now.wrapping_sub(started) >= PREFLIGHT_MS {
            return Err(Error::Gsp("VT-d did not reach a quiet preflight window"));
        }
        reject_unimplemented_requests();
        sex_pdx::sys_wait_self_ticks(TIMER_SLICE_MS).map_err(|_| Error::Gsp("GPU diagnostic timer failed"))?;
    }
}
