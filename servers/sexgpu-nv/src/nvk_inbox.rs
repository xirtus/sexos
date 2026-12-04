// SPDX-License-Identifier: GPL-3.0-only
//! PD53 inbox routing for the standalone NVK service loops.
use sex_pdx::PdxMessage;

pub(super) fn wait_for(operation: u64) -> PdxMessage {
    loop {
        while let Some(message) = sex_pdx::pdx_try_listen_raw(0) {
            if message.type_id == operation {
                return message;
            }
            super::reply_or_reject(message);
        }
        sex_pdx::sys_wait_self();
    }
}

/// Consume at most one message, including a query or unsupported operation.
#[cfg(feature = "nvk-submit-service")]
pub(super) fn poll_for(operation: u64) -> Option<PdxMessage> {
    let message = sex_pdx::pdx_try_listen_raw(0)?;
    if message.type_id == operation {
        Some(message)
    } else {
        super::reply_or_reject(message);
        None
    }
}
