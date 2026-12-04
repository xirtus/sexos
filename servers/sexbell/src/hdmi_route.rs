// SPDX-License-Identifier: GPL-3.0-only
use sex_pdx::crash_log::{PeerState, RETRY};

#[derive(Debug, PartialEq, Eq)]
pub enum PeerPoll {
    Live,
    Retry,
    Lost,
    Unavailable(u64),
}

/// A contended snapshot supplies no evidence that the GPU has stopped.
pub fn check_peer(result: Result<PeerState, u64>, epoch: u64) -> PeerPoll {
    match result {
        Ok(peer) if peer.live() && peer.epoch == epoch => PeerPoll::Live,
        Ok(_) => PeerPoll::Lost,
        Err(RETRY) => PeerPoll::Retry,
        Err(status) => PeerPoll::Unavailable(status),
    }
}
