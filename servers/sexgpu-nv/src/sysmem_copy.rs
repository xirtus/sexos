// SPDX-License-Identifier: GPL-3.0-only
//! The opt-in C7B5 copy diagnostic keeps the entire BOOT DMA pool pinned.
#[cfg(all(feature = "diagnostic-ce2-same-channel", feature = "diagnostic-ce2-irq-source"))]
compile_error!("same-channel CE2 diagnostic requires the IRQ source experiment to be disabled");
use sex_gpu_nv::{boot::{self, Report}, channel::HostCopyChannels, chip::Chip,
    copy_dma::{Verification, COPY_BYTES}, copy_probe::{self, CoherentConfig, Retired},
    fifo::CopyRoute, rm::{self, Session, StaticInfo}, Dma, Error, Mmio};
use sex_pdx::{device, dma_lend::VtdFaultCounts, nvidia_gpu as n, serial_record as log};

use super::{vtd_guard::{self, check_events, GuardClock, QUIET_MS}, Bar0};

#[cfg(feature = "diagnostic-sysmem-sweep")]
use super::copy_status;

#[cfg(feature = "diagnostic-vram-roundtrip")]
use sex_gpu_nv::{copy_dma::CopyPayload, display_vram::DisplayVram,
    memory_list::{self, RegisteredCopyPage, RegisteredCopyVram}};

const COPY_TIMEOUT_MS: u64 = 2_000;
#[cfg(feature = "diagnostic-vram-roundtrip")]
pub(super) const LABEL: &str = "[nvidia.copy.vram]";
#[cfg(not(feature = "diagnostic-vram-roundtrip"))]
pub(super) const LABEL: &str = "[nvidia.copy.sysmem]";

fn select_route(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
    info: &StaticInfo, chip: Chip, requested: Option<u8>,
) -> Result<Option<CopyRoute>, Error> {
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
                log!("{} ce={} unavailable rm_status={:#x}", LABEL, route.index, status);
                continue;
            }
            Err(error) => return Err(error),
        };
        if caps.supports_async_sysmem_copy() && route.ga104_geometry(bar0, chip).is_ok() {
            return Ok(Some(route)); // Automatic selection prefers the lowest qualified CE.
        }
    }
    Ok(None)
}

const BATCH_PASSES: u16 = 2;
const EPOCH_PASSES: u16 = 4;

#[cfg(feature = "diagnostic-vram-roundtrip")]
const VRAM_SEEDS: [u8; 2] = [0xb7, 0x48];
#[cfg(feature = "diagnostic-copy-second-epoch")]
const SECOND_EPOCH_SEEDS: [u8; 2] = [0x39, 0xe2];
#[cfg(feature = "diagnostic-ce2-irq-masked-arm")]
const IRQ_PASS: u16 = 0;
#[cfg(all(feature = "diagnostic-ce2-irq-source", not(feature = "diagnostic-ce2-irq-masked-arm")))]
const IRQ_PASS: u16 = 1;
#[cfg(feature = "diagnostic-ce2-irq-source")]
fn irq_pass(ordinal: u16) -> bool {
    ordinal == IRQ_PASS || (cfg!(feature = "diagnostic-ce2-irq-msi-repeat") && ordinal == 1)
}
#[cfg(feature = "diagnostic-vram-roundtrip-long")]
const VRAM_LONG_BYTES: usize = sex_gpu_nv::copy_dma::MAX_COPY_BYTES;

pub(super) enum BatchOutcome {
    Complete,
    UnsupportedEngine,
}

pub(super) struct Sweep<'dma> {
    tail: Option<Dma<'dma>>,
    fence_epoch: u16,
    // Keep the VAS and all per-channel backing reachable after STOP/FREE.
    // This is still not permission to free either before qualified teardown.
    retired: [Option<Retired<'dma>>; EPOCH_PASSES as usize],
    host: HostCopyChannels,
    next: u16,
    baseline: Option<VtdFaultCounts>,
    #[cfg(feature = "diagnostic-vram-roundtrip")]
    vram: DisplayVram,
    #[cfg(feature = "diagnostic-vram-roundtrip")]
    registration: Option<RegisteredCopyVram>,
    #[cfg(feature = "diagnostic-vram-roundtrip")]
    framebuffer_disjoint: Option<bool>,
}

impl<'dma> Sweep<'dma> {
    /// Construct once, before any channel allocations in the exclusive GPU epoch.
    pub(super) fn new(tail: Dma<'dma>) -> Self {
        Self {
            tail: Some(tail), fence_epoch: 0, retired: core::array::from_fn(|_| None),
            host: unsafe { HostCopyChannels::new() }, next: 0, baseline: None,
            #[cfg(feature = "diagnostic-vram-roundtrip")]
            vram: DisplayVram::default(),
            #[cfg(feature = "diagnostic-vram-roundtrip")]
            registration: None,
            #[cfg(feature = "diagnostic-vram-roundtrip")]
            framebuffer_disjoint: None,
        }
    }

    #[cfg(feature = "diagnostic-copy-second-epoch")]
    pub(super) fn new_after_reset(tail: Dma<'dma>) -> Self {
        let mut sweep = Self::new(tail);
        sweep.fence_epoch = 1;
        sweep
    }

    #[cfg(feature = "diagnostic-copy-elf-swap")]
    pub(super) fn new_for_firmware_epoch(tail: Dma<'dma>, epoch: u64) -> Result<Self, Error> {
        if !(1..=3).contains(&epoch) {
            return Err(Error::Gsp("ELF swap copy requires firmware epoch 1..3"));
        }
        let mut sweep = Self::new(tail);
        sweep.fence_epoch = (epoch - 1) as u16;
        Ok(sweep)
    }

    pub(super) fn can_run_batch(&self) -> bool {
        self.tail.is_some() && self.next + BATCH_PASSES <= EPOCH_PASSES
    }

    /// Consume the retired first-generation host owner after the kernel has
    /// proven FLR, BAR0, VT-d detach/reattach and a new same-PD epoch token.
    /// The unused DMA suffix is disjoint from every first-generation fence.
    #[cfg(feature = "diagnostic-copy-second-epoch")]
    pub(super) fn into_unused_tail_after_reset(mut self) -> Result<Dma<'dma>, Error> {
        if self.next != 2 || self.retired[..2].iter().any(Option::is_none)
            || self.registration.is_none()
        { return Err(Error::Gsp("first copy epoch not fully retired")); }
        self.tail.take().ok_or(Error::Gsp("missing unused DMA suffix after reset"))
    }

    /// One-shot cooperative VAS and class-0x82 RM teardown experiment after
    /// both verified CE2 copies. Does not free host backing, unload GSP, reset
    /// the GPU or grant a new epoch. An uncertain reply stops further requests.
    #[cfg(feature = "diagnostic-copy-retire-vas")]
    pub(super) fn request_retirement(
        &mut self, session: &mut Session<'_, '_>, bar0: &mut Bar0, bars: n::Bars,
    ) -> Result<(), Error> {
        if self.next != 2 || self.retired[0].is_none() || self.retired[1].is_none()
            || self.retired[2..].iter().any(Option::is_some)
            || self.registration.is_none() || n::bars(n::SLOT) != Ok(bars)
        {
            return Err(Error::Gsp("copy retirement lacks exact two-pass ownership"));
        }
        for retired in self.retired[..2].iter().flatten() {
            if !matches!(retired.channel_close.copy_object, rm::FreeReply::Object { .. })
                || !matches!(retired.channel_close.channel, rm::FreeReply::Object { .. })
            {
                return Err(Error::Gsp("copy retirement lacks identified channel FREE receipts"));
            }
        }
        let baseline = self.baseline.ok_or(Error::Gsp("copy retirement lacks VT-d baseline"))?;
        if baseline.drained != 0 || baseline.page_zero_reads != 0 || baseline.unit_overflows != Some(0) {
            return Err(Error::Gsp("copy retirement requires zero VT-d fault baseline"));
        }
        let mut clock = GuardClock(baseline, LABEL);
        let check_pcie = |phase: &str| -> Result<(), Error> {
            if n::bars(n::SLOT) != Ok(bars) {
                return Err(Error::Gsp("copy retirement PCI BARs changed"));
            }
            let status = n::pcie_status(n::SLOT)
                .map_err(|_| Error::Gsp("copy retirement PCIe status unavailable"))?;
            log!("[nvidia.copy.retire] phase={} bus_master={} pending={}", phase,
                status.bus_master_enabled() as u8, status.transaction_pending() as u8);
            if status.command & sex_pdx::pci_command::MEMORY == 0
                || !status.bus_master_enabled() || status.transaction_pending()
            {
                return Err(Error::Gsp("copy retirement PCIe state changed"));
            }
            Ok(())
        };
        check_events(session, bar0, &mut clock)?;
        check_pcie("pre_vas")?;
        for pass in 0..2 {
            let retired = self.retired[pass].as_mut().unwrap();
            // SAFETY: the sole diagnostic epoch has verified each private
            // GPFIFO GET/PUT, both fences and bytes; STOP, CHRAM idle and both
            // identified object FREE replies preceded a quiet event/PCI window.
            // All DMA and VRAM backing remains pinned on every outcome.
            let receipt = unsafe { retired.request_vas_teardown(session, bar0, &mut clock) }?;
            log!("[nvidia.copy.retire] phase=vas pass={} handle={:#x} free={:?} pool=retained",
                pass, receipt.vaspace, receipt.free);
            let start = sex_pdx::get_ticks();
            loop {
                check_events(session, bar0, &mut clock)?;
                if sex_pdx::get_ticks().wrapping_sub(start) >= QUIET_MS { break; }
                clock.pause()?;
            }
            check_pcie("after_vas")?;
        }
        let registration = self.registration.as_mut().unwrap();
        // SAFETY: both VAS teardowns had identified replies, each channel was
        // closed and idle, no new work can enter this one-shot path, and the
        // bounded post-VAS windows found no PCI or VT-d change.
        let free = unsafe { registration.request_free_after_vas_retirement(session, bar0, &mut clock) }?;
        check_events(session, bar0, &mut clock)?;
        check_pcie("after_registration")?;
        log!("[nvidia.copy.retire] phase=registration handle={:#x} free={:?} pool=retained",
            memory_list::COPY_HANDLE, free);
        Ok(())
    }

    pub(super) fn run_batch(
        &mut self, session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report,
        chip: Chip, info: &StaticInfo, vendor: u16, product: u16, bars: n::Bars, request: n::SweepRequest,
    ) -> Result<BatchOutcome, Error> {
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
    ) -> Result<BatchOutcome, Error> {
        // Do not restore the suffix on any error. The underlying BOOT lease
        // stays held, including any prefixes used by previous passes.
        let tail = self.tail.take().ok_or(Error::Gsp("missing copy sweep tail"))?;
        let (unused, outcome) = self.execute_batch(session, bar0, report, chip, info, vendor, product, bars, tail, payloads, engine)?;
        self.tail = Some(unused);
        Ok(outcome)
    }

    fn execute_batch(
        &mut self, session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report,
        chip: Chip, info: &StaticInfo, vendor: u16, product: u16, bars: n::Bars,
        mut tail: Dma<'dma>, payloads: &[u8], engine: Option<u8>,
    ) -> Result<(Dma<'dma>, BatchOutcome), Error> {
        #[cfg(feature = "diagnostic-sysmem-sweep")]
        copy_status::phase(n::SweepPhase::DeviceCheck);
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

        #[cfg(feature = "diagnostic-sysmem-sweep")]
        copy_status::phase(n::SweepPhase::VtdPreflight);
        let mut clock = GuardClock(match self.baseline {
            Some(existing) => {
                let mut clock = GuardClock(existing, LABEL);
                let start = sex_pdx::get_ticks();
                loop {
                    check_events(session, bar0, &mut clock)?;
                    if sex_pdx::get_ticks().wrapping_sub(start) >= QUIET_MS { break; }
                    clock.pause()?;
                }
                existing
            }
            None => vtd_guard::establish_baseline(session, bar0, LABEL)?,
        }, LABEL);
        let baseline = clock.0;
        log!("{} vtd did={} stable_drained={} classified_zero={} quiet_ms={} unit_overflows={}",
            LABEL, baseline.domain, baseline.drained, baseline.page_zero_reads, QUIET_MS,
            baseline.unit_overflows.unwrap());

        #[cfg(feature = "diagnostic-vram-roundtrip")]
        if !super::copy_preflight::fault_free(baseline.drained, baseline.page_zero_reads, baseline.unit_overflows) {
            return Err(Error::Gsp("VRAM copy requires a fault- and overflow-free VT-d baseline"));
        }

        #[cfg(feature = "diagnostic-sysmem-sweep")]
        copy_status::route_step(n::SweepDetail::ClassList);
        let classes = session.device_classes(bar0, &mut clock, rm::CLIENT, rm::DEVICE)?;
        if !classes.entries().contains(&0xc56f) || !classes.entries().contains(&0xc7b5) {
            return Err(Error::Gsp("R535 did not report both C56F and C7B5"));
        }
        #[cfg(feature = "diagnostic-sysmem-sweep")]
        copy_status::route_step(n::SweepDetail::EngineRoute);
        let Some(route) = select_route(session, bar0, &mut clock, info, chip, engine)? else {
            check_events(session, bar0, &mut clock)?;
            if engine.is_some() {
                // Only read-only queries ran. The next request can use the
                // same channel ordinal and untouched DMA tail.
                return Ok((tail, BatchOutcome::UnsupportedEngine));
            }
            return Err(Error::Gsp("no qualified asynchronous sysmem copy route"));
        };
        #[cfg(feature = "diagnostic-sysmem-sweep")]
        copy_status::route_step(n::SweepDetail::MethodBuffer);
        let method_bytes = session.copy_fault_method_buffer_size(bar0, &mut clock, info)?;
        if method_bytes == 0 {
            return Err(Error::Gsp("R535 returned an empty copy method buffer"));
        }

        #[cfg(feature = "diagnostic-ce2-irq-source")]
        let irq_route = {
            let table = session.interrupt_table(bar0, &mut clock, info)?;
            let irq_route = table.ga104_ce2_nonstall()?;
            #[cfg(feature = "diagnostic-ce2-irq-masked-arm")]
            {
                let gsp_stall = table.ga104_gsp_route()?.stall();
                #[cfg(feature = "diagnostic-ce2-irq-group0-arm")]
                if gsp_stall != 155 {
                    return Err(Error::Gsp("group0 CE2 probe requires x17 R535 GSP vector 155"));
                }
                log!("[nvidia.irq.ce2_arm] phase=route gsp_stall={} ce2_nonstall={}",
                    gsp_stall, irq_route.vector());
                // R535's seven category ranges can classify subtrees, but
                // they do not by themselves assign each raw vector an owner.
                // Preserve all seven pairs for the later Linux IRQ diff.
                for (category, (start, end)) in table.subtree_ranges().enumerate() {
                    log!("[nvidia.irq.ce2_arm] phase=subtree_category idx={} start={:#x} end={:#x}",
                        category, start, end);
                }
                // Include otherwise omitted Engine::Other rows. Leaf 5/6
                // ownership cannot be inferred from GSP/CE2 alone.
                for entry in table.entries() {
                    if (128..224).contains(&entry.stall) || (128..224).contains(&entry.nonstall) {
                        log!("[nvidia.irq.ce2_arm] phase=route_row idx={} stall={:#x} nonstall={:#x}",
                            entry.engine_idx, entry.stall, entry.nonstall);
                    }
                }
            }
            if irq_route.vector() != 7 || route.index != 2 {
                return Err(Error::Gsp("unexpected CE2 nonstall source for IRQ diagnostic"));
            }
            irq_route
        };

        #[cfg(feature = "diagnostic-vram-roundtrip")]
        {
            if route.index != 2 || route.runlist != 1 || self.next != 0
                || n::bars(n::SLOT) != Ok(bars)
            {
                return Err(Error::Gsp("VRAM copy requires the verified CE2 runlist and fresh epoch"));
            }
            #[cfg(feature = "diagnostic-ce2-irq-masked-arm")]
            #[cfg(not(feature = "diagnostic-ce2-irq-msi-repeat"))]
            if payloads != [VRAM_SEEDS[0]] {
                return Err(Error::Gsp("masked CE2 arm requires exactly one fresh copy pass"));
            }
            #[cfg(feature = "diagnostic-ce2-irq-msi-repeat")]
            if payloads != VRAM_SEEDS
                && !(cfg!(feature = "diagnostic-copy-second-epoch")
                    && payloads == [0x39, 0xe2]) {
                return Err(Error::Gsp("repeated CE2 MSI requires exactly two fresh copy passes"));
            }
            #[cfg(not(feature = "diagnostic-ce2-irq-masked-arm"))]
            if payloads != VRAM_SEEDS {
                return Err(Error::Gsp("VRAM copy requires the verified two-pass seeds"));
            }
            // SAFETY: this standalone branch has the sole fresh GPU lease;
            // it shares the same boot framebuffer and head checks as v104.
            let reservation = unsafe {
                super::vram_memlist::reserve(session, bar0, &mut clock, report,
                    chip, info, self.framebuffer_disjoint, &mut self.vram)
            }?;
            let extent = reservation.extent();
            log!("{} register class={:#x} handle={:#x} addr={:#x} bytes={}",
                LABEL, memory_list::CLASS, memory_list::COPY_HANDLE, extent.addr, extent.size);
            // SAFETY: the fresh, exclusive epoch owns this extent and handle.
            // Nothing frees either after mapping, including preparation failure.
            let (registered, reply) =
                unsafe { RegisteredCopyVram::register(session, bar0, &mut clock, reservation) }?;
            // Retain the registration token even if a later event or copy
            // phase fails. The DisplayVram owner holds the physical extent.
            self.registration = Some(registered);
            check_events(session, bar0, &mut clock)?;
            log!("{} registered handle={:#x} reply={:?}", LABEL, memory_list::COPY_HANDLE, reply);
        }

        self.baseline = Some(baseline);
        for &payload_seed in payloads {
            // A later run cannot reuse any USERD key, handle or DMA prefix.
            #[cfg(feature = "diagnostic-ce2-irq-masked-arm")]
            let mut arm_attempted = false;
            #[cfg(feature = "diagnostic-ce2-irq-msi")]
            let mut msi_attempted = false;
            #[cfg(feature = "diagnostic-vram-roundtrip")]
            let page = self.registration.as_mut()
                .ok_or(Error::Gsp("missing retained copy VRAM registration"))?
                .reserve_page()?;
            let pass = run_pass(session, bar0, &mut clock, chip, &route, &mut self.host,
                self.next, self.fence_epoch, method_bytes, tail, payload_seed,
                #[cfg(feature = "diagnostic-vram-roundtrip")]
                page,
                #[cfg(feature = "diagnostic-ce2-irq-source")]
                &irq_route,
                #[cfg(feature = "diagnostic-ce2-irq-masked-arm")]
                &mut arm_attempted,
                #[cfg(feature = "diagnostic-ce2-irq-msi")]
                &mut msi_attempted,
            );
            #[cfg(feature = "diagnostic-ce2-irq-msi")]
            let msi_close = if msi_attempted {
                device::irq_mask(n::SLOT, 0)
                    .map_err(|_| Error::Gsp("cannot remask NVIDIA MSI after CE2 diagnostic"))
            } else { Ok(()) };
            #[cfg(feature = "diagnostic-ce2-irq-masked-arm")]
            if arm_attempted {
                #[cfg(feature = "diagnostic-ce2-irq-group0-arm")]
                irq_route.quiesce_group0_once(bar0);
                #[cfg(not(feature = "diagnostic-ce2-irq-group0-arm"))]
                irq_route.quiesce_masked_once(bar0);
            }
            // On success, retain the VAS token before any later IRQ or quiet
            // check can fail. The BOOT pool remains pinned on every error.
            let pass = pass.map(|(unused, retired)| {
                self.retired[self.next as usize] = Some(retired);
                unused
            });
            #[cfg(feature = "diagnostic-ce2-irq-msi")]
            msi_close?;
            #[cfg(feature = "diagnostic-ce2-irq-masked-arm")]
            if arm_attempted {
                log!("[nvidia.irq.ce2_arm] phase=quiesced pci_msi=masked leaf_reset=none");
                #[cfg(feature = "diagnostic-ce2-irq-msi")]
                {
                    let post = irq_route.read_masked_baseline(bar0)?;
                    let pending = device::irq_take() & device::at_slot(n::SLOT)
                        .ok_or(Error::Gsp("missing NVIDIA lease after CE2 MSI cleanup"))?.bits();
                    log!("[nvidia.irq.ce2_msi] phase=post_cleanup pass={} top={:#x} leaf0={:#x} off4={:#x} off5={:#x} off6={:#x} falcon={:#x} pci_pending={:#x}",
                        self.next, post.top, post.leaves[0], post.leaves[4], post.leaves[5], post.leaves[6], post.falcon_status, pending);
                    if pass.is_ok() && (post.top != 0 || post.leaves !=
                        [0, 0, 0, 0, 0x0800_0000, 0x1ee, 0x4, 0]
                        || post.falcon_status != 0x40 || post.riscv_mask != 0x0104_9042
                        || pending != 0)
                    {
                        return Err(Error::Gsp("CE2 MSI post-cleanup state did not return to baseline"));
                    }
                }
            }
            let unused = pass?;
            let stop = sex_pdx::get_ticks();
            loop {
                check_events(session, bar0, &mut clock)?;
                if sex_pdx::get_ticks().wrapping_sub(stop) >= QUIET_MS { break; }
                clock.pause()?;
            }
            report_pcie("after_quiet");
            #[cfg(feature = "diagnostic-vram-roundtrip")]
            log!("{} pass_complete pass={} chid={} seed={:#x} bytes={}",
                LABEL, self.next, self.next * 8, payload_seed,
                if cfg!(feature = "diagnostic-vram-roundtrip-long") && self.next == 1 {
                    sex_gpu_nv::copy_dma::MAX_COPY_BYTES
                } else { COPY_BYTES });
            tail = unused;
            self.next += 1;
            #[cfg(feature = "diagnostic-sysmem-sweep")]
            copy_status::pass_completed();
        }
        Ok((tail, BatchOutcome::Complete))
    }
}

/// Run the bounded boot-time diagnostic.
#[cfg(not(feature = "diagnostic-sysmem-sweep"))]
pub(super) fn run(
    sweep: &mut Sweep<'_>, session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report, chip: Chip, info: &StaticInfo,
    vendor: u16, product: u16, bars: n::Bars,
    #[cfg(feature = "diagnostic-vram-roundtrip")] framebuffer_disjoint: Option<bool>,
) -> Result<(), Error> {
    #[cfg(feature = "diagnostic-vram-roundtrip")]
    let engine = {
        sweep.framebuffer_disjoint = framebuffer_disjoint;
        Some(2)
    };
    #[cfg(not(feature = "diagnostic-vram-roundtrip"))]
    let engine = None;
    #[cfg(all(feature = "diagnostic-vram-roundtrip", not(feature = "diagnostic-ce2-irq-masked-arm")))]
    let payloads = &VRAM_SEEDS[..];
    #[cfg(all(feature = "diagnostic-ce2-irq-masked-arm", not(feature = "diagnostic-ce2-irq-msi-repeat")))]
    let payloads = &VRAM_SEEDS[..1];
    #[cfg(feature = "diagnostic-ce2-irq-msi-repeat")]
    let payloads = &VRAM_SEEDS[..];
    #[cfg(not(feature = "diagnostic-vram-roundtrip"))]
    let payloads = &[0xb7];
    match sweep.run_payloads(session, bar0, report, chip, info, vendor, product, bars, payloads, engine)? {
        BatchOutcome::Complete => Ok(()),
        BatchOutcome::UnsupportedEngine => Err(Error::Gsp("verified VRAM copy engine unavailable")),
    }
}

/// Two fresh CE2 passes with data values distinct from the first generation.
#[cfg(feature = "diagnostic-copy-second-epoch")]
pub(super) fn run_second_epoch(
    sweep: &mut Sweep<'_>, session: &mut Session<'_, '_>, bar0: &mut Bar0,
    report: &Report, chip: Chip, info: &StaticInfo,
    vendor: u16, product: u16, bars: n::Bars, framebuffer_disjoint: Option<bool>,
) -> Result<(), Error> {
    sweep.framebuffer_disjoint = framebuffer_disjoint;
    let start_bus = sweep.tail.as_ref().ok_or(Error::Gsp("missing second-epoch DMA suffix"))?.bus;
    match sweep.run_payloads(session, bar0, report, chip, info, vendor, product, bars,
        &SECOND_EPOCH_SEEDS, Some(2))? {
        BatchOutcome::Complete => {
            let end_bus = sweep.tail.as_ref().ok_or(Error::Gsp("missing post-copy DMA suffix"))?.bus;
            if sweep.next != 2 || sweep.fence_epoch != 1
                || sweep.retired[..2].iter().any(Option::is_none)
                || sweep.registration.is_none() || start_bus >= end_bus
            { return Err(Error::Gsp("second-epoch ownership receipt incomplete")); }
            log!("[nvidia.fresh_epoch.copy.receipt] passes=2 seeds=[0x39,0xe2] bytes=[64,3968] verified_fences=[5,6,7,8] msi_deliveries=2 retired_channels=2 dma_start={:#x} dma_end={:#x} disjoint_suffix=1",
                start_bus, end_bus);
            Ok(())
        }
        BatchOutcome::UnsupportedEngine => Err(Error::Gsp("second-epoch CE2 unavailable")),
    }
}

fn run_pass<'dma>(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
    chip: Chip, route: &CopyRoute, host: &mut HostCopyChannels, ordinal: u16, fence_epoch: u16, method_bytes: u32,
    tail: Dma<'dma>, seed: u8,
    #[cfg(feature = "diagnostic-vram-roundtrip")] page: RegisteredCopyPage,
    #[cfg(feature = "diagnostic-ce2-irq-source")]
    irq_route: &sex_gpu_nv::interrupts::Ga104Ce2Nonstall,
    #[cfg(feature = "diagnostic-ce2-irq-masked-arm")]
    arm_attempted: &mut bool,
    #[cfg(feature = "diagnostic-ce2-irq-msi")]
    msi_attempted: &mut bool,
) -> Result<(Dma<'dma>, Retired<'dma>), Error> {
    #[cfg(feature = "diagnostic-ce2-irq-group0-arm")]
    let mut group0_baseline = None;
    #[cfg(feature = "diagnostic-sysmem-sweep")]
    copy_status::phase(n::SweepPhase::Prepare);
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
    // The ordinary two-pass VRAM batch retires the golden pass before using
    // the second page; the repeated IRQ experiment retires and validates
    // the first channel before rearming group 0 for the next pass.
    #[cfg(feature = "diagnostic-vram-roundtrip-long")]
    let bytes = if ordinal == 1 { VRAM_LONG_BYTES } else { COPY_BYTES };
    #[cfg(not(feature = "diagnostic-vram-roundtrip-long"))]
    let bytes = COPY_BYTES;
    check_events(session, bar0, clock)?;
    log!("{} prepare pass={} ce={} runlist={} chid={} seed={:#x} runqueue=0 method_bytes={} tail_bytes={}",
        LABEL, ordinal, route.index, route.runlist, chid, seed, method_bytes, tail.len());

    // _start carves this exclusive coherent tail from the held BOOT DMA
    // region. Both this path and any asynchronous timeout retain the pool.
    #[cfg(not(feature = "diagnostic-vram-roundtrip"))]
    let prepared = unsafe { copy_probe::prepare_coherent_seeded(session, bar0, clock, config, tail, seed) };
    #[cfg(feature = "diagnostic-vram-roundtrip")]
    let prepared = {
        log!("{} bounce pass={} addr={:#x}", LABEL, ordinal, page.extent().addr);
        let payload = CopyPayload::new(bytes, seed).ok_or(Error::Gsp("invalid VRAM copy payload length"))?;
        unsafe { copy_probe::prepare_coherent_vram_payload(session, bar0, clock, config, tail, payload, page) }
    };
    let (mut prepared, unused) = prepared
        .map_err(|failure| {
            #[cfg(feature = "diagnostic-sysmem-sweep")]
            copy_status::prepare_failure(failure.stage);
            log!("{} prepare_failed stage={:?} reason={:?}", LABEL, failure.stage, failure.error);
            failure.error
        })?;
    #[cfg(any(feature = "diagnostic-ce2-irq-msi-repeat", feature = "diagnostic-ce2-same-channel"))]
    {
        // Each pass owns a fresh zeroed fence page and a distinct payload pair.
        let (copy, terminal) = copy_probe::diagnostic_fence_tokens(fence_epoch, ordinal)
            .ok_or(Error::Gsp("CE2 MSI pass exceeds fence sequence"))?;
        prepared.set_fence_tokens(copy, terminal)?;
        #[cfg(feature = "diagnostic-ce2-irq-msi-repeat")]
        log!("[nvidia.irq.ce2_repeat] phase=fence_tokens pass={} copy={:#x} terminal={:#x}",
            ordinal, copy, terminal);
    }
    check_events(session, bar0, clock)?;
    #[cfg(feature = "diagnostic-ce2-irq-source")]
    if irq_pass(ordinal) {
        // BOOT starts the plain MSI vector masked. The opt-in MSI probe may
        // briefly unmask it only after group-0 ownership checks below.
        let lease = device::at_slot(n::SLOT)
            .ok_or(Error::Gsp("missing NVIDIA IRQ lease"))?;
        if lease.mode != device::Mode::Msi || lease.vectors != 1 {
            return Err(Error::Gsp("IRQ source probe requires one plain MSI vector"));
        }
        device::irq_mask(n::SLOT, 0)
            .map_err(|_| Error::Gsp("cannot mask NVIDIA MSI for CE2 source probe"))?;
        let pci_pending = device::irq_take() & lease.bits();
        #[cfg(feature = "diagnostic-ce2-irq-masked-arm")]
        {
            let s = irq_route.read_masked_baseline(bar0)?;
            log!("[nvidia.irq.ce2_arm] phase=preflight top={:#x} falcon={:#x} riscv_mask={:#x} enabled={:#x} pci_mask_request=ok pci_pending={:#x}",
                s.top, s.falcon_status, s.riscv_mask, s.falcon_status & s.riscv_mask, pci_pending);
            log!("[nvidia.irq.ce2_arm] phase=preflight leaves_0_3={:#x},{:#x},{:#x},{:#x}",
                s.leaves[0], s.leaves[1], s.leaves[2], s.leaves[3]);
            log!("[nvidia.irq.ce2_arm] phase=preflight leaves_4_7={:#x},{:#x},{:#x},{:#x}",
                s.leaves[4], s.leaves[5], s.leaves[6], s.leaves[7]);
            if !s.clean_for_arm() {
                // A second read distinguishes a transient change from a
                // persistent raw source. The all-clean probe stops here;
                // the separate group-0 probe requires exact stable v119 state.
                let start = sex_pdx::get_ticks();
                while sex_pdx::get_ticks().wrapping_sub(start) < QUIET_MS {
                    clock.pause()?;
                }
                let later = irq_route.read_masked_baseline(bar0)?;
                log!("[nvidia.irq.ce2_arm] phase=idle_250ms top={:#x} falcon={:#x} enabled={:#x} leaves_0_3={:#x},{:#x},{:#x},{:#x}",
                    later.top, later.falcon_status, later.falcon_status & later.riscv_mask,
                    later.leaves[0], later.leaves[1], later.leaves[2], later.leaves[3]);
                log!("[nvidia.irq.ce2_arm] phase=idle_250ms leaves_4_7={:#x},{:#x},{:#x},{:#x} unchanged={}",
                    later.leaves[4], later.leaves[5], later.leaves[6], later.leaves[7], later == s);
                #[cfg(feature = "diagnostic-ce2-irq-group0-arm")]
                {
                    irq_route.validate_group0_baseline(&s, &later)?;
                    group0_baseline = Some(later);
                }
                #[cfg(not(feature = "diagnostic-ce2-irq-group0-arm"))]
                return Err(Error::Gsp("masked CE2 arm blocked by dirty first raw baseline"));
            }
            #[cfg(feature = "diagnostic-ce2-irq-group0-arm")]
            if group0_baseline.is_none() {
                return Err(Error::Gsp("group0 CE2 probe requires exact v119 off-group state"));
            }
        }
        if pci_pending != 0 {
            return Err(Error::Gsp("stale NVIDIA MSI pending before CE2 source probe"));
        }
        let baseline = irq_route.observe(bar0)?;
        let raw_leaf = irq_route.observe_raw_leaf(bar0)?;
        log!("[nvidia.irq.ce2_source] phase=before vector={} top={:#x} leaf={:?} raw_leaf={:#x} pending={}",
            irq_route.vector(), baseline.vfn_top, baseline.vfn_leaf, raw_leaf, baseline.routed_pending);
        if baseline.routed_pending || raw_leaf != 0 || baseline.vfn_top != 0 {
            return Err(Error::Gsp("CE2 source requires clean raw leaf and VFN top"));
        }
        prepared.request_nonblocking_irq();
        #[cfg(feature = "diagnostic-ce2-irq-masked-arm")]
        {
            // The source and group-0 arm preflight runs with PCI MSI masked.
            // Mark before attempting writes so the caller always closes the
            // gate, including an ambiguous MMIO/preflight failure.
            #[cfg(feature = "diagnostic-ce2-irq-group0-arm")]
            irq_route.validate_group0_baseline(
                &group0_baseline.ok_or(Error::Gsp("missing group0 baseline"))?,
                &irq_route.read_masked_baseline(bar0)?,
            )?;
            #[cfg(not(feature = "diagnostic-ce2-irq-group0-arm"))]
            irq_route.validate_masked_baseline(bar0)?;
            *arm_attempted = true;
            #[cfg(feature = "diagnostic-ce2-irq-group0-arm")]
            {
                irq_route.arm_group0_once(bar0);
                // Detect accidental routing of a dirty off-group before any
                // copy submission. Cleanup clears only group 0; PCI stays masked.
                let now = irq_route.read_masked_baseline(bar0)?;
                let before = group0_baseline.ok_or(Error::Gsp("missing group0 postarm baseline"))?;
                if now.top != 0 || now.leaves != before.leaves
                    || now.falcon_status != before.falcon_status
                    || now.riscv_mask != before.riscv_mask
                {
                    return Err(Error::Gsp("group0 rearm exposed or changed off-group source"));
                }
                log!("[nvidia.irq.ce2_arm] phase=group0_rearm top=0x0 offgroup=stable pci_msi=masked");
            }
            #[cfg(not(feature = "diagnostic-ce2-irq-group0-arm"))]
            irq_route.arm_masked_once(bar0);
            log!("[nvidia.irq.ce2_arm] phase=armed vector=7 pci_msi=masked leaf_allow={:#x} top_rearm={:#x}",
                1u32 << 7, if cfg!(feature = "diagnostic-ce2-irq-group0-arm") { 1u32 } else { 0xfu32 });
        }
    }
    #[cfg(feature = "diagnostic-nouveau-doorbell")]
    {
        log!("{} diagnostic_doorbell_candidate rm_token={:#010x} runlist={} chid={}",
            LABEL, prepared.token(), route.runlist, chid);
        let alternative = prepared.diagnostic_r535_doorbell(route.runlist, chid)?;
        log!("{} diagnostic_doorbell rm_token={:#010x} nouveau_token={:#010x} runlist={} chid={}",
            LABEL, prepared.token(), alternative, route.runlist, chid);
    }
    log!("{} channel ce={} chid={} token={:#010x} doorbell=0xbb0090 chram={:?}",
        LABEL, route.index, chid, prepared.token(), route.ga104_channel_state(bar0, chip, chid));
    log!("{} pbdma_before={:?}", LABEL, route.ga104_pbdma_readbacks(bar0, chip, chid));
    #[cfg(feature = "diagnostic-ce2-irq-msi")]
    let mut msi_delivered = false;
    #[cfg(feature = "diagnostic-ce2-irq-msi")]
    {
        let lease = device::at_slot(n::SLOT).ok_or(Error::Gsp("missing CE2 MSI lease before unmask"))?;
        if lease.mode != device::Mode::Msi || lease.vectors != 1
            || device::irq_take() & lease.bits() != 0
        {
            return Err(Error::Gsp("CE2 MSI intake is not exclusively clean before unmask"));
        }
        // This boot-only diagnostic runs before the resident RM/copy loops.
        // Mark before the syscall so outer cleanup masks even on ambiguity.
        *msi_attempted = true;
        device::irq_unmask(n::SLOT, 0)
            .map_err(|_| Error::Gsp("cannot unmask one-shot CE2 PCI MSI"))?;
        if device::irq_take() & lease.bits() != 0 {
            return Err(Error::Gsp("PCI MSI arrived before CE2 copy publication"));
        }
        log!("[nvidia.irq.ce2_msi] phase=unmasked pass={} slot={} vectors=1 intake=exclusive_boot_probe", ordinal, n::SLOT);
    }
    #[cfg(feature = "diagnostic-sysmem-sweep")]
    copy_status::phase(n::SweepPhase::Publish);
    #[allow(unused_mut)]
    let mut probe = unsafe { prepared.publish(session, bar0, clock) }.map_err(|failure| {
        #[cfg(feature = "diagnostic-sysmem-sweep")]
        copy_status::prepare_failure(failure.stage);
        failure.error
    })?;
    #[cfg(feature = "diagnostic-ce2-same-channel")]
    copy_publication_receipt(ordinal, chid, 1, probe.progress(bar0)?)?;
    #[cfg(not(feature = "diagnostic-ce2-same-channel"))]
    log!("{} published progress={:?} chram={:?}", LABEL, probe.progress(bar0),
        route.ga104_channel_state(bar0, chip, chid));
    log!("{} pbdma_after={:?}", LABEL, route.ga104_pbdma_readbacks(bar0, chip, chid));
    #[cfg(feature = "diagnostic-sysmem-sweep")]
    copy_status::phase(n::SweepPhase::Verify);
    log!("{} submitted ce={} chid={} entries=1 bytes={}", LABEL, route.index, chid, bytes);
    #[cfg(feature = "diagnostic-ce2-irq-source")]
    if irq_pass(ordinal) {
        let sample = irq_route.observe(bar0)?;
        let raw_leaf = irq_route.observe_raw_leaf(bar0)?;
        log!("[nvidia.irq.ce2_source] phase=after_submit vector={} top={:#x} leaf={:?} raw_leaf={:#x} pending={}",
            irq_route.vector(), sample.vfn_top, sample.vfn_leaf, raw_leaf, sample.routed_pending);
    }
    let start = sex_pdx::get_ticks();
    loop {
        clock.check()?;
        #[cfg(feature = "diagnostic-ce2-irq-msi")]
        if !msi_delivered {
            let lease = device::at_slot(n::SLOT).ok_or(Error::Gsp("missing CE2 MSI lease during copy"))?;
            if device::irq_take() & lease.bits() != 0 {
                msi_delivered = true;
                device::irq_mask(n::SLOT, 0)
                    .map_err(|_| Error::Gsp("cannot mask delivered CE2 MSI"))?;
                log!("[nvidia.irq.ce2_msi] phase=delivered pass={} fence=pending pci_masked=1", ordinal);
            }
        }
        match probe.completion(session, bar0, clock)? {
            Verification::Complete => break,
            Verification::DataMismatch => return Err(Error::Gsp("coherent copy data mismatch")),
            Verification::GuardChanged => return Err(Error::Gsp("coherent copy changed guard bytes")),
            Verification::Pending => {}
        }
        if sex_pdx::get_ticks().wrapping_sub(start) >= COPY_TIMEOUT_MS {
            #[cfg(feature = "diagnostic-ce2-irq-source")]
            if irq_pass(ordinal) {
                log!("[nvidia.irq.ce2_source] phase=timeout sample={:?} raw_leaf={:?}",
                    irq_route.observe(bar0), irq_route.observe_raw_leaf(bar0));
            }
            let progress = probe.progress(bar0);
            let chram = route.ga104_channel_state(bar0, chip, chid);
            log!("{} timeout ce={} chid={} progress={:?} chram={:?}",
                LABEL, route.index, chid, progress, chram);
            log!("{} pbdma_timeout={:?}", LABEL,
                route.ga104_pbdma_readbacks(bar0, chip, chid));
            log!("{} rm_events={} rm_fault={:?}", LABEL,
                session.other_events, session.first_fault());
            return Err(Error::Gsp("coherent copy completion timed out"));
        }
        clock.pause()?;
    }
    clock.check()?;
    #[cfg(feature = "diagnostic-ce2-irq-msi")]
    if !msi_delivered {
        let lease = device::at_slot(n::SLOT).ok_or(Error::Gsp("missing CE2 MSI lease after fence"))?;
        let start = sex_pdx::get_ticks();
        while sex_pdx::get_ticks().wrapping_sub(start) < QUIET_MS {
            if device::irq_take() & lease.bits() != 0 {
                msi_delivered = true;
                device::irq_mask(n::SLOT, 0)
                    .map_err(|_| Error::Gsp("cannot mask late CE2 MSI"))?;
                log!("[nvidia.irq.ce2_msi] phase=delivered pass={} fence=verified pci_masked=1", ordinal);
                break;
            }
            clock.pause()?;
        }
    }
    #[cfg(feature = "diagnostic-ce2-irq-source")]
    if irq_pass(ordinal) {
        let sample = irq_route.observe(bar0)?;
        let raw_leaf = irq_route.observe_raw_leaf(bar0)?;
        let pci_pending = device::irq_take() & device::at_slot(n::SLOT)
            .ok_or(Error::Gsp("missing NVIDIA IRQ lease"))?.bits();
        log!("[nvidia.irq.ce2_source] phase=after_fence vector={} top={:#x} leaf={:?} raw_leaf={:#x} pending={} pci_pending={:#x}",
            irq_route.vector(), sample.vfn_top, sample.vfn_leaf, raw_leaf, sample.routed_pending, pci_pending);
        #[cfg(feature = "diagnostic-ce2-irq-masked-arm")]
        {
            #[cfg(feature = "diagnostic-ce2-irq-msi")]
            if !msi_delivered {
                return Err(Error::Gsp("CE2 fence complete but PCI MSI was not delivered"));
            }
            #[cfg(feature = "diagnostic-ce2-irq-msi")]
            if pci_pending != 0 {
                return Err(Error::Gsp("extra CE2 PCI MSI pending after first delivery"));
            }
            #[cfg(not(feature = "diagnostic-ce2-irq-msi"))]
            if pci_pending != 0 {
                return Err(Error::Gsp("masked CE2 probe saw PCI pending"));
            }
            #[cfg(feature = "diagnostic-ce2-irq-group0-arm")]
            irq_route.validate_group0_result(bar0,
                &group0_baseline.ok_or(Error::Gsp("missing group0 result baseline"))?)?;
            log!("[nvidia.irq.ce2_arm] phase=routed_source vector=7 top=0x1 raw_leaf=0x80 pci_msi={}",
                if cfg!(feature = "diagnostic-ce2-irq-msi") { "delivered_then_masked" } else { "masked" });
            #[cfg(feature = "diagnostic-ce2-irq-msi")]
            {
                irq_route.ack_group0_completed(bar0,
                    &group0_baseline.ok_or(Error::Gsp("missing group0 ack baseline"))?,
                    msi_delivered, true)?;
                log!("[nvidia.irq.ce2_msi] phase=ce2_ack pass={} vector=7 fence=verified offgroup=untouched", ordinal);
            }
            #[cfg(not(feature = "diagnostic-ce2-irq-group0-arm"))]
            irq_route.validate_masked_result(bar0)?;
        }
    }
    let (copy_fence_token, terminal_fence_token) = if cfg!(feature = "diagnostic-ce2-irq-msi-repeat")
        || cfg!(feature = "diagnostic-ce2-same-channel") {
        copy_probe::diagnostic_fence_tokens(fence_epoch, ordinal)
            .ok_or(Error::Gsp("CE2 MSI pass exceeds fence sequence"))?
    } else { (copy_probe::FENCE_TOKEN, copy_probe::TERMINAL_FENCE_TOKEN) };
    #[cfg(not(feature = "diagnostic-ce2-same-channel"))]
    {
        log!("{} fence gp_get=1 gp_put=1 value={:#x} bytes={} guards=verified",
            LABEL, copy_fence_token, bytes);
        log!("{} terminal_sys_fence value={:#x}", LABEL, terminal_fence_token);
    }
    #[cfg(feature = "diagnostic-ce2-same-channel")]
    {
        log!("[nvidia.copy.same_channel] phase=verified pass={} chid={} packet=1 gp_get=1 gp_put=1 copy={:#x} terminal={:#x} seed={:#x} bytes={} guards=verified",
            ordinal, chid, copy_fence_token, terminal_fence_token, seed, bytes);
        let (copy, terminal) = copy_probe::diagnostic_second_fence_tokens(fence_epoch, ordinal)
            .ok_or(Error::Gsp("same-channel CE2 pass exceeds fence sequence"))?;
        let second_seed = seed ^ 0x5a;
        unsafe { probe.publish_second(session, bar0, clock, copy, terminal, second_seed) }?;
        copy_publication_receipt(ordinal, chid, 2, probe.progress(bar0)?)?;
        let start = sex_pdx::get_ticks();
        loop {
            clock.check()?;
            match probe.completion(session, bar0, clock)? {
                Verification::Complete => break,
                Verification::DataMismatch => return Err(Error::Gsp("second CE2 copy data mismatch")),
                Verification::GuardChanged => return Err(Error::Gsp("second CE2 copy changed guard bytes")),
                Verification::Pending => {}
            }
            if sex_pdx::get_ticks().wrapping_sub(start) >= COPY_TIMEOUT_MS {
                let progress = probe.progress(bar0)?;
                log!("[nvidia.copy.same_channel] phase=timeout pass={} chid={} packet=2 gp_get={} gp_put={} copy={:#x} terminal={:#x}",
                    ordinal, chid, progress.gp_get, progress.gp_put, progress.copy_fence, progress.terminal_fence);
                return Err(Error::Gsp("second same-channel CE2 copy timed out"));
            }
            clock.pause()?;
        }
        let progress = probe.progress(bar0)?;
        if progress.gp_get != 2 || progress.gp_put != 2 || progress.ring_slot != 1
            || progress.ring_entry == 0
            || progress.copy_fence != copy || progress.terminal_fence != terminal
        {
            return Err(Error::Gsp("second same-channel CE2 completion receipt inconsistent"));
        }
        log!("[nvidia.copy.same_channel] phase=verified pass={} chid={} packet=2 gp_get=2 gp_put=2 copy={:#x} terminal={:#x} seed={:#x} bytes={} guards=verified",
            ordinal, chid, copy, terminal, second_seed, bytes);
    }
    report_pcie("before_stop");
    #[cfg(feature = "diagnostic-sysmem-sweep")]
    copy_status::phase(n::SweepPhase::Retire);
    let retired = unsafe {
        probe.request_completed_retirement_checked(session, bar0, clock, |bar0, clock| {
            let start = sex_pdx::get_ticks();
            while !route.ga104_channel_idle(bar0, chip, chid)? {
                if sex_pdx::get_ticks().wrapping_sub(start) >= QUIET_MS {
                    return Err(Error::Gsp("GA104 copy channel idle check timed out"));
                }
                clock.pause()?;
            }
            log!("{} chram_idle ce={} chid={}", LABEL, route.index, chid);
            Ok(())
        })
    }?;
    // RM_FREE already checked the client and object. Keep both reply forms
    // inside Spindle's 158-byte hardware-report limit.
    let object = |reply| match reply {
        rm::FreeReply::HeaderOnly => None,
        rm::FreeReply::Object { object, .. } => Some(object),
    };
    log!("{} stop cmd=0xa06f0112 b_immediate=0 ack=ok copy_free={:?} channel_free={:?}",
        LABEL, object(retired.channel_close.copy_object), object(retired.channel_close.channel));

    // The caller installs this token into the generation owner before any
    // later quiet or IRQ check. STOP/FREE alone does not prove PCI drain.
    Ok((unused, retired))
}

#[cfg(feature = "diagnostic-ce2-same-channel")]
fn copy_publication_receipt(
    pass: u16, chid: u16, packet: u32, progress: copy_probe::CopyProgress,
) -> Result<(), Error> {
    // The synchronous GP_PUT readback already succeeded. GP_GET may have
    // advanced before this snapshot. Keep the full record within Spindle's
    // 158-byte report line, including the encoded VA/length and doorbell.
    if progress.gp_put != packet || progress.gp_get > packet
        || progress.ring_slot != packet - 1 || progress.ring_entry == 0
    {
        return Err(Error::Gsp("same-channel CE2 publication receipt inconsistent"));
    }
    log!("[nvidia.copy.same_channel] phase=published pass={} chid={} packet={} gp_get={} gp_put={} slot={} token={:#010x} entry={:#018x}",
        pass, chid, packet, progress.gp_get, progress.gp_put, progress.ring_slot,
        progress.token, progress.ring_entry);
    Ok(())
}

fn report_pcie(phase: &str) {
    match n::pcie_status(n::SLOT) {
        Ok(status) => log!("{} pcie phase={} cap={:#x} devsta={:#x} bus_master={} transaction_pending={}",
            LABEL, phase, status.capability, status.device_status,
            status.bus_master_enabled() as u8, status.transaction_pending() as u8),
        Err(reason) => log!("{} pcie phase={} unavailable={:#x}", LABEL, phase, reason),
    }
}
