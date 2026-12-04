// SPDX-License-Identifier: GPL-3.0-only
use super::{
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

fn next_request() -> PdxMessage {
    loop {
        while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
            if m.type_id == r::OP {
                return m;
            }
            super::reply_or_reject(m);
        }
        sex_pdx::sys_wait_self();
    }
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
            let m = next_request();
            match r::Owner::new((m.caller_pd, m.caller_task), epoch, m.arg0, m.arg1, m.arg2) {
                Ok(owner) => return Some(Self(owner)),
                Err(e) => {
                    let _ = sex_pdx::pdx_reply(m.caller_pd, e);
                }
            }
        }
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
        let mut lease = r::VaLease::default();
        let mut vas = None;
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
        let (tables, tail) = dma.cpu.split_at_mut(table_bytes);
        let (aperture, backing) = match (self.memory(), vram) {
            (r::Memory::CoherentSystem, None) => {
                let start = dma.bus + table_bytes as u64;
                tail[..sysmem_bytes as usize].fill(0);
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
        self.reply(self.0.handle())?;
        loop {
            let m = next_request();
            let (next, action) =
                match lease.request(self.0, (m.caller_pd, m.caller_task), m.arg0, m.arg1, m.arg2) {
                    Ok(request) => request,
                    Err(error) => {
                        let _ = sex_pdx::pdx_reply(m.caller_pd, error);
                        continue;
                    }
                };
            first_epoch()?;
            check_events(session, io, clock)?;
            let reply = match action {
                r::Action::Free => return Ok(()),
                r::Action::Map { va, slot } => {
                    const MAX_PAGES: usize = (r::BYTES / r::ALIGN) as usize;
                    let pages: [_; MAX_PAGES] = core::array::from_fn(|index| {
                        let offset = index as u64 * r::ALIGN;
                        copy_vm::Mapping {
                            va: va + offset,
                            aperture,
                            backing: backing.clone(),
                            page: backing.start + offset,
                            access: pte::Access::ReadWrite,
                        }
                    });
                    let offset = slot * TABLE_BYTES;
                    let mut slot_tables = Dma::new(
                        &mut tables[offset..offset + TABLE_BYTES],
                        dma.bus + offset as u64,
                    );
                    // Each publication uses different pages and an RM handle.
                    // The service parks on error and retains all backing until
                    // reset. No channels can reference either VAS.
                    let root = unsafe {
                        copy_vm::stage_coherent(
                            &mut slot_tables,
                            r::VA,
                            &pages[..(bytes / r::ALIGN) as usize],
                        )
                    }?;
                    let space = unsafe {
                        ExternalVas::coherent_sysmem(VAS_HANDLES[slot], root..root + r::ALIGN)
                    }
                    .ok_or(Error::Gsp("invalid NVK VAS root"))?;
                    let space = vas.insert(space);
                    space.allocate(session, io, clock)?;
                    unsafe {
                        space.attach(session, io, clock)?;
                        tlb::invalidate_new(io, clock, root, tlb::Aperture::CoherentSystem)?;
                    }
                    0
                }
                r::Action::Unmap => {
                    let space = vas.as_mut().ok_or(Error::Gsp("missing NVK VAS"))?;
                    // The VAS has no channels. Teardown retains the table and
                    // leaf backing through reset, including ambiguous replies.
                    unsafe { space.request_teardown(session, io, clock) }?;
                    vas = None;
                    0
                }
                r::Action::Release => 0,
                r::Action::Reserve { va } => va,
            };
            first_epoch()?;
            check_events(session, io, clock)?;
            lease = next;
            self.reply(reply)?;
        }
    }

    pub(super) fn finish(&self, success: bool) {
        let _ = self.reply(if success && first_epoch().is_ok() {
            0
        } else {
            r::LOST
        });
    }
}
