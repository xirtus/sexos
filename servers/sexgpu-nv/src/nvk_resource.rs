// SPDX-License-Identifier: GPL-3.0-only
use sex_gpu_nv::Error;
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

    pub(super) fn await_free(&self) -> Result<(), Error> {
        if sex_pdx::pdx_reply(self.owner.0, r::HANDLE) != 0 {
            return Err(Error::Gsp("NVK allocation reply failed"));
        }
        next_request(Some(self.owner));
        Ok(())
    }

    pub(super) fn finish(&self, success: bool) {
        let _ = sex_pdx::pdx_reply(self.owner.0, if success { 0 } else { r::LOST });
    }
}
