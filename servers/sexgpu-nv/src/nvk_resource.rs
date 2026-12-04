// SPDX-License-Identifier: GPL-3.0-only
use super::{
    nvk_inbox,
    vtd_guard::{check_events, GuardClock},
    Bar0,
};
use sex_gpu_nv::{
    copy_vm, external_vas::ExternalVas, layout::Range, pte, rm::Session, tlb, Dma, Error,
};
use sex_pdx::{
    nvidia_gpu::{self, resource as r},
    PdxMessage,
};

const TABLE_BYTES: usize = copy_vm::TABLE_PAGES * copy_vm::PAGE_BYTES;
const VAS_HANDLES: [u32; r::MAP_SLOTS] = [0x90f1_0001, 0x90f1_0002];
const _: () = assert!(copy_vm::WINDOW_BYTES == r::VA_WINDOW_BYTES);

pub(super) struct Client(r::Owner);

/// The active allocation retains the exclusive DMA arena. A missing lease
/// means retirement has started or an operation failed after admission.
/// Its private VAS has no channels and is separate from the GR fixture VAS.
pub(super) struct Active<'a> {
    owner: r::Owner,
    dma: Dma<'a>,
    aperture: pte::Aperture,
    backing: core::ops::Range<u64>,
    lease: Option<r::VaLease>,
    vas: Option<ExternalVas>,
}

pub(super) enum Response {
    Rejected(u64),
    Reply(u64),
    Retire,
}

fn first_epoch() -> Result<u64, Error> {
    match (
        nvidia_gpu::current_epoch(nvidia_gpu::SLOT),
        sex_pdx::crash_log::self_epoch(),
    ) {
        (Ok(1), Ok(1)) => Ok(1),
        _ => Err(Error::Gsp(
            "NVK resource requires the original GPU lease and service epoch",
        )),
    }
}

impl Client {
    pub(super) fn await_allocation() -> Option<Self> {
        let epoch = first_epoch().ok()?;
        loop {
            let m = nvk_inbox::wait_for(r::OP);
            match Self::accept(epoch, m) {
                Ok(client) => return Some(client),
                Err(e) => {
                    let _ = sex_pdx::pdx_reply(m.caller_pd, e);
                }
            }
        }
    }

    pub(super) fn accept(epoch: u64, m: PdxMessage) -> Result<Self, u64> {
        r::Owner::new((m.caller_pd, m.caller_task), epoch, m.arg0, m.arg1, m.arg2).map(Self)
    }

    pub(super) fn handle(&self) -> u64 {
        self.0.handle()
    }

    pub(super) fn memory(&self) -> r::Memory {
        self.0.allocation().memory()
    }

    fn reply(&self, word: u64) -> Result<(), Error> {
        if sex_pdx::pdx_reply(self.0.pd(), word) == 0 {
            Ok(())
        } else {
            Err(Error::Gsp("NVK resource reply failed"))
        }
    }

    pub(super) fn serve(
        &self,
        session: &mut Session<'_, '_>,
        io: &mut Bar0,
        clock: &mut GuardClock,
        vram: Option<Range>,
        dma: Dma,
    ) -> Result<(), Error> {
        let mut active = self.begin(session, io, clock, vram, dma)?;
        self.reply(self.handle())?;
        loop {
            let m = nvk_inbox::wait_for(r::OP);
            match active.request(session, io, clock, m)? {
                Response::Rejected(value) => {
                    let _ = sex_pdx::pdx_reply(m.caller_pd, value);
                }
                Response::Reply(value) => self.reply(value)?,
                Response::Retire => return Ok(()),
            }
        }
    }

    /// Initialize the one allocation after the caller has qualified the
    /// fresh device and obtained exclusive backing for this GPU epoch.
    pub(super) fn begin<'a>(
        &self,
        session: &mut Session<'_, '_>,
        io: &mut Bar0,
        clock: &mut GuardClock,
        vram: Option<Range>,
        dma: Dma<'a>,
    ) -> Result<Active<'a>, Error> {
        let bytes = self.0.allocation().bytes();
        let table_bytes = TABLE_BYTES * r::MAP_SLOTS;
        let sysmem_bytes = if self.memory() == r::Memory::CoherentSystem {
            bytes
        } else {
            0
        };
        let required = table_bytes + sysmem_bytes as usize;
        let iommu = sex_pdx::dma_lend::info();
        if !iommu.active
            || iommu.domain != clock.0.domain
            || iommu.pages_lent != 0
            || dma.bus == 0
            || dma.bus % r::ALIGN != 0
            || dma
                .bus
                .checked_add(required as u64)
                .is_none_or(|end| end > 1 << 47)
            || dma.len() < required
        {
            return Err(Error::Gsp("unqualified NVK DMA backing"));
        }
        let (aperture, backing) = match (self.memory(), vram) {
            (r::Memory::CoherentSystem, None) => {
                let start = dma.bus + table_bytes as u64;
                dma.cpu[table_bytes..required].fill(0);
                (pte::Aperture::CoherentSystem, start..start + bytes)
            }
            (r::Memory::Vram, Some(extent)) if extent.size == r::BYTES => {
                let end = extent
                    .addr
                    .checked_add(bytes)
                    .ok_or(Error::Gsp("invalid NVK VRAM backing"))?;
                (pte::Aperture::LocalVideo, extent.addr..end)
            }
            _ => return Err(Error::Gsp("missing NVK memory backing")),
        };
        if pte::copy_leaf(
            aperture,
            backing.clone(),
            backing.start,
            pte::Access::ReadWrite,
        )
        .is_none()
            || pte::copy_leaf(
                aperture,
                backing.clone(),
                backing.end - r::ALIGN,
                pte::Access::ReadWrite,
            )
            .is_none()
        {
            return Err(Error::Gsp("unqualified NVK memory backing"));
        }
        first_epoch()?;
        check_events(session, io, clock)?;
        Ok(Active {
            owner: self.0,
            dma,
            aperture,
            backing,
            lease: Some(r::VaLease::default()),
            vas: None,
        })
    }

    pub(super) fn finish(&self, success: bool) {
        let _ = self.reply(if success && first_epoch().is_ok() {
            0
        } else {
            r::LOST
        });
    }
}

impl Active<'_> {
    /// Handle one request without receiving or replying. On Retire the
    /// caller must finish VRAM registration teardown before acknowledging.
    /// A hardware error clears the lease and must quarantine the epoch.
    pub(super) fn request(
        &mut self,
        session: &mut Session<'_, '_>,
        io: &mut Bar0,
        clock: &mut GuardClock,
        m: PdxMessage,
    ) -> Result<Response, Error> {
        let Some(lease) = self.lease else {
            return Ok(Response::Rejected(r::LOST));
        };
        let (next, action) = match lease.request(
            self.owner,
            (m.caller_pd, m.caller_task),
            m.arg0,
            m.arg1,
            m.arg2,
        ) {
            Ok(request) => request,
            Err(error) => return Ok(Response::Rejected(error)),
        };
        self.lease = None;
        first_epoch()?;
        check_events(session, io, clock)?;
        let reply = match action {
            r::Action::Free => return Ok(Response::Retire),
            r::Action::Map { va, slot } => {
                const MAX_PAGES: usize = (r::BYTES / r::ALIGN) as usize;
                let pages: [_; MAX_PAGES] = core::array::from_fn(|index| {
                    let offset = index as u64 * r::ALIGN;
                    copy_vm::Mapping {
                        va: va + offset,
                        aperture: self.aperture,
                        backing: self.backing.clone(),
                        page: self.backing.start + offset,
                        access: pte::Access::ReadWrite,
                    }
                });
                let offset = slot * TABLE_BYTES;
                let mut slot_tables = Dma::new(
                    &mut self.dma.cpu[offset..offset + TABLE_BYTES],
                    self.dma.bus + offset as u64,
                );
                // Each publication uses different pages and an RM handle.
                // The service parks on error and retains all backing until
                // reset. No channels can reference either VAS.
                let root = unsafe {
                    copy_vm::stage_coherent(
                        &mut slot_tables,
                        r::VA,
                        &pages[..(self.owner.allocation().bytes() / r::ALIGN) as usize],
                    )
                }?;
                let space = unsafe {
                    ExternalVas::coherent_sysmem(VAS_HANDLES[slot], root..root + r::ALIGN)
                }
                .ok_or(Error::Gsp("invalid NVK VAS root"))?;
                let space = self.vas.insert(space);
                space.allocate(session, io, clock)?;
                unsafe {
                    space.attach(session, io, clock)?;
                    tlb::invalidate_new(io, clock, root, tlb::Aperture::CoherentSystem)?;
                }
                0
            }
            r::Action::Unmap => {
                let space = self.vas.as_mut().ok_or(Error::Gsp("missing NVK VAS"))?;
                // The VAS has no channels. Teardown retains the table and
                // leaf backing through reset, including ambiguous replies.
                unsafe { space.request_teardown(session, io, clock) }?;
                self.vas = None;
                0
            }
            r::Action::Release => 0,
            r::Action::Reserve { va } => va,
        };
        first_epoch()?;
        check_events(session, io, clock)?;
        self.lease = Some(next);
        Ok(Response::Reply(reply))
    }
}
