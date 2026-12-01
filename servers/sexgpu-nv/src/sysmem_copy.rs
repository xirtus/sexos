// SPDX-License-Identifier: GPL-3.0-only
//! The opt-in first C7B5 copy keeps the entire BOOT DMA pool pinned.
use sex_gpu_nv::{boot::{self, Report}, channel::HostCopyChannels, chip::Chip,
    copy_dma::{Verification, COPY_BYTES}, copy_probe::{self, CoherentConfig},
    fifo::CopyRoute, rm::{self, Session, StaticInfo}, Clock, Dma, Error, Mmio};
use sex_pdx::{device, dma_lend::{self, VtdFaultCounts}, nvidia_gpu as n, serial_record as log};

use super::{park, reject_unimplemented_requests, Bar0, Tsc};

const QUIET_MS: u64 = 250;
const PREFLIGHT_MS: u64 = 5_000;
const COPY_TIMEOUT_MS: u64 = 2_000;
const TIMER_SLICE_MS: u64 = 10;
const EVENT_BUDGET: u32 = 64;

fn snapshot() -> Result<VtdFaultCounts, Error> {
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
        log!("[nvidia.copy.sysmem] vtd did={} drained={} classified_zero={}",
            counters.domain, counters.drained, counters.page_zero_reads);
        return Err(Error::Gsp("VT-d faults outside classified page-zero reads"));
    }
    Ok(counters)
}

struct GuardClock(VtdFaultCounts);

impl GuardClock {
    fn check(&self) -> Result<(), Error> {
        if snapshot()? != self.0 {
            return Err(Error::Gsp("new VT-d fault during copy diagnostic"));
        }
        Ok(())
    }

    fn pause(&self) -> Result<(), Error> {
        reject_unimplemented_requests();
        sex_pdx::sys_wait_self_ticks(TIMER_SLICE_MS).map_err(|_| Error::Gsp("copy diagnostic timer failed"))?;
        self.check()
    }
}

impl Clock for GuardClock {
    fn delay_us(&mut self, us: u32) {
        if let Err(error) = self.check() {
            // An RM reply is outstanding. Park without issuing further RPCs.
            log!("[nvidia.copy.sysmem] stopped waiting_for_rm reason={:?} pool=retained", error);
            park();
        }
        Tsc.delay_us(us);
    }
}

fn check_events(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
) -> Result<(), Error> {
    if session.poll_events(bar0, clock, EVENT_BUDGET)? == EVENT_BUDGET || session.first_fault().is_some() {
        return Err(Error::Gsp("RM fault or event backlog during copy diagnostic"));
    }
    clock.check()
}

fn establish_baseline(session: &mut Session<'_, '_>, bar0: &mut Bar0) -> Result<VtdFaultCounts, Error> {
    let started = sex_pdx::get_ticks();
    let mut stable_since = started;
    let mut baseline = snapshot()?;
    loop {
        if session.poll_events(bar0, &mut Tsc, EVENT_BUDGET)? == EVENT_BUDGET || session.first_fault().is_some() {
            return Err(Error::Gsp("RM fault or event backlog before copy diagnostic"));
        }
        let now = sex_pdx::get_ticks();
        let current = snapshot()?;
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
        sex_pdx::sys_wait_self_ticks(TIMER_SLICE_MS).map_err(|_| Error::Gsp("copy diagnostic timer failed"))?;
    }
}

fn select_route(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
    info: &StaticInfo, chip: Chip, requested: Option<u8>,
) -> Result<CopyRoute, Error> {
    let mut routes = [const { None::<CopyRoute> }; n::COPY_ENGINE_COUNT as usize];
    let mut base = 0;
    loop {
        let page = session.fifo_devices(bar0, clock, info, base)?;
        for route in page.copy_routes() {
            let index = route.index as usize;
            if routes[index].is_some() || routes.iter().flatten().any(|other| {
                other.descriptor == route.descriptor
                    || (other.runlist == route.runlist) != (other.runlist_base == route.runlist_base)
            }) {
                return Err(Error::Gsp("conflicting R535 copy route identity"));
            }
            routes[index] = Some(route);
        }
        let Some(next) = page.next_base() else { break };
        base = next;
    }
    for route in routes.into_iter().flatten()
        .filter(|route| requested.is_none_or(|index| route.index == u32::from(index)))
    {
        let caps = match session.physical_copy_caps(bar0, clock, info, &route) {
            Ok(caps) => caps,
            Err(Error::Rm { status, .. }) => {
                log!("[nvidia.copy.sysmem] ce={} unavailable rm_status={:#x}", route.index, status);
                continue;
            }
            Err(error) => return Err(error),
        };
        if caps.supports_async_sysmem_copy() && route.ga104_geometry(bar0, chip).is_ok() {
            return Ok(route); // Automatic selection prefers the lowest qualified CE.
        }
    }
    Err(Error::Gsp(match requested {
        Some(_) => "requested copy engine is not a qualified asynchronous sysmem route",
        None => "no qualified asynchronous sysmem copy route",
    }))
}

const BATCH_PASSES: u16 = 2;
const EPOCH_PASSES: u16 = 4;

pub(super) struct Sweep<'dma> {
    tail: Option<Dma<'dma>>,
    host: HostCopyChannels,
    next: u16,
    baseline: Option<VtdFaultCounts>,
}

impl<'dma> Sweep<'dma> {
    /// Construct once, before any channel allocations in the exclusive GPU epoch.
    pub(super) fn new(tail: Dma<'dma>) -> Self {
        Self { tail: Some(tail), host: unsafe { HostCopyChannels::new() }, next: 0, baseline: None }
    }

    pub(super) fn can_run_batch(&self) -> bool {
        self.tail.is_some() && self.next + BATCH_PASSES <= EPOCH_PASSES
    }

    pub(super) fn run_batch(
        &mut self, session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report,
        chip: Chip, info: &StaticInfo, vendor: u16, product: u16, bars: n::Bars, request: n::SweepRequest,
    ) -> Result<(), Error> {
        if !self.can_run_batch() {
            return Err(Error::Gsp("copy sweep budget exhausted or prior result uncertain"));
        }
        let seed = request.seed;
        self.run_payloads(session, bar0, report, chip, info, vendor, product, bars, &[seed, seed ^ 0xff], request.engine)
    }

    fn run_payloads(
        &mut self, session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report,
        chip: Chip, info: &StaticInfo, vendor: u16, product: u16, bars: n::Bars, payloads: &[u8],
        engine: Option<u8>,
    ) -> Result<(), Error> {
        // Do not restore the suffix on any error. The underlying BOOT lease
        // stays held, including any prefixes used by previous passes.
        let tail = self.tail.take().ok_or(Error::Gsp("missing copy sweep tail"))?;
        self.tail = Some(self.execute_batch(session, bar0, report, chip, info, vendor, product, bars, tail, payloads, engine)?);
        Ok(())
    }

    fn execute_batch(
        &mut self, session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report,
        chip: Chip, info: &StaticInfo, vendor: u16, product: u16, bars: n::Bars,
        mut tail: Dma<'dma>, payloads: &[u8], engine: Option<u8>,
    ) -> Result<Dma<'dma>, Error> {
        let lease = device::at_slot(n::SLOT).ok_or(Error::Gsp("missing NVIDIA BOOT PCI lease"))?;
        if vendor != 0x10de || !sex_gpu_nv::chip::GA104_LAPTOP_IDS.contains(&product)
            || lease.vendor != vendor || lease.device != product || lease.class >> 16 != 3
            || lease.bus != bars.bus || (lease.dev << 3 | lease.func) != bars.devfn
            || chip.chipset != 0x174 || report.chipset != chip.chipset || report.boot0 != chip.boot0
            || bar0.read(sex_gpu_nv::regs::PMC_BOOT_0) != chip.boot0
            || boot::FW_VERSION != "535.113.01" || !report.init_done || report.unloaded_wpr2
            || report.boot_fault_seen || session.first_fault().is_some()
            || !info.vbios_valid || info.fb_length != report.fb_size
        {
            return Err(Error::Gsp("unqualified fresh GA104/R535 identity or prior firmware fault"));
        }

        let mut clock = GuardClock(match self.baseline {
            Some(existing) => {
                let mut clock = GuardClock(existing);
                let start = sex_pdx::get_ticks();
                loop {
                    check_events(session, bar0, &mut clock)?;
                    if sex_pdx::get_ticks().wrapping_sub(start) >= QUIET_MS { break; }
                    clock.pause()?;
                }
                existing
            }
            None => {
                let initial = establish_baseline(session, bar0)?;
                self.baseline = Some(initial);
                initial
            }
        });
        let baseline = clock.0;
        log!("[nvidia.copy.sysmem] vtd did={} stable_drained={} classified_zero={} quiet_ms={} unit_overflows={}",
            baseline.domain, baseline.drained, baseline.page_zero_reads, QUIET_MS,
            baseline.unit_overflows.unwrap());

        let classes = session.device_classes(bar0, &mut clock, rm::CLIENT, rm::DEVICE)?;
        if !classes.entries().contains(&0xc56f) || !classes.entries().contains(&0xc7b5) {
            return Err(Error::Gsp("R535 did not report both C56F and C7B5"));
        }
        let route = select_route(session, bar0, &mut clock, info, chip, engine)?;
        let method_bytes = session.copy_fault_method_buffer_size(bar0, &mut clock, info)?;
        if method_bytes == 0 {
            return Err(Error::Gsp("R535 returned an empty copy method buffer"));
        }

        for &payload_seed in payloads {
            // A later run cannot reuse any USERD key, handle or DMA prefix.
            tail = run_pass(session, bar0, &mut clock, chip, &route, &mut self.host,
                self.next, method_bytes, tail, payload_seed)?;
            self.next += 1;
        }
        Ok(tail)
    }
}

/// The original boot-time diagnostic submits exactly once.
#[cfg(not(feature = "diagnostic-sysmem-sweep"))]
pub(super) fn run(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report, chip: Chip, info: &StaticInfo,
    vendor: u16, product: u16, bars: n::Bars, tail: Dma<'_>,
) -> Result<(), Error> {
    Sweep::new(tail).run_payloads(session, bar0, report, chip, info, vendor, product, bars, &[0xb7], None)
}

fn run_pass<'dma>(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
    chip: Chip, route: &CopyRoute, host: &mut HostCopyChannels, ordinal: u16, method_bytes: u32,
    tail: Dma<'dma>, seed: u8,
) -> Result<Dma<'dma>, Error> {
    // Nouveau v6.13 creates an empty host USERD-page allocator and chooses
    // unused keys sequentially. The allocator retains every used key.
    // A live CHRAM record is a veto; the fixed C56F allocation is the grant.
    let chid = ordinal * 8; // first slot of each exclusive USERD page key
    if route.ga104_channel_state(bar0, chip, chid)? != 0 {
        return Err(Error::Gsp("candidate host channel ID has nonzero CHRAM"));
    }
    let channel = host.reserve(bar0, chip, route, chid)?;
    // R535 alloc_channel.h: a standalone C56F uses the default runqueue.
    let config = CoherentConfig {
        vaspace: 0x90fe_0002 + u32::from(ordinal), channel, runqueue: 0,
        copy_object: 0x0000_7777 + u32::from(ordinal),
        method_bytes, window: 0x0040_0000 + u64::from(ordinal) * sex_gpu_nv::copy_vm::WINDOW_BYTES,
    };
    check_events(session, bar0, clock)?;
    log!("[nvidia.copy.sysmem] prepare pass={} ce={} runlist={} chid={} seed={:#x} runqueue=0 method_bytes={} tail_bytes={}",
        ordinal, route.index, route.runlist, chid, seed, method_bytes, tail.len());

    // _start carves this exclusive coherent tail from the held BOOT DMA
    // region. Both this path and any asynchronous timeout retain the pool.
    let (prepared, unused) = unsafe { copy_probe::prepare_coherent_seeded(session, bar0, clock, config, tail, seed) }
        .map_err(|failure| {
            log!("[nvidia.copy.sysmem] prepare_failed stage={:?} reason={:?}", failure.stage, failure.error);
            failure.error
        })?;
    check_events(session, bar0, clock)?;
    let probe = unsafe { prepared.publish(session, bar0, clock) }.map_err(|failure| failure.error)?;
    log!("[nvidia.copy.sysmem] submitted ce={} chid={} entries=1 bytes={}", route.index, chid, COPY_BYTES);
    let start = sex_pdx::get_ticks();
    loop {
        clock.check()?;
        match probe.completion(session, bar0, clock)? {
            Verification::Complete => break,
            Verification::DataMismatch => return Err(Error::Gsp("coherent copy data mismatch")),
            Verification::GuardChanged => return Err(Error::Gsp("coherent copy changed guard bytes")),
            Verification::Pending => {}
        }
        if sex_pdx::get_ticks().wrapping_sub(start) >= COPY_TIMEOUT_MS {
            return Err(Error::Gsp("coherent copy completion timed out"));
        }
        clock.pause()?;
    }
    clock.check()?;
    log!("[nvidia.copy.sysmem] fence gp_get=1 gp_put=1 value={:#x} bytes={} guards=verified",
        copy_probe::FENCE_TOKEN, COPY_BYTES);
    log!("[nvidia.copy.sysmem] terminal_sys_fence value={:#x}", copy_probe::TERMINAL_FENCE_TOKEN);
    let retired = unsafe { probe.request_completed_retirement(session, bar0, clock) }?;
    // RM_FREE already checked the client and object. Keep both reply forms
    // inside Spindle's 158-byte hardware-report limit.
    let object = |reply| match reply {
        rm::FreeReply::HeaderOnly => None,
        rm::FreeReply::Object { object, .. } => Some(object),
    };
    log!("[nvidia.copy.sysmem] stop cmd=0xa06f0112 b_immediate=0 ack=ok copy_free={:?} channel_free={:?}",
        object(retired.channel_close.copy_object), object(retired.channel_close.channel));

    // The STOP/FREE receipt is not proof of a drained PCIe fabric. Leave
    // VAS, USERD, PDB and all DMA memory held even on success.
    let stop = sex_pdx::get_ticks();
    loop {
        check_events(session, bar0, clock)?;
        if sex_pdx::get_ticks().wrapping_sub(stop) >= QUIET_MS { break; }
        clock.pause()?;
    }
    Ok(unused)
}
