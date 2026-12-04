// SPDX-License-Identifier: GPL-3.0-only
//! Bell's persistent HDMI route uses the real crash-log peer-state ABI.
#![allow(dead_code)]

extern crate self as sex_pdx;
pub const SEXFS_V0_META_END_LBA: u64 = 47;
pub const SEXDRIVE_AP4_MULTI_BASE_LBA: u64 = 128;
pub mod program_store {
    pub const DIRECTORY_LBA: u64 = 2048;
}

#[path = "../crates/sex-pdx/src/crash_log.rs"]
pub mod crash_log;
#[path = "../servers/sexbell/src/hdmi_route.rs"]
mod hdmi_route;

use crash_log::{PeerLife, PeerState, DENIED, RETRY};
use hdmi_route::{check_peer, PeerPoll};

#[test]
fn contention_keeps_the_route_and_allows_the_same_epoch_to_revalidate() {
    assert_eq!(check_peer(Err(RETRY), 1), PeerPoll::Retry);
    let live = PeerState { epoch: 1, life: PeerLife::Live };
    assert_eq!(check_peer(Ok(live), 1), PeerPoll::Live);
}

#[test]
fn confirmed_gpu_exit_or_replacement_still_retires_the_route() {
    let dead = PeerState { epoch: 1, life: PeerLife::Dead };
    let replacement = PeerState { epoch: 2, life: PeerLife::Live };
    assert_eq!(check_peer(Ok(dead), 1), PeerPoll::Lost);
    assert_eq!(check_peer(Ok(replacement), 1), PeerPoll::Lost);
    assert_eq!(check_peer(Err(DENIED), 1), PeerPoll::Unavailable(DENIED));
}
