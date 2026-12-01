// SPDX-License-Identifier: GPL-3.0-only
//! Sample the first GA104 boot's VT-d counters without changing fault policy.

use core::sync::atomic::Ordering;
use sex_gpu_nv::{boot::Wait, Clock};
use sex_pdx::{dma_lend::{self, VtdFaultCounts}, serial_record as log};

use super::{rdtsc, Tsc, TSC_PER_US};

const INTERVAL_US: u32 = 4_000;
const PERIOD_US: u64 = 250_000;
const RECORDS_PER_PHASE: u8 = 8;

#[derive(Clone, Copy, Default)]
struct PhaseSamples {
    emitted: u8,
    exit_sampled: bool,
    last: Option<(u64, Result<VtdFaultCounts, u64>)>,
}

pub(super) struct SampleClock {
    enabled: bool,
    started: u64,
    cycles_per_us: u64,
    phase: Wait,
    phase_started: u64,
    sampled_at: Option<u64>,
    samples: [PhaseSamples; Wait::COUNT],
}

impl SampleClock {
    pub(super) fn new(enabled: bool) -> Self {
        let now = rdtsc();
        Self {
            enabled, started: now, phase_started: now,
            cycles_per_us: TSC_PER_US.load(Ordering::Relaxed),
            phase: Wait::Prelude, sampled_at: None,
            samples: [PhaseSamples::default(); Wait::COUNT],
        }
    }

    fn remaining(&self) -> bool {
        self.enabled && self.samples[self.phase as usize].emitted < RECORDS_PER_PHASE
    }

    fn sample(&mut self, now: u64, edge: Option<&str>) {
        if !self.remaining() { return; }
        if edge.is_none() && self.sampled_at.is_some_and(|at| {
            now.wrapping_sub(at) < u64::from(INTERVAL_US) * self.cycles_per_us
        }) {
            return;
        }

        let current = dma_lend::drained_vtd_fault_counts();
        self.sampled_at = Some(now);
        let samples = &mut self.samples[self.phase as usize];
        if samples.last.is_some_and(|(at, last)| {
            last == current && now.wrapping_sub(at) < PERIOD_US * self.cycles_per_us
        }) {
            return;
        }

        samples.last = Some((now, current));
        samples.emitted += 1;
        let elapsed_us = now.wrapping_sub(self.started) / self.cycles_per_us;
        let phase_us = now.wrapping_sub(self.phase_started) / self.cycles_per_us;
        let point = edge.unwrap_or("wait");
        match current {
            Ok(counts) => log!("[nvidia.gsp.vtd_sample] phase={} point={} boot_us={} phase_us={} did={} drained={} zero={} other={} overflows={:?}",
                self.phase.name(), point, elapsed_us, phase_us, counts.domain, counts.drained,
                counts.page_zero_reads, counts.drained.saturating_sub(counts.page_zero_reads), counts.unit_overflows),
            Err(status) => log!("[nvidia.gsp.vtd_sample] phase={} point={} boot_us={} phase_us={} status={}",
                self.phase.name(), point, elapsed_us, phase_us, status),
        }
    }

    pub(super) fn finish(&mut self) {
        self.sample(rdtsc(), Some("return"));
    }
}

impl Clock for SampleClock {
    fn delay_us(&mut self, mut us: u32) {
        // Long sequencer delays also get sampled. Every chunk still waits its
        // full requested interval. A phase whose log is full uses plain TSC.
        while us > INTERVAL_US && self.remaining() {
            self.sample(rdtsc(), None);
            Tsc.delay_us(INTERVAL_US);
            us -= INTERVAL_US;
        }
        Tsc.delay_us(us);
        if self.remaining() {
            self.sample(rdtsc(), None);
        }
    }

    fn boot_wait(&mut self, phase: Wait) {
        if !self.enabled { return; }
        let first = self.samples[phase as usize].last.is_none();
        let prior = &mut self.samples[self.phase as usize];
        if self.phase != phase && !prior.exit_sampled {
            // Bound the first exit even for a short sequencer. Repeated
            // visits share the regular polling cadence.
            prior.exit_sampled = true;
            self.sample(rdtsc(), Some("leave"));
        }
        let now = rdtsc();
        self.phase = phase;
        self.phase_started = now;
        self.sample(now, first.then_some("enter"));
    }
}
