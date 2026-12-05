// SPDX-License-Identifier: GPL-3.0-only
//! The guarded combined fixture owns PD53 and serializes operations on the
//! same RM session. Resource addresses belong to a separate, channel-less VAS.
use super::{
    nvk_resource::{self, Active, Client},
    nvk_submit::{self, Queue},
    vram_memlist,
    vtd_guard::{check_events, GuardClock},
    Bar0,
};
use sex_gpu_nv::{display_vram::CopyVramReservation, rm::Session, Dma, Error};
use sex_pdx::{
    nvidia_gpu::{resource as r, submit as s},
    PdxMessage,
};

enum Phase {
    Ready,
    InFlight,
    Complete,
    Lost,
}

pub(super) struct Dispatcher<'a> {
    epoch: u64,
    phase: Phase,
    queue: Option<Queue>,
    resource: Option<(Active<'a>, r::Memory)>,
    dma: Option<Dma<'a>>,
    vram: CopyVramReservation,
}

impl<'a> Dispatcher<'a> {
    pub(super) fn new(epoch: u64, dma: Dma<'a>, vram: CopyVramReservation) -> Self {
        Self {
            epoch,
            phase: Phase::Ready,
            queue: None,
            resource: None,
            dma: Some(dma),
            vram,
        }
    }

    /// Before launch, this loop is the only owner of the inbox and can
    /// perform one RM or MMIO mutation at a time. No callback receives PDX
    /// during a hardware operation. Retire any resource before consuming
    /// the dispatch opportunity, since the fixture has no verified STOP.
    pub(super) fn await_submit(
        &mut self,
        session: &mut Session<'_, '_>,
        bar0: &mut Bar0,
        clock: &mut GuardClock,
    ) -> Result<(), Error> {
        if !matches!(self.phase, Phase::Ready) {
            return Err(Error::Gsp("NVK dispatcher cannot reopen mutations"));
        }
        loop {
            nvk_resource::first_epoch()?;
            check_events(session, bar0, clock)?;
            if let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
                match m.type_id {
                    r::OP => {
                        if let Err(error) = self.resource_request(session, bar0, clock, m) {
                            self.phase = Phase::Lost;
                            reply(m, r::LOST);
                            return Err(error);
                        }
                    }
                    s::OP => {
                        if self.submit_request(m) {
                            self.phase = Phase::InFlight;
                            return Ok(());
                        }
                    }
                    _ => super::reply_or_reject(m),
                }
            } else {
                clock.wait()?;
            }
        }
    }

    fn resource_request(
        &mut self,
        session: &mut Session<'_, '_>,
        bar0: &mut Bar0,
        clock: &mut GuardClock,
        m: PdxMessage,
    ) -> Result<(), Error> {
        if let Some((resource, memory)) = self.resource.as_mut() {
            match resource.request(session, bar0, clock, m)? {
                nvk_resource::Response::Rejected(value) => reply(m, value),
                nvk_resource::Response::Reply(value) => checked_reply(m, value)?,
                nvk_resource::Response::Retire => {
                    if *memory == r::Memory::Vram {
                        check_events(session, bar0, clock)?;
                        vram_memlist::retire_registration(session, bar0, clock, true)?;
                    }
                    nvk_resource::first_epoch()?;
                    checked_reply(m, 0)?;
                    self.resource = None;
                }
            }
            return Ok(());
        }

        let client = match Client::accept(self.epoch, m) {
            Ok(client) => client,
            Err(error) => {
                reply(m, error);
                return Ok(());
            }
        };
        let Some(dma) = self.dma.take() else {
            reply(m, r::BUSY);
            return Ok(());
        };
        let memory = client.memory();
        let vram = if memory == r::Memory::Vram {
            vram_memlist::register(session, bar0, clock, &self.vram)?;
            vram_memlist::wait_registration_quiet(session, bar0, clock, GuardClock::wait)?;
            Some(&self.vram)
        } else {
            None
        };
        let resource = client.begin(session, bar0, clock, vram, dma)?;
        self.resource = Some((resource, memory));
        checked_reply(m, client.handle())
    }

    fn submit_request(&mut self, m: PdxMessage) -> bool {
        if let Some(queue) = self.queue.as_mut() {
            if m.arg0 == s::DISPATCH && self.resource.is_some() {
                reply(m, queue.defer_dispatch(m));
                return false;
            }
            match queue.request(m) {
                nvk_submit::Response::Reply(value) => reply(m, value),
                nvk_submit::Response::Dispatch => return true,
            }
        } else {
            match Queue::accept(self.epoch, m) {
                Ok(queue) => {
                    if sex_pdx::pdx_reply(m.caller_pd, queue.handle()) == 0 {
                        self.queue = Some(queue);
                    }
                }
                Err(error) => reply(m, error),
            }
        }
        false
    }

    pub(super) fn acknowledge(&self, published: bool) {
        if let Some(queue) = &self.queue {
            queue.acknowledge(published);
        }
    }

    /// While the GR fixture is in flight, only memory-free protocol
    /// operations are possible here. The service has no Session or BAR0.
    pub(super) fn service_one(&self) {
        if let Some(queue) = &self.queue {
            queue.retry_ack();
        }
        if let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
            self.observe(m);
        }
    }

    pub(super) fn finish(&mut self, verified: bool) {
        self.phase = if verified {
            Phase::Complete
        } else {
            Phase::Lost
        };
        if let Some(queue) = self.queue.as_mut() {
            queue.finish(verified);
        }
    }

    pub(super) fn serve_terminal(&self) -> ! {
        loop {
            self.service_one();
            if let Some(queue) = &self.queue {
                queue.wait_for_activity();
            } else {
                sex_pdx::sys_wait_self();
            }
        }
    }

    fn observe(&self, m: PdxMessage) {
        let lost = matches!(self.phase, Phase::Lost) || nvk_resource::first_epoch().is_err();
        match m.type_id {
            r::OP => reply(m, if lost { r::LOST } else { r::BUSY }),
            s::OP if lost => reply(m, s::LOST),
            s::OP => reply(
                m,
                self.queue
                    .as_ref()
                    .map_or(s::LOST, |queue| queue.observe(m)),
            ),
            _ => super::reply_or_reject(m),
        }
    }
}

fn reply(m: PdxMessage, word: u64) {
    let _ = sex_pdx::pdx_reply(m.caller_pd, word);
}

fn checked_reply(m: PdxMessage, word: u64) -> Result<(), Error> {
    if sex_pdx::pdx_reply(m.caller_pd, word) != 0 {
        return Err(Error::Gsp("NVK dispatcher reply failed"));
    }
    Ok(())
}
