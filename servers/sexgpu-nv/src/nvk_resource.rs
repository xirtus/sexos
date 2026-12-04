// SPDX-License-Identifier: GPL-3.0-only
use super::{
    vtd_guard::{check_events, GuardClock},
    Bar0,
};
use sex_gpu_nv::{
    copy_vm, external_vas::ExternalVas, layout::Range, pte, rm::Session, tlb, Dma, Error,
};
use sex_pdx::{nvidia_gpu::resource as r, PdxMessage};

pub(super) struct Client {
    owner: (u32, u32),
}

fn next_request(owner: Option<(u32, u32)>) -> PdxMessage {
    loop {
        while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
            if m.type_id != r::OP {
                super::reply_or_reject(m);
                continue;
            }
            match r::validate(owner, (m.caller_pd, m.caller_task), m.arg0, m.arg1, m.arg2) {
                Ok(()) => return m,
                Err(e) => {
                    let _ = sex_pdx::pdx_reply(m.caller_pd, e);
                }
            }
        }
        sex_pdx::sys_wait_self();
    }
}

impl Client {
    pub(super) fn await_allocation() -> Self {
        let m = next_request(None);
        Self {
            owner: (m.caller_pd, m.caller_task),
        }
    }

    fn reply(&self, word: u64) -> Result<(), Error> {
        if sex_pdx::pdx_reply(self.owner.0, word) == 0 {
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
        extent: Range,
        mut dma: Dma,
    ) -> Result<(), Error> {
        let mut state = r::VaState::Fresh;
        let mut vas = None;
        self.reply(r::HANDLE)?;
        loop {
            let m = next_request(Some(self.owner));
            let next = match state.transition(m.arg0) {
                Ok(next) => next,
                Err(error) => {
                    self.reply(error)?;
                    continue;
                }
            };
            if m.arg0 == r::FREE {
                return Ok(());
            }
            check_events(session, io, clock)?;
            match m.arg0 {
                r::MAP => {
                    let iommu = sex_pdx::dma_lend::info();
                    if !iommu.active
                        || iommu.domain == 0
                        || iommu.pages_lent != 0
                        || dma.bus == 0
                        || dma.bus % r::ALIGN != 0
                        || extent.size != r::BYTES
                    {
                        return Err(Error::Gsp("unqualified NVK table backing"));
                    }
                    let pages: [_; 8] = core::array::from_fn(|index| {
                        let offset = index as u64 * r::ALIGN;
                        copy_vm::Mapping {
                            va: r::VA + offset,
                            aperture: pte::Aperture::LocalVideo,
                            backing: extent.addr..extent.end(),
                            page: extent.addr + offset,
                            access: pte::Access::ReadWrite,
                        }
                    });
                    // The exclusive DMA tail outlives this boot-only service. The new
                    // hierarchy has no channels or other users. No submit op exists.
                    let root = unsafe { copy_vm::stage_coherent(&mut dma, r::VA, &pages) }?;
                    let mut space =
                        unsafe { ExternalVas::coherent_sysmem(0x90f1_0001, root..root + r::ALIGN) }
                            .ok_or(Error::Gsp("invalid NVK VAS root"))?;
                    space.allocate(session, io, clock)?;
                    unsafe {
                        space.attach(session, io, clock)?;
                        tlb::invalidate_new(io, clock, root, tlb::Aperture::CoherentSystem)?;
                    }
                    vas = Some(space);
                }
                r::UNMAP => {
                    let space = vas.as_mut().ok_or(Error::Gsp("missing NVK VAS"))?;
                    // The VAS has never had a channel and no command can reference
                    // it. Destroy the whole address space and keep both allocations
                    // pinned, even after a timeout or an ambiguous reply.
                    unsafe { space.request_teardown(session, io, clock) }?;
                }
                _ => {}
            }
            check_events(session, io, clock)?;
            state = next;
            self.reply(if m.arg0 == r::RESERVE { r::VA } else { 0 })?;
        }
    }

    pub(super) fn finish(&self, success: bool) {
        let _ = sex_pdx::pdx_reply(self.owner.0, if success { 0 } else { r::LOST });
    }
}
