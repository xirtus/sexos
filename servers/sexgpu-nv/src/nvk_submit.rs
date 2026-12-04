// SPDX-License-Identifier: GPL-3.0-only
//! Caller-facing gate for the private, fixed Mesa add-one diagnostic.
use sex_pdx::{nvidia_gpu::submit as s, PdxMessage};

pub(super) struct Queue {
    context: s::Context,
    caller_pd: u32,
}

fn reply(m: PdxMessage, value: u64) {
    let _ = sex_pdx::pdx_reply(m.caller_pd, value);
}

fn sender(m: &PdxMessage) -> (u32, u32) {
    (m.caller_pd, m.caller_task)
}

impl Queue {
    pub(super) fn await_context(epoch: u64) -> Self {
        loop {
            while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
                if m.type_id != s::OP {
                    super::reply_or_reject(m);
                } else if m.arg0 != s::CREATE {
                    reply(m, s::INVALID);
                } else {
                    match s::Context::create(epoch, sender(&m), m.arg1, m.arg2) {
                        Ok(context) => {
                            if sex_pdx::pdx_reply(m.caller_pd, context.handle()) == 0 {
                                return Self {
                                    context,
                                    caller_pd: m.caller_pd,
                                };
                            }
                        }
                        Err(error) => reply(m, error),
                    }
                }
            }
            sex_pdx::sys_wait_self();
        }
    }

    pub(super) fn await_submit(&mut self) {
        loop {
            while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
                if m.type_id == s::OP && m.arg0 == s::DISPATCH {
                    match self.context.begin(sender(&m), m.arg1, m.arg2) {
                        Ok(()) => return,
                        Err(error) => reply(m, error),
                    }
                } else {
                    self.respond(m);
                }
            }
            sex_pdx::sys_wait_self();
        }
    }

    pub(super) fn acknowledge(&self, published: bool) {
        // A full inbox cannot undo publication. The owner can poll the known
        // single point after draining its inbox.
        let _ = sex_pdx::pdx_reply(self.caller_pd, if published { s::POINT } else { s::LOST });
    }

    pub(super) fn service_one(&mut self) {
        if let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
            self.respond(m);
        }
    }

    pub(super) fn finish(&mut self, verified: bool) {
        self.context.finish(verified);
    }

    pub(super) fn serve_terminal(&mut self) -> ! {
        loop {
            while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
                self.respond(m);
            }
            sex_pdx::sys_wait_self();
        }
    }

    fn respond(&mut self, m: PdxMessage) {
        if m.type_id != s::OP {
            super::reply_or_reject(m);
            return;
        }
        let value = match m.arg0 {
            s::CREATE if (m.arg1, m.arg2) == (s::VERSION, 0) => s::BUSY,
            s::POLL => self
                .context
                .poll(sender(&m), m.arg1, m.arg2)
                .unwrap_or_else(|e| e),
            s::DISPATCH => self
                .context
                .begin(sender(&m), m.arg1, m.arg2)
                .err()
                .expect("submission already consumed"),
            _ => s::INVALID,
        };
        reply(m, value);
    }
}
