// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! GA104 copy probes on an exclusively owned device.

use core::{mem::ManuallyDrop, sync::atomic::{fence, Ordering}};
use sex_satin::{push, ring::{Channel, Ring, USERD_GP_GET, USERD_GP_PUT}};
use crate::{channel::{CopyChannel, HostChannelReservation}, channel_lifecycle::{CloseReceipt, CopyLifecycle},
            copy_dma::{CopyPayload, Page, SmokeDma, Verification}, copy_userd::CopyUserd,
            copy_vm::{self, Mapping, PAGE_BYTES, TABLE_PAGES}, display_vram::CopyVramReservation,
            external_vas::{ExternalVas, TeardownReceipt}, pramin, pte, rm::Session,
            memory_list::RegisteredCopyPage, tlb, Clock, Dma, Error, Mmio};

pub mod desktop;

const PAGE: u64 = PAGE_BYTES as u64;
pub const FENCE_TOKEN: u32 = 1;
pub const TERMINAL_FENCE_TOKEN: u32 = 2;
/// Distinct payload pairs for two passes in each of three firmware epochs.
/// A stale first-epoch write cannot satisfy a second-epoch fence even if a
/// future replacement accidentally reuses its DMA address.
pub const fn diagnostic_fence_tokens(epoch: u16, pass: u16) -> Option<(u32, u32)> {
    match (epoch, pass) {
        (0, 0) => Some((1, 2)),
        (0, 1) => Some((3, 4)),
        (1, 0) => Some((5, 6)),
        (1, 1) => Some((7, 8)),
        (2, 0) => Some((9, 10)),
        (2, 1) => Some((11, 12)),
        _ => None,
    }
}

/// A second packet on the same channel uses a disjoint fence namespace from
/// every first packet in the admitted three-epoch diagnostic sequence.
pub const fn diagnostic_second_fence_tokens(epoch: u16, pass: u16) -> Option<(u32, u32)> {
    let Some((copy, terminal)) = diagnostic_fence_tokens(epoch, pass) else {
        return None;
    };
    let (Some(copy), Some(terminal)) =
        (copy.checked_add(0x100), terminal.checked_add(0x100))
    else {
        return None;
    };
    Some((copy, terminal))
}
const RING_ENTRIES: u32 = (PAGE_BYTES / 8) as u32;
const EVENT_BUDGET: u32 = 16;

#[cfg(test)]
mod diagnostic_token_tests {
    use super::*;

    #[test]
    fn firmware_epochs_use_distinct_fence_tokens() {
        let first = diagnostic_fence_tokens(0, 0).unwrap();
        let second = diagnostic_fence_tokens(0, 1).unwrap();
        let third = diagnostic_fence_tokens(1, 0).unwrap();
        let fourth = diagnostic_fence_tokens(1, 1).unwrap();
        let fifth = diagnostic_fence_tokens(2, 0).unwrap();
        let sixth = diagnostic_fence_tokens(2, 1).unwrap();
        assert_eq!(first, (FENCE_TOKEN, TERMINAL_FENCE_TOKEN));
        assert_eq!(second, (3, 4));
        assert_eq!(third, (5, 6));
        assert_eq!(fourth, (7, 8));
        assert_eq!(fifth, (9, 10));
        assert_eq!(sixth, (11, 12));
        assert_eq!(diagnostic_fence_tokens(0, 2), None);
        assert_eq!(diagnostic_fence_tokens(1, 2), None);
        assert_eq!(diagnostic_fence_tokens(3, 0), None);
    }

    #[test]
    fn second_packet_tokens_never_alias_any_first_or_second_packet() {
        let mut seen = [false; 0x10d];
        for epoch in 0..3 {
            for pass in 0..2 {
                let first = diagnostic_fence_tokens(epoch, pass).unwrap();
                let second = diagnostic_second_fence_tokens(epoch, pass).unwrap();
                assert_eq!(second, (first.0 + 0x100, first.1 + 0x100));
                for token in [first.0, first.1, second.0, second.1] {
                    assert_ne!(token, 0);
                    assert!(!seen[token as usize], "reused token {token:#x}");
                    seen[token as usize] = true;
                }
            }
        }
        assert_eq!(diagnostic_second_fence_tokens(3, 0), None);
        assert_eq!(diagnostic_second_fence_tokens(0, 2), None);
    }
}

pub struct Config {
    pub vram: CopyVramReservation,
    pub vaspace: u32,
    pub channel: HostChannelReservation,
    pub runqueue: u8,
    pub copy_object: u32,
}

/// Host inputs for one C7B5 sysmem-to-sysmem batch.
pub struct CoherentConfig {
    pub vaspace: u32,
    pub channel: HostChannelReservation,
    pub runqueue: u8,
    pub copy_object: u32,
    pub method_bytes: u32,
    pub window: u64,
}

enum ProbeBacking<'a> {
    Desktop { _tables: Dma<'a>, _instance: Dma<'a> },
    Local { _reservation: CopyVramReservation },
    Coherent {
        _tables_and_instance: ManuallyDrop<Dma<'a>>,
        _registered_page: Option<RegisteredCopyPage>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Layout,
    Tables,
    ChannelMemory,
    AddressSpace,
    Tlb,
    Channel,
    CopyEngine,
    Ring,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub stage: Stage,
    pub error: Error,
}

/// Backing remains pinned after completion and after requesting schedule
/// removal. This first probe retains it until an independently verified reset.
pub struct Probe<'a> {
    dma: ManuallyDrop<SmokeDma<'a>>,
    channel: CopyLifecycle<()>,
    userd: CopyUserd<'a>,
    backing: ProbeBacking<'a>,
    vas: ExternalVas,
    copy_fence_token: u32,
    terminal_fence_token: u32,
    ring: Ring,
    bounce: Option<u64>,
    nonblocking_irq: bool,
    published: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyProgress {
    pub gp_get: u32,
    pub gp_put: u32,
    pub copy_fence: u32,
    pub terminal_fence: u32,
    pub token: u32,
    pub ring_slot: u32,
    pub ring_entry: u64,
}

/// An owned, scheduled channel with a verified empty ring. Holding this
/// permits observing real RM allocation separately from executing GPU work.
pub struct Prepared<'a> {
    probe: Probe<'a>,
    token: u32,
    bounce: Option<u64>,
    nonblocking_irq: bool,
}

/// A channel whose child and channel close requests succeeded.
/// Its VAS and backing remain owned until the caller verifies teardown.
pub struct Retired<'a> {
    _dma: ManuallyDrop<SmokeDma<'a>>,
    _backing: ProbeBacking<'a>,
    _userd: CopyUserd<'a>,
    vas: ExternalVas,
    pub channel_close: CloseReceipt,
}

impl Retired<'_> {
    /// Ask RM to detach and free this probe's original VAS.
    ///
    /// # Safety
    /// Use the original session and prove that all GPU references and PCI DMA
    /// have drained. Keep all backing reserved through verified teardown.
    pub unsafe fn request_vas_teardown(&mut self, session: &mut Session<'_, '_>, io: &mut impl Mmio,
                                       clock: &mut impl Clock) -> Result<TeardownReceipt, Error> {
        unsafe { self.vas.request_teardown(session, io, clock) }
    }
}

impl<'a> Prepared<'a> {
    pub fn token(&self) -> u32 { self.token }

    /// Use distinct nonzero fence payloads for a separately owned submission.
    /// Must be set before publication; each probe has private zeroed fence words.
    pub fn set_fence_tokens(&mut self, copy: u32, terminal: u32) -> Result<(), Error> {
        if copy == 0 || terminal == 0 || copy == terminal {
            return Err(Error::Gsp("copy fence tokens must be nonzero and distinct"));
        }
        self.probe.copy_fence_token = copy;
        self.probe.terminal_fence_token = terminal;
        Ok(())
    }

    /// Request a CE nonblocking source for a separately masked, one-shot
    /// diagnostic. This does not arm PCI delivery or replace fence checks.
    pub fn request_nonblocking_irq(&mut self) { self.nonblocking_irq = true; }

    /// Test the Nouveau R535 doorbell value on the two reserved CE2 channels.
    /// RM's returned token is retained in `token()` for the diagnostic log.
    pub fn diagnostic_r535_doorbell(&mut self, runlist: u32, chid: u16) -> Result<u32, Error> {
        self.probe.userd.diagnostic_r535_doorbell(runlist, chid)
    }

    /// Publish the first copy batch.
    ///
    /// # Safety
    /// Keep the original device, session and exclusive ownership from
    /// [`prepare`]. Retain the mappings through verified teardown even if
    /// publication fails. The MMIO and RM references must identify that lease.
    pub unsafe fn publish(mut self, session: &mut Session<'_, '_>, io: &mut impl Mmio,
                          clock: &mut impl Clock) -> Result<Probe<'a>, Failure> {
        let ring_failure = |error| Failure { stage: Stage::Ring, error };
        if !fault_free_snapshot(session, io, clock).map_err(ring_failure)? {
            return Err(ring_failure(Error::Gsp("GSP event backlog before copy publication")));
        }
        self.probe.userd.require_fresh(io).map_err(ring_failure)?;
        self.probe.bounce = self.bounce;
        self.probe.nonblocking_irq = self.nonblocking_irq;
        self.probe.published = 1;
        unsafe { queue_copy(io, &mut self.probe.ring, &mut self.probe.userd, &mut self.probe.dma,
            self.bounce, self.nonblocking_irq,
            self.probe.copy_fence_token, self.probe.terminal_fence_token) }
            .map_err(ring_failure)?;
        Ok(self.probe)
    }

    /// Request runlist removal without ever publishing an entry. The backing
    /// still belongs to the original owner until verified hardware teardown.
    pub fn request_stop(mut self, session: &mut Session<'_, '_>, io: &mut impl Mmio,
                        clock: &mut impl Clock) -> Result<(), Error> {
        self.probe.request_stop(session, io, clock)
    }

    /// Remove the unpublished channel from the runlist and request close of
    /// both RM objects. The external VAS and all host backing remain pinned.
    ///
    /// # Safety
    /// Use the original exclusive session and GPU from [`prepare`]. Keep the
    /// backing reserved until independently verified teardown or device reset.
    pub unsafe fn request_retirement(mut self, session: &mut Session<'_, '_>, io: &mut impl Mmio,
                                     clock: &mut impl Clock) -> Result<Retired<'a>, Error> {
        self.probe.request_stop(session, io, clock)?;
        // SAFETY: Prepared never published a GPFIFO entry or a doorbell.
        let channel_close = unsafe { self.probe.channel.close_empty(session, io, clock) }?;
        Ok(self.probe.into_retired(channel_close))
    }
}

impl<'a> Probe<'a> {
    /// Publish one more batch on the *same* scheduled C56F/C7B5 channel.
    /// The first submission must have completed and its ring entry must be
    /// consumed. Only one repeat is admitted by this bounded diagnostic.
    ///
    /// # Safety
    /// Retain the original exclusive GPU/session and all DMA, VRAM, and VAS
    /// leases through completion or verified reset, including every error.
    /// Do not call after a timeout, notification ambiguity, or fault.
    pub unsafe fn publish_second(&mut self, session: &mut Session<'_, '_>, io: &mut impl Mmio,
                                 clock: &mut impl Clock, copy: u32, terminal: u32, seed: u8)
        -> Result<(), Error>
    {
        if self.published != 1 || copy == 0 || terminal == 0 || copy == terminal
            || [copy, terminal].contains(&self.copy_fence_token)
            || [copy, terminal].contains(&self.terminal_fence_token)
        {
            return Err(Error::Gsp("invalid second copy fence sequence"));
        }
        if self.completion(session, io, clock)? != Verification::Complete {
            return Err(Error::Gsp("first copy is not verified complete"));
        }
        if !fault_free_snapshot(session, io, clock)? {
            return Err(Error::Gsp("GSP event backlog before second copy publication"));
        }
        // The verified terminal fence and GP_GET gate precede any CPU writes
        // to the pages used by the first pushbuffer.
        unsafe { self.dma.rearm_after_completion(seed) }?;
        self.copy_fence_token = copy;
        self.terminal_fence_token = terminal;
        // An error after this point can follow USERD publication. Retain all
        // ownership and forbid a third attempt until teardown/reset.
        self.published = 2;
        unsafe { queue_copy(io, &mut self.ring, &mut self.userd, &mut self.dma,
            self.bounce, self.nonblocking_irq, copy, terminal) }
    }

    pub fn progress(&self, io: &mut impl Mmio) -> Result<CopyProgress, Error> {
        let (gp_get, gp_put) = self.userd.snapshot_indices(io)?;
        let (copy_fence, terminal_fence) = self.dma.fence_words();
        let last_slot = (self.ring.put() + RING_ENTRIES - 1) % RING_ENTRIES;
        Ok(CopyProgress { gp_get, gp_put, copy_fence, terminal_fence,
            token: self.userd.token(), ring_slot: last_slot,
            ring_entry: self.dma.ring_entry_at(last_slot) })
    }

    /// Require FIFO consumption, both CE fences and byte verification.
    /// These observations leave teardown and fault ordering unproven.
    pub fn completion(&self, session: &mut Session<'_, '_>, io: &mut impl Mmio,
                      clock: &mut impl Clock) -> Result<Verification, Error> {
        if !fault_free_snapshot(session, io, clock)? {
            return Ok(Verification::Pending);
        }
        if !self.userd.consumed_at(io, self.ring.put())? {
            return Ok(Verification::Pending);
        }
        // SAFETY: this packet owns both one-shot, zero-initialized fence words.
        if !unsafe { self.dma.terminal_fence_reached(self.terminal_fence_token) } {
            return Ok(Verification::Pending);
        }
        Ok(unsafe { self.dma.verify(self.copy_fence_token) })
    }

    /// After completion, ask RM to stop the channel and close both objects.
    /// Any missing acknowledgement, fault, or incomplete copy retains backing.
    ///
    /// # Safety
    /// Use the original exclusive session and GPU. Call after observing this
    /// one-shot copy complete and before any other stop or teardown request.
    /// Keep the VAS and all backing pinned until independently verified teardown.
    pub unsafe fn request_completed_retirement(self, session: &mut Session<'_, '_>,
                                               io: &mut impl Mmio, clock: &mut impl Clock)
        -> Result<Retired<'a>, Error>
    {
        unsafe { self.request_completed_retirement_checked(session, io, clock, |_, _| Ok(())) }
    }

    /// Run the caller's channel-idle observation after STOP and before FREE.
    /// # Safety
    /// The ownership and retention requirements of [`Self::request_completed_retirement`] apply.
    /// The callback must only observe this channel and must leave its mappings unchanged.
    pub unsafe fn request_completed_retirement_checked<M: Mmio, C: Clock>(
        mut self, session: &mut Session<'_, '_>, io: &mut M, clock: &mut C,
        idle: impl FnOnce(&mut M, &mut C) -> Result<(), Error>,
    ) -> Result<Retired<'a>, Error>
    {
        if self.completion(session, io, clock)? != Verification::Complete {
            return Err(Error::Gsp("copy round trip is not verified complete"));
        }
        self.channel.stop_completed(session, io, clock)?;
        idle(io, clock)?;
        if !fault_free_snapshot(session, io, clock)? {
            return Err(Error::Gsp("GSP event backlog after completed channel stop"));
        }
        let channel_close = self.channel.close_objects(session, io, clock)?;
        Ok(self.into_retired(channel_close))
    }

    fn into_retired(self, channel_close: CloseReceipt) -> Retired<'a> {
        Retired { _dma: self.dma, _backing: self.backing, _userd: self.userd, vas: self.vas, channel_close }
    }

    pub fn request_stop(&mut self, session: &mut Session<'_, '_>, io: &mut impl Mmio,
                        clock: &mut impl Clock) -> Result<(), Error> {
        self.channel.disable(session, io, clock)
    }
}

/// Stage private tables, attach a VAS and arm one copy channel. Check its
/// initial USERD pointers and leave its GPFIFO and doorbell untouched.
///
/// # Safety
/// Supply the exclusively owned GA104 PF, session and eight-page VRAM lease
/// after establishing inherited display and allocator ownership. The caller
/// must have hardware evidence for C56F/C7B5, runqueue and method buffer size.
/// The channel reservation and its firmware-reported copy route must belong
/// to this exclusive host epoch. Reserve both RM handles and keep the entire
/// backing pinned and unavailable for reuse even if any operation returns an error.
/// This function cannot attest DMA quiescence. Do not rerun after uncertainty.
pub unsafe fn prepare<'a>(
    session: &mut Session<'_, '_>, io: &mut impl Mmio, clock: &mut impl Clock,
    images: &mut [[u8; PAGE_BYTES]; TABLE_PAGES], config: Config, dma: SmokeDma<'a>,
) -> Result<Prepared<'a>, Failure> {
    let failure = |stage| move |error| Failure { stage, error };
    let dma = ManuallyDrop::new(dma);
    let base = config.vram.extent().addr;
    let pages = |index: u64| base + index * PAGE..base + (index + 1) * PAGE;
    let window = dma.page_va(Page::Source);
    let ring = dma.page_va(Page::Ring);
    let method_dma = dma.method_range();
    let plan = CopyChannel {
        va_space: config.vaspace, channel_id: config.channel.id, runqueue: config.runqueue,
        copy_engine_type: config.channel.engine, ring_va: ring..ring + PAGE,
        aperture: pte::Aperture::LocalVideo, instance: pages(5), userd_page: pages(6),
        reported_method_bytes: (method_dma.end - method_dma.start) as u32, method_dma,
    };
    plan.encode().map_err(failure(Stage::Layout))?;

    let bounce = window + 5 * PAGE;
    let [source_map, destination_map, fence_map, ring_map, push_map] = dma.mappings();
    let mappings = [source_map, destination_map, fence_map, ring_map, push_map, Mapping {
        va: bounce, aperture: pte::Aperture::LocalVideo, backing: pages(7),
        page: pages(7).start, access: pte::Access::ReadWrite,
    }];
    let tables = base..base + TABLE_PAGES as u64 * PAGE;
    let root = unsafe { copy_vm::stage(io, images, window, tables, &mappings) }
        .map_err(failure(Stage::Tables))?;
    // Once the hierarchy has been copied out, reuse a scratch page to clear
    // independent RAMFC and USERD storage before giving them to RM.
    images[0].fill(0);
    for index in 5..=6 {
        let page = pages(index);
        unsafe { pramin::stage_page(io, page.clone(), page.start, &images[0]) }
            .map_err(failure(Stage::ChannelMemory))?;
    }

    finish_prepare(session, io, clock, PrepareChannel {
        plan, copy_object: config.copy_object, root, dma, userd_dma: None,
        backing: ProbeBacking::Local { _reservation: config.vram }, bounce: Some(bounce),
    })
}

/// Stage a sysmem-only private PDB, instance/RAMFC and USERD. This prepares
/// one empty channel; firmware rejection stops before bind or publication.
///
/// # Safety
/// The tail must be a coherent DMA lease for the original exclusive GA104 PF
/// and be disjoint from all firmware buffers. Prove class/route support and
/// method size and reserve both RM handles. Hold this lease and its IOMMU
/// mapping through independently verified teardown on every outcome.
pub unsafe fn prepare_coherent<'a>(
    session: &mut Session<'_, '_>, io: &mut impl Mmio, clock: &mut impl Clock,
    config: CoherentConfig, tail: Dma<'a>,
) -> Result<Prepared<'a>, Failure> {
    unsafe { prepare_coherent_seeded(session, io, clock, config, tail, 0xb7) }
        .map(|(prepared, _)| prepared)
}

/// Like [`prepare_coherent`], with a seeded payload and the untouched DMA
/// suffix. The suffix excludes every page reachable by this allocation.
///
/// # Safety
/// The ownership and pinning requirements of [`prepare_coherent`] apply,
/// including on failure. Never merge the used prefix back into the suffix.
pub unsafe fn prepare_coherent_seeded<'a>(
    session: &mut Session<'_, '_>, io: &mut impl Mmio, clock: &mut impl Clock,
    config: CoherentConfig, tail: Dma<'a>, seed: u8,
) -> Result<(Prepared<'a>, Dma<'a>), Failure> {
    unsafe { prepare_coherent_inner(session, io, clock, config, tail, CopyPayload::seeded(seed), None) }
}

/// Prepare coherent sysmem copy backing and one GPU-local bounce page reserved by the host and registered with RM.
/// The page is consumed and remains reserved even if preparation or later
/// channel/VAS teardown fails.
///
/// # Safety
/// Meet the ownership and pinning requirements of prepare_coherent_seeded.
/// Supply a page from a verified registration in this session generation and client.
/// Keep its registration and physical backing reserved until
/// independently verified full reset, including on every failure path.
pub unsafe fn prepare_coherent_vram_seeded<'a>(
    session: &mut Session<'_, '_>, io: &mut impl Mmio, clock: &mut impl Clock,
    config: CoherentConfig, tail: Dma<'a>, seed: u8, page: RegisteredCopyPage,
) -> Result<(Prepared<'a>, Dma<'a>), Failure> {
    unsafe { prepare_coherent_vram_payload(session, io, clock, config, tail, CopyPayload::seeded(seed), page) }
}

/// Prepare a seeded VRAM round trip with a checked single-page transfer size.
///
/// # Safety
/// The ownership and pinning requirements of [`prepare_coherent_vram_seeded`] apply.
pub unsafe fn prepare_coherent_vram_payload<'a>(
    session: &mut Session<'_, '_>, io: &mut impl Mmio, clock: &mut impl Clock,
    config: CoherentConfig, tail: Dma<'a>, payload: CopyPayload, page: RegisteredCopyPage,
) -> Result<(Prepared<'a>, Dma<'a>), Failure> {
    unsafe { prepare_coherent_inner(session, io, clock, config, tail, payload, Some(page)) }
}

unsafe fn prepare_coherent_inner<'a>(
    session: &mut Session<'_, '_>, io: &mut impl Mmio, clock: &mut impl Clock,
    config: CoherentConfig, tail: Dma<'a>, payload: CopyPayload,
    registered_page: Option<RegisteredCopyPage>,
) -> Result<(Prepared<'a>, Dma<'a>), Failure> {
    let failure = |stage| move |error| Failure { stage, error };
    let bounce_mapping = if let Some(owner) = &registered_page {
        let invalid = failure(Stage::Layout)(Error::Gsp("invalid registered copy VRAM extent"));
        let extent = owner.extent();
        let end = extent.addr.checked_add(extent.size).ok_or(invalid)?;
        let va = config.window.checked_add(5 * PAGE).ok_or(invalid)?;
        let backing = extent.addr..end;
        let aperture = pte::Aperture::LocalVideo;
        let access = pte::Access::ReadWrite;
        pte::copy_leaf(aperture, backing.clone(), extent.addr, access).ok_or(invalid)?;
        Some(Mapping { va, aperture, backing, page: extent.addr, access })
    } else {
        None
    };
    let (dma, tail) = SmokeDma::reserve_payload(tail, config.method_bytes, config.window, payload)
        .map_err(failure(Stage::Layout))?;
    let dma = ManuallyDrop::new(dma);
    const TABLES_AND_INSTANCE: usize = (TABLE_PAGES + 1) * PAGE_BYTES;
    const REQUIRED: usize = TABLES_AND_INSTANCE + PAGE_BYTES;
    if tail.len() < REQUIRED {
        return Err(failure(Stage::Layout)(Error::BufferTooSmall { need: REQUIRED, have: tail.len() }));
    }
    let (memory, rest) = tail.cpu.split_at_mut(TABLES_AND_INSTANCE);
    let mut tables = ManuallyDrop::new(Dma::new(memory, tail.bus));
    let userd_io = tail.bus + TABLES_AND_INSTANCE as u64;
    let (userd_page, unused) = rest.split_at_mut(PAGE_BYTES);
    let mut userd = ManuallyDrop::new(Dma::new(userd_page, userd_io));
    let instance = userd_io - PAGE;
    let ring = dma.page_va(Page::Ring);
    let plan = CopyChannel {
        va_space: config.vaspace, channel_id: config.channel.id, runqueue: config.runqueue,
        copy_engine_type: config.channel.engine, ring_va: ring..ring + PAGE,
        aperture: pte::Aperture::CoherentSystem,
        instance: instance..instance + PAGE, userd_page: userd_io..userd_io + PAGE,
        method_dma: dma.method_range(), reported_method_bytes: config.method_bytes,
    };
    plan.encode().map_err(failure(Stage::Layout))?;

    tables.cpu[TABLES_AND_INSTANCE - PAGE_BYTES..].fill(0);
    userd.cpu.fill(0);
    let bounce = bounce_mapping.as_ref().map(|mapping| mapping.va);
    let mappings = dma.mappings();
    let root = if let Some(mapping) = bounce_mapping {
        let [source, destination, fence, ring, push] = mappings;
        unsafe { copy_vm::stage_coherent(&mut tables, config.window,
            &[source, destination, fence, ring, push, mapping]) }
    } else {
        unsafe { copy_vm::stage_coherent(&mut tables, config.window, &mappings) }
    }.map_err(failure(Stage::Tables))?;
    finish_prepare(session, io, clock, PrepareChannel {
        plan, copy_object: config.copy_object, root, dma, userd_dma: Some(userd),
        backing: ProbeBacking::Coherent { _tables_and_instance: tables, _registered_page: registered_page }, bounce,
    }).map(|prepared| (prepared, Dma::new(unused, userd_io + PAGE)))
}

struct PrepareChannel<'a> {
    plan: CopyChannel,
    copy_object: u32,
    root: u64,
    dma: ManuallyDrop<SmokeDma<'a>>,
    userd_dma: Option<ManuallyDrop<Dma<'a>>>,
    backing: ProbeBacking<'a>,
    bounce: Option<u64>,
}

fn finish_prepare<'a>(
    session: &mut Session<'_, '_>, io: &mut impl Mmio, clock: &mut impl Clock, setup: PrepareChannel<'a>,
) -> Result<Prepared<'a>, Failure> {
    let failure = |stage| move |error| Failure { stage, error };
    let PrepareChannel { plan, copy_object, root, dma, userd_dma, backing, bounce } = setup;
    let range = root..root + PAGE;
    let (vas, tlb_aperture) = match plan.aperture {
        pte::Aperture::LocalVideo => (unsafe { ExternalVas::new(plan.va_space, range) }, tlb::Aperture::LocalVram),
        pte::Aperture::CoherentSystem => (unsafe { ExternalVas::coherent_sysmem(plan.va_space, range) }, tlb::Aperture::CoherentSystem),
    };
    let mut vas = vas.ok_or_else(|| failure(Stage::Layout)(Error::Gsp("invalid copy page directory placement")))?;
    vas.allocate(session, io, clock).map_err(failure(Stage::AddressSpace))?;
    unsafe { vas.attach(session, io, clock) }.map_err(failure(Stage::AddressSpace))?;
    unsafe { tlb::invalidate_new(io, clock, root, tlb_aperture) }.map_err(failure(Stage::Tlb))?;
    unsafe { session.alloc_copy_channel(io, clock, &plan) }.map_err(failure(Stage::Channel))?;
    let mut channel = unsafe { CopyLifecycle::from_allocated(&plan, copy_object, ()) }
        .map_err(|_| failure(Stage::CopyEngine)(Error::Gsp("invalid copy engine handle")))?;
    let token = channel.prepare(session, io, clock).map_err(failure(Stage::CopyEngine))?;
    let userd = match userd_dma {
        Some(page) => unsafe { CopyUserd::new_coherent(&plan, token, page) },
        None => unsafe { CopyUserd::new(&plan, token) },
    }.map_err(failure(Stage::Ring))?;
    userd.require_fresh(io).map_err(failure(Stage::Ring))?;
    if !fault_free_snapshot(session, io, clock).map_err(failure(Stage::Ring))? {
        return Err(failure(Stage::Ring)(Error::Gsp("GSP event backlog after copy channel setup")));
    }
    let ring = Ring::new(RING_ENTRIES, token).map_err(|_| failure(Stage::Ring)(Error::Gsp("invalid copy GPFIFO")))?;
    Ok(Prepared { probe: Probe { dma, channel, userd, backing, vas,
        copy_fence_token: FENCE_TOKEN, terminal_fence_token: TERMINAL_FENCE_TOKEN,
        ring, bounce: None, nonblocking_irq: false, published: 0 }, token, bounce,
        nonblocking_irq: false })
}

/// Prepare and immediately submit the two 64-byte copies and a fence.
///
/// # Safety
/// The ownership and backing requirements of [`prepare`] and
/// [`Prepared::publish`] apply through hardware teardown, including errors.
pub unsafe fn start<'a>(
    session: &mut Session<'_, '_>, io: &mut impl Mmio, clock: &mut impl Clock,
    images: &mut [[u8; PAGE_BYTES]; TABLE_PAGES], config: Config, dma: SmokeDma<'a>,
) -> Result<Probe<'a>, Failure> {
    let prepared = unsafe { prepare(session, io, clock, images, config, dma) }?;
    unsafe { prepared.publish(session, io, clock) }
}

fn fault_free_snapshot(session: &mut Session<'_, '_>, io: &mut impl Mmio,
                       clock: &mut impl Clock) -> Result<bool, Error> {
    let drained = session.poll_events(io, clock, EVENT_BUDGET)?;
    if session.first_fault().is_some() {
        return Err(Error::Gsp("GSP reported a fault during the copy probe"));
    }
    Ok(drained < EVENT_BUDGET)
}

unsafe fn queue_copy<M: Mmio>(
    io: &mut M, ring: &mut Ring, userd: &mut CopyUserd<'_>, dma: &mut SmokeDma<'_>, bounce: Option<u64>,
    nonblocking_irq: bool, copy_fence_token: u32, terminal_fence_token: u32,
) -> Result<(), Error> {
    let (source, destination, fence_addr) = dma.transfer_addresses();
    let invalid = Error::Gsp("invalid one-shot copy addresses");
    let terminal = push::copy_terminal_sys_fence_irq(
        dma.terminal_fence_address(), terminal_fence_token, nonblocking_irq)
        .ok_or(invalid)?;
    let mut packet = [0; 30];
    push::Push::new(&mut packet[..2])
        .inc(push::SUBC_COPY, push::method::SET_OBJECT, &[push::AMPERE_DMA_COPY_B])
        .map_err(|_| Error::Gsp("copy object binding packet invalid"))?;
    let words = if let Some(bounce) = bounce {
        let methods = push::copy_roundtrip(source, bounce, destination, dma.transfer_bytes(), fence_addr, copy_fence_token)
            .ok_or(invalid)?;
        packet[2..2 + methods.len()].copy_from_slice(&methods);
        2 + methods.len()
    } else {
        let methods = push::copy_linear(source, destination, dma.transfer_bytes(), fence_addr, copy_fence_token)
            .ok_or(invalid)?;
        packet[2..2 + methods.len()].copy_from_slice(&methods);
        2 + methods.len()
    };
    let end = words + terminal.len();
    packet[words..end].copy_from_slice(&terminal);
    let push_addr = dma.page_va(Page::Push);
    // SAFETY: no producer has published an entry referencing these two pages.
    let push_page = unsafe { dma.page_mut(Page::Push) };
    for (slot, word) in push_page.chunks_exact_mut(4).zip(&packet[..end]) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
    let ring_page = unsafe { dma.page_mut(Page::Ring) };
    let mut port = Port { io, userd, ring_page, put: 0, error: None };
    match ring.submit_push(&mut port, push_addr, end as u32) {
        Ok(_) => Ok(()),
        Err(_) => Err(port.error.unwrap_or(Error::Gsp("copy GPFIFO publication rejected"))),
    }
}

struct Port<'a, 'dma, M> {
    io: &'a mut M,
    userd: &'a mut CopyUserd<'dma>,
    ring_page: &'a mut [u8],
    put: u32,
    error: Option<Error>,
}

impl<M: Mmio> Channel for Port<'_, '_, M> {
    fn write_entry(&mut self, index: u32, entry: u64) {
        let at = index as usize * 8;
        self.ring_page[at..at + 8].copy_from_slice(&entry.to_le_bytes());
    }
    fn read_userd(&mut self, offset: usize) -> Result<u32, sex_satin::ring::Error> {
        assert_eq!(offset, USERD_GP_GET);
        match self.userd.get(self.io) {
            Ok(get) => Ok(get),
            Err(error) => {
                self.error = Some(error);
                Err(sex_satin::ring::Error::ReadFailed)
            }
        }
    }
    fn write_userd(&mut self, offset: usize, value: u32) {
        assert_eq!(offset, USERD_GP_PUT);
        self.put = value;
    }
    fn barrier(&mut self) { fence(Ordering::SeqCst); }
    fn doorbell(&mut self, _: u32) {
        // SAFETY: Satin orders the complete DMA packet and ring entry before
        // this call, and the port is used only for its private coherent arena.
        self.error = unsafe { self.userd.publish_and_notify(self.io, self.put) }.err();
    }
    fn notify(&mut self, token: u32) -> bool {
        self.doorbell(token);
        self.error.is_none()
    }
}
