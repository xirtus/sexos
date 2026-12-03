// SPDX-License-Identifier: GPL-3.0-only
//! Host test for hot corners (slice S5): servers/silk-shell/src/hot_corners.rs.
#[path = "../servers/silk-shell/src/hot_corners.rs"]
mod hot_corners;
use hot_corners::*;

const W: i32 = 1280;
const H: i32 = 800;

#[test]
fn corner_pixels_only() {
    assert_eq!(at(0, 0, W, H), Some(Corner::TopLeft));
    assert_eq!(at(W - 1, 0, W, H), Some(Corner::TopRight));
    assert_eq!(at(0, H - 1, W, H), Some(Corner::BottomLeft));
    assert_eq!(at(W - 1, H - 1, W, H), Some(Corner::BottomRight));
    assert_eq!(at(1, 0, W, H), None);
    assert_eq!(at(0, 1, W, H), None);
    assert_eq!(at(640, 400, W, H), None);
    assert_eq!(at(0, 0, 0, 0), None);
}

// Rests past the dwell: the time each test call passes after the first in a corner.
const LATER: u64 = 10_000;

#[test]
fn boot_pointer_in_the_corner_does_not_fire() {
    let mut t = Tracker::new();
    assert_eq!(t.update(0, 0, W, H, false, 0), None);
    assert_eq!(t.update(0, 0, W, H, false, LATER), None);
    assert!(!t.armed());
}

#[test]
fn fires_once_after_resting_then_rearms_after_leaving() {
    let mut t = Tracker::new();
    assert_eq!(t.update(300, 300, W, H, false, 0), None);
    assert_eq!(t.update(3, 2, W, H, false, 10), None, "near is not in");
    assert_eq!(t.update(0, 0, W, H, false, 100), None, "just arrived: resting first");
    assert_eq!(t.update(0, 0, W, H, false, 100 + DWELL_MS - 1), None);
    assert_eq!(t.update(0, 0, W, H, false, 100 + DWELL_MS), Some(Corner::TopLeft));
    assert_eq!(t.update(0, 0, W, H, false, LATER), None, "staying does not repeat");
    assert_eq!(t.update(4, 4, W, H, false, LATER), None);
    assert_eq!(t.update(0, 0, W, H, false, LATER + 1000), None, "not far enough away to rearm");
    assert_eq!(t.update(REARM, 0, W, H, false, LATER + 1000), None);
    assert_eq!(t.update(0, 0, W, H, false, LATER + 2000), None);
    assert_eq!(t.update(0, 0, W, H, false, LATER + 2000 + DWELL_MS), Some(Corner::TopLeft));
}

#[test]
fn passing_through_the_corner_does_not_fire() {
    let mut t = Tracker::new();
    t.update(640, 400, W, H, false, 0);
    assert_eq!(t.update(0, 0, W, H, false, 100), None);
    assert_eq!(t.update(2, 1, W, H, false, 150), None, "slid out along the edge");
    assert_eq!(t.update(0, 0, W, H, false, 160), None, "back in: the rest starts again");
    assert_eq!(t.update(0, 0, W, H, false, 160 + DWELL_MS - 1), None);
}

#[test]
fn every_corner_fires() {
    for c in CORNERS {
        let mut t = Tracker::new();
        t.update(640, 400, W, H, false, 0);
        let (x, y) = c.point(W, H);
        assert_eq!(t.update(x, y, W, H, false, 1), None);
        assert_eq!(t.update(x, y, W, H, false, 1 + DWELL_MS), Some(c));
    }
}

#[test]
fn a_click_or_drag_in_the_corner_never_fires_and_disarms() {
    let mut t = Tracker::new();
    t.update(640, 400, W, H, false, 0);
    assert_eq!(t.update(0, 0, W, H, true, 10), None, "dragging into the corner");
    assert_eq!(t.update(0, 0, W, H, false, LATER), None, "released there: still nothing");
    t.update(100, 100, W, H, false, LATER);
    assert_eq!(t.update(0, 0, W, H, false, LATER + 10), None);
    assert_eq!(t.update(0, 0, W, H, true, LATER + 20), None, "clicked what is in the corner");
    assert_eq!(t.update(0, 0, W, H, false, LATER * 2), None, "the click disarmed it");
    t.update(100, 100, W, H, false, LATER * 2);
    assert_eq!(t.update(0, 0, W, H, false, LATER * 2 + 1), None);
    assert_eq!(t.update(0, 0, W, H, false, LATER * 2 + 1 + DWELL_MS), Some(Corner::TopLeft));
}

#[test]
fn settings_map_to_actions() {
    assert_eq!(Action::from_setting(0), Action::Nothing);
    assert_eq!(Action::from_setting(1), Action::Overview);
    assert_eq!(Action::from_setting(4), Action::Lock);
    assert_eq!(Action::from_setting(99), Action::Nothing);
    assert_eq!(Action::from_setting(-1), Action::Nothing);
    let names: Vec<&str> = ACTIONS.iter().map(|a| a.name()).collect();
    assert_eq!(names, ["none", "overview", "launcher", "notifications", "lock"], "sex_config::CORNER_ACTIONS order");
}

#[test]
fn resting_in_a_corner_asks_for_a_wake() {
    let mut t = Tracker::new();
    assert_eq!(t.update(400, 300, W, H, false, 0), None);
    assert_eq!(t.pending_ms(0), None);
    assert_eq!(t.update(0, 0, W, H, false, 100), None);
    assert_eq!(t.pending_ms(100), Some(DWELL_MS));
    assert_eq!(t.pending_ms(100 + DWELL_MS - 50), Some(50));
    assert_eq!(t.update(0, 0, W, H, false, 100 + DWELL_MS), Some(Corner::TopLeft));
    assert_eq!(t.pending_ms(100 + DWELL_MS), None);
}

#[test]
fn a_paused_tracker_asks_for_no_wake() {
    let mut t = Tracker::new();
    let _ = t.update(W / 2, H / 2, W, H, false, 900);
    let _ = t.update(0, 0, W, H, false, 1_000);
    assert!(t.pending_ms(1_100).is_some());
    t.pause();
    assert_eq!(t.pending_ms(1_100), None);
}
