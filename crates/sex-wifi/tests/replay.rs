// SPDX-License-Identifier: GPL-3.0-only
//! The replay check with frames out of order (block-ack reordering off): a frame
//! retried after later ones is taken once, a true replay never.
use sex_wifi::link::{replay_take, Late, REPLAY_WINDOW};

#[test]
fn reordered_frames_are_taken_once() {
    let (mut high, mut late) = (None, Late::EMPTY);
    for pn in [1u64, 2, 4, 5] { assert!(replay_take(&mut high, Some((&mut late, 0)), pn, pn as u16, 0)); }
    // PN 3 was retried after 4 and 5: new, so taken.
    assert!(replay_take(&mut high, Some((&mut late, 0)), 3, 3, 0));
    // Each of them again: replays.
    for pn in [1u64, 2, 3, 4, 5] { assert!(!replay_take(&mut high, Some((&mut late, 0)), pn, pn as u16, 0), "pn {pn}"); }
    assert_eq!(high, Some((5, 5, 0)));
}

#[test]
fn too_old_is_dropped_and_group_keys_stay_strict() {
    let (mut high, mut late) = (None, Late::EMPTY);
    assert!(replay_take(&mut high, Some((&mut late, 0)), 1000, 0, 0));
    assert!(!replay_take(&mut high, Some((&mut late, 0)), 1000 - REPLAY_WINDOW as u64, 0, 0));
    assert!(replay_take(&mut high, Some((&mut late, 0)), 1000 - REPLAY_WINDOW as u64 + 1, 0, 0));
    let mut group = None;
    assert!(replay_take(&mut group, None, 10, 0, 0));
    assert!(!replay_take(&mut group, None, 9, 0, 0));
}

#[test]
fn late_amsdu_subframes_each_once() {
    let (mut high, mut late) = (None, Late::EMPTY);
    assert!(replay_take(&mut high, Some((&mut late, 1)), 7, 7, 0));
    // PN 6 is an A-MSDU that came late: its subframes in order pass once.
    assert!(replay_take(&mut high, Some((&mut late, 1)), 6, 6, 0));
    assert!(replay_take(&mut high, Some((&mut late, 1)), 6, 6, 1));
    assert!(replay_take(&mut high, Some((&mut late, 1)), 6, 6, 2));
    assert!(!replay_take(&mut high, Some((&mut late, 1)), 6, 6, 1));
    assert!(!replay_take(&mut high, Some((&mut late, 1)), 6, 6, 0));
    // Other TIDs keep their own window.
    assert!(replay_take(&mut high, Some((&mut late, 2)), 5, 5, 0));
}

#[test]
fn every_tid_keeps_its_own_history() {
    let mut late = Late::EMPTY;
    let (mut h7, mut h8) = (None, None);
    for pn in [10u64, 11, 20] { assert!(replay_take(&mut h7, Some((&mut late, 7)), pn, 0, 0)); }
    assert!(replay_take(&mut h8, Some((&mut late, 8)), 74, 0, 0));
    assert!(!replay_take(&mut h7, Some((&mut late, 7)), 10, 0, 0), "TID 8 must not erase TID 7's PN 10");
}
