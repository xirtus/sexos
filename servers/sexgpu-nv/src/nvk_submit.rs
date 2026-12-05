// SPDX-License-Identifier: GPL-3.0-only
//! Caller-facing gate for the private, fixed Mesa add-one diagnostic.
use super::nvk_inbox;
use core::cell::Cell;
use sex_pdx::{nvidia_gpu::submit as s, PdxMessage};

const ACK_RETRY_TICKS: u64 = 10;

#[derive(Clone, Copy)]
enum DispatchAck {
    Unissued,
    Owed(u64),
    Delivered,
}

pub(super) struct Queue {
    context: s::Context,
    caller_pd: u32,
    dispatch_ack: Cell<DispatchAck>,
    #[cfg(feature = "nvk-resource-service")]
    caller_task: u32,
}

pub(super) enum Response {
    Reply(u64),
    Dispatch,
}

fn reply(m: PdxMessage, value: u64) {
    let _ = sex_pdx::pdx_reply(m.caller_pd, value);
}

fn sender(m: &PdxMessage) -> (u32, u32) {
    (m.caller_pd, m.caller_task)
}

impl Queue {
    pub(super) fn accept(epoch: u64, m: PdxMessage) -> Result<Self, u64> {
        if m.arg0 != s::CREATE {
            return Err(s::INVALID);
        }
        Ok(Self {
            context: s::Context::create(epoch, sender(&m), m.arg1, m.arg2)?,
            caller_pd: m.caller_pd,
            dispatch_ack: Cell::new(DispatchAck::Unissued),
            #[cfg(feature = "nvk-resource-service")]
            caller_task: m.caller_task,
        })
    }

    pub(super) fn handle(&self) -> u64 {
        self.context.handle()
    }

    pub(super) fn await_context(epoch: u64) -> Self {
        loop {
            let m = nvk_inbox::wait_for(s::OP);
            match Self::accept(epoch, m) {
                Ok(queue) => {
                    if sex_pdx::pdx_reply(m.caller_pd, queue.handle()) == 0 {
                        return queue;
                    }
                }
                Err(error) => reply(m, error),
            }
        }
    }

    pub(super) fn await_submit(&mut self) {
        loop {
            let m = nvk_inbox::wait_for(s::OP);
            match self.request(m) {
                Response::Dispatch => return,
                Response::Reply(value) => reply(m, value),
            }
        }
    }

    pub(super) fn acknowledge(&self, published: bool) {
        if matches!(self.dispatch_ack.get(), DispatchAck::Unissued) {
            self.dispatch_ack.set(DispatchAck::Owed(if published {
                s::POINT
            } else {
                s::LOST
            }));
        }
        self.retry_ack();
    }

    // A full inbox refunds the reply obligation. Keep the original response
    // so the client can clear its pending DISPATCH before issuing POLL.
    pub(super) fn retry_ack(&self) {
        if let DispatchAck::Owed(value) = self.dispatch_ack.get() {
            if sex_pdx::pdx_reply(self.caller_pd, value) == 0 {
                self.dispatch_ack.set(DispatchAck::Delivered);
            }
        }
    }

    pub(super) fn wait_for_activity(&self) {
        if matches!(self.dispatch_ack.get(), DispatchAck::Owed(_)) {
            // Space becoming available in the caller's inbox does not wake
            // this service. Use a timed wait even when no new calls arrive.
            if sex_pdx::sys_wait_self_ticks(ACK_RETRY_TICKS).is_err() {
                sex_pdx::sys_yield();
            }
        } else {
            sex_pdx::sys_wait_self();
        }
    }

    pub(super) fn service_one(&self) {
        self.retry_ack();
        if let Some(m) = nvk_inbox::poll_for(s::OP) {
            self.respond_after_dispatch(m);
        }
    }

    pub(super) fn finish(&mut self, verified: bool) {
        self.context.finish(verified);
    }

    pub(super) fn serve_terminal(&self) -> ! {
        loop {
            self.service_one();
            self.wait_for_activity();
        }
    }

    /// Handle one request without receiving or replying. Dispatch consumes
    /// the only submission opportunity and transfers control to the caller.
    pub(super) fn request(&mut self, m: PdxMessage) -> Response {
        let value = match m.arg0 {
            s::CREATE if (m.arg1, m.arg2) == (s::VERSION, 0) => s::BUSY,
            s::POLL => self
                .context
                .poll(sender(&m), m.arg1, m.arg2)
                .unwrap_or_else(|e| e),
            s::DISPATCH => match self.context.begin(sender(&m), m.arg1, m.arg2) {
                Ok(()) => return Response::Dispatch,
                Err(error) => error,
            },
            _ => s::INVALID,
        };
        Response::Reply(value)
    }

    #[cfg(feature = "nvk-resource-service")]
    pub(super) fn defer_dispatch(&self, m: PdxMessage) -> u64 {
        if sender(&m) == (self.caller_pd, self.caller_task)
            && (m.arg1, m.arg2) == (self.handle(), s::MESA_ADD_ONE)
        {
            s::BUSY
        } else {
            s::INVALID
        }
    }

    /// Observe a submission without consuming a dispatch opportunity.
    pub(super) fn observe(&self, m: PdxMessage) -> u64 {
        match m.arg0 {
            s::CREATE if (m.arg1, m.arg2) == (s::VERSION, 0) => s::BUSY,
            s::POLL => self
                .context
                .poll(sender(&m), m.arg1, m.arg2)
                .unwrap_or_else(|e| e),
            s::DISPATCH if m.arg2 == s::MESA_ADD_ONE => self
                .context
                .poll(sender(&m), m.arg1, s::POINT)
                .map_or_else(|error| error, |_| s::BUSY),
            _ => s::INVALID,
        }
    }

    fn respond_after_dispatch(&self, m: PdxMessage) {
        reply(m, self.observe(m));
    }
}
