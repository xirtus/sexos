// SPDX-License-Identifier: GPL-3.0-only
//! Host tests for tabbed window groups, the dwindle split tree and
//! per-workspace layout memory (slice S3): the exact
//! `servers/silk-shell/src/layouts.rs` the Shell compiles, with the chords
//! `servers/silk-shell/src/wm.rs` binds for them.
#[path = "../servers/silk-shell/src/wm.rs"]
mod wm;
#[path = "../servers/silk-shell/src/layouts.rs"]
mod layouts;

use layouts::*;
use wm::{binding, code, Chord, Chords, Dir, Layout, Mods, Rect, WmAction};

const AREA: Rect = Rect::new(0, 48, 1280, 752);

fn right(r: &Rect) -> i32 { r.x + r.w as i32 }
fn bottom(r: &Rect) -> i32 { r.y + r.h as i32 }
fn apart(a: &Rect, b: &Rect) -> bool { right(a) <= b.x || right(b) <= a.x || bottom(a) <= b.y || bottom(b) <= a.y }
fn inside(r: &Rect) -> bool { r.x >= AREA.x && r.y >= AREA.y && right(r) <= right(&AREA) && bottom(r) <= bottom(&AREA) }

fn rects(t: &Dwindle, ids: &[u32], gi: u32, go: u32) -> Vec<Placed> {
    ids.iter().map(|&id| t.place(AREA, gi, go, id).expect("placed")).collect()
}

#[test]
fn chords_are_free_keys_and_do_not_move_existing_ones() {
    let m = Mods::default();
    let s = Mods { shift: true, ctrl: false };
    assert_eq!(binding(code::G, m), Some(WmAction::Group));
    assert_eq!(binding(code::G, s), Some(WmAction::Ungroup));
    assert_eq!(binding(code::PERIOD, m), Some(WmAction::NextTab));
    assert_eq!(binding(code::COMMA, m), Some(WmAction::PrevTab));
    assert_eq!(binding(code::T, m), Some(WmAction::ToggleDwindle));
    // What was there before stays.
    assert_eq!(binding(code::TAB, m), Some(WmAction::NextWorkspace));
    assert_eq!(binding(code::BRACKET_RIGHT, m), Some(WmAction::GrowMaster));
    assert_eq!(binding(code::BRACKET_LEFT, m), Some(WmAction::ShrinkMaster));
    assert_eq!(binding(code::SPACE, m), Some(WmAction::CycleLayout));
    assert_eq!(binding(code::V, s), Some(WmAction::ToggleFloating));
    assert_eq!(binding(code::DIGIT_1, m), Some(WmAction::Workspace(0)));
    // Group chords do not repeat while held.
    for a in [WmAction::Group, WmAction::Ungroup, WmAction::NextTab, WmAction::PrevTab, WmAction::ToggleDwindle] { assert!(!wm::repeats(a)); }
    let mut c = Chords::new();
    assert_eq!(c.event(code::SUPER_LEFT, 1), Chord::Consume);
    assert_eq!(c.event(code::G, 1), Chord::Act(WmAction::Group));
    assert_eq!(c.event(code::G, 1), Chord::Consume);
    assert_eq!(c.event(code::G, 0), Chord::Consume);
    assert_eq!(c.event(code::SHIFT_LEFT, 1), Chord::Pass);
    assert_eq!(c.event(code::G, 1), Chord::Act(WmAction::Ungroup));
    assert_eq!(c.event(code::G, 0), Chord::Consume);
    assert_eq!(c.event(code::SHIFT_LEFT, 0), Chord::Pass);
    assert_eq!(c.event(code::SUPER_LEFT, 0), Chord::Consume);
}

#[test]
fn a_fresh_tree_is_the_dwindle_spiral_and_splits_alternate() {
    for n in 1..=MAX_LEAVES as u32 {
        let ids: Vec<u32> = (10..10 + n).collect();
        let mut t = Dwindle::new();
        assert!(t.sync(&ids, Some(10)));
        assert_eq!(t.len(), n as usize);
        let p = rects(&t, &ids, 6, 8);
        // Halving 24 times leaves no room; up to 8 windows every tile is real.
        let roomy = n <= 8;
        for (i, a) in p.iter().enumerate() {
            assert!(inside(&a.rect), "{a:?}");
            if roomy { for b in &p[i + 1..] { assert!(apart(&a.rect, &b.rect), "{a:?} {b:?}"); } }
            // Window i sits i splits deep (the last two share a depth), and
            // the split that made it alternates with depth.
            let want = if n == 1 { 0 } else { (i + 1).min(n as usize - 1) };
            assert_eq!(a.depth as usize, want);
            if a.depth > 0 { assert_eq!(a.split, Some(Split::at_depth(a.depth - 1))); }
        }
        // Each next window lies right of (even step) or below (odd step) the one before.
        for i in 0..if roomy { p.len().saturating_sub(1) } else { 0 } {
            let (a, b) = (&p[i].rect, &p[i + 1].rect);
            if i % 2 == 0 { assert!(b.x >= right(a), "step {i}: {a:?} {b:?}"); } else { assert!(b.y >= bottom(a), "step {i}: {a:?} {b:?}"); }
        }
    }
}

#[test]
fn one_window_fills_the_area_inside_the_outer_gap() {
    let mut t = Dwindle::new();
    t.sync(&[7], None);
    let p = t.place(AREA, 6, 8, 7).unwrap();
    assert_eq!(p.rect, AREA.inset(8));
    assert_eq!((p.depth, p.split), (0, None));
}

#[test]
fn a_new_window_splits_the_focused_tile_and_neighbours_keep_the_gap() {
    let mut t = Dwindle::new();
    t.sync(&[1, 2, 3], None); // 1 | (2 / 3)
    // A fourth window opened with 1 focused splits 1's tile, stacked.
    t.sync(&[1, 2, 3, 4], Some(1));
    let p = rects(&t, &[1, 2, 3, 4], 6, 0);
    assert_eq!(p[0].depth, 2);
    assert_eq!(p[3].depth, 2);
    assert_eq!(p[3].split, Some(Split::Stack));
    assert_eq!(p[0].rect.x, p[3].rect.x);
    assert_eq!(p[0].rect.w, p[3].rect.w);
    assert_eq!(p[3].rect.y - bottom(&p[0].rect), 6, "inner gap between stacked tiles");
    assert_eq!(p[1].rect.x - right(&p[0].rect), 6, "inner gap between side tiles");
    // 2 and 3 did not move.
    let mut before = Dwindle::new();
    before.sync(&[1, 2, 3], None);
    assert_eq!(before.place(AREA, 6, 0, 2), t.place(AREA, 6, 0, 2));
    assert_eq!(before.place(AREA, 6, 0, 3), t.place(AREA, 6, 0, 3));
}

#[test]
fn closing_a_window_gives_its_sibling_the_tile_and_keeps_alternation() {
    let mut t = Dwindle::new();
    t.sync(&[1, 2, 3, 4], None); // 1 | (2 / (3 | 4))
    assert!(t.remove(2));
    assert!(!t.remove(2));
    assert_eq!(t.len(), 3);
    // (3 | 4) moved up a level: now stacked, as its new depth says.
    let p = rects(&t, &[1, 3, 4], 0, 0);
    assert_eq!(p[1].depth, 2);
    assert_eq!(p[1].split, Some(Split::Stack));
    assert!(p[2].rect.y >= bottom(&p[1].rect));
    assert_eq!(p[1].rect.x, right(&p[0].rect));
    // Removing down to nothing and building again works.
    assert!(t.sync(&[], None));
    assert!(t.is_empty());
    assert!(t.sync(&[5, 6], None));
    assert_eq!(t.len(), 2);
}

#[test]
fn sync_drops_gone_windows_and_swaps_trade_tiles() {
    let mut t = Dwindle::new();
    t.sync(&[1, 2, 3], None);
    let p2 = t.place(AREA, 0, 0, 2).unwrap();
    let p3 = t.place(AREA, 0, 0, 3).unwrap();
    assert!(t.swap(2, 3));
    assert_eq!(t.place(AREA, 0, 0, 3).unwrap(), p2);
    assert_eq!(t.place(AREA, 0, 0, 2).unwrap(), p3);
    assert!(!t.swap(2, 2));
    assert!(!t.swap(2, 99));
    // Nothing changes when nothing changed.
    assert!(!t.sync(&[1, 2, 3], Some(1)));
    assert!(t.sync(&[1, 3], Some(1)));
    assert!(!t.contains(2));
    assert!(t.place(AREA, 0, 0, 2).is_none());
    // Zero and duplicates are never leaves; the tree holds at most MAX_LEAVES.
    assert!(!t.insert(0, None));
    assert!(!t.insert(1, None));
    let ids: Vec<u32> = (1..=MAX_LEAVES as u32 + 4).collect();
    t.sync(&ids, Some(1));
    assert_eq!(t.len(), MAX_LEAVES);
}

#[test]
fn group_tabs_join_cycle_and_leave() {
    let mut tabs: [Option<u64>; 8] = [Some(301), None, None, None, None, None, None, None];
    let mut count = 1u8;
    assert!(append(&mut tabs, &mut count, &[Some(302), None]));
    assert!(append(&mut tabs, &mut count, &[Some(303)]));
    assert_eq!(count, 3);
    assert_eq!(&tabs[..4], &[Some(301), Some(302), Some(303), None]);
    assert_eq!(Members::new(tabs.iter().flatten().copied()).to_string(), "301,302,303");
    // Cycling visits every tab in order and wraps, both ways.
    let mut active = 0u8;
    let mut seen = vec![];
    for _ in 0..3 { active = cycle(active, count, 1); seen.push(tabs[active as usize].unwrap()); }
    assert_eq!(seen, [302, 303, 301]);
    assert_eq!(cycle(0, 3, -1), 2);
    assert_eq!(cycle(2, 3, 1), 0);
    assert_eq!(cycle(0, 0, 1), 0);
    // A full group refuses a join whole, moving nothing.
    let mut full = [Some(1u64); 8];
    let mut n = 8u8;
    assert!(!append(&mut full, &mut n, &[Some(9)]));
    assert_eq!(n, 8);
    assert!(!append(&mut tabs, &mut count, &[]));
    // The active tab leaves: the next one slides into its place.
    let mut active = 1u8;
    assert_eq!(take(&mut tabs, &mut count, &mut active, 1), Some(302));
    assert_eq!((count, active), (2, 1));
    assert_eq!(&tabs[..3], &[Some(301), Some(303), None]);
    // The last tab leaves while active: the new last one is active.
    tabs[2] = Some(304); count = 3; active = 2;
    assert_eq!(take(&mut tabs, &mut count, &mut active, 2), Some(304));
    assert_eq!((count, active), (2, 1));
    // Another tab leaves: the active window stays active.
    tabs[2] = Some(305); count = 3; active = 2;
    assert_eq!(take(&mut tabs, &mut count, &mut active, 0), Some(301));
    assert_eq!((count, active, tabs[active as usize]), (2, 1, Some(305)));
    // A lone window is no group.
    let mut lone = [Some(1u64), None];
    let (mut c, mut a) = (1u8, 0u8);
    assert_eq!(take(&mut lone, &mut c, &mut a, 0), None);
    assert_eq!(c, 1);
}

#[test]
fn super_g_pulls_the_window_before_or_for_the_first_the_one_after() {
    assert_eq!(join_target(&[4, 5, 6], 6), Some(5));
    assert_eq!(join_target(&[4, 6], 6), Some(4));
    assert_eq!(join_target(&[4, 5, 6], 4), Some(5));
    assert_eq!(join_target(&[4], 4), None);
    assert_eq!(join_target(&[4, 5], 9), None);
}

#[test]
fn each_workspace_remembers_its_layout_and_tree() {
    let mut d: Desk<4> = Desk::new();
    // Workspace 0 goes dwindle: its tree starts afresh once.
    assert_eq!(d.toggle(0, Layout::Grid), Layout::Dwindle);
    assert!(d.entered(0, true));
    d.tree(0).sync(&[1, 2, 3], None);
    assert!(!d.entered(0, true));
    // Workspace 1 tiles with its own layout and tree; workspace 0's is kept.
    assert!(!d.entered(1, false));
    assert!(d.tree(1).is_empty());
    assert!(!d.entered(0, true));
    assert_eq!(d.tree_ref(0).len(), 3);
    // Super+T again: back to the layout before; a later return to dwindle rebuilds.
    assert_eq!(d.toggle(0, Layout::Dwindle), Layout::Grid);
    assert!(!d.entered(0, false));
    assert!(d.entered(0, true));
    assert!(d.tree(0).is_empty());
    // A workspace that was always dwindle toggles to master stack.
    assert_eq!(d.toggle(2, Layout::Dwindle), Layout::MasterStack);
    // Out of range workspaces use the last one rather than panic.
    assert!(d.entered(99, true));
}

#[test]
fn background_tabs_are_only_a_groups_unshown_tabs() {
    assert!(!hidden(1, 0, 0));
    assert!(!hidden(3, 1, 1));
    assert!(hidden(3, 1, 0) && hidden(3, 1, 2));
    let ids = [Some(7u64), Some(8), Some(9), None];
    assert_eq!(behind(ids, 3, 1, 7), Some(0));
    assert_eq!(behind(ids, 3, 1, 9), Some(2));
    assert_eq!(behind(ids, 3, 1, 8), None);
    assert_eq!(behind(ids, 3, 1, 42), None);
    assert_eq!(behind([Some(7u64), None], 1, 0, 7), None);
    // After a tab switch the old active tab is the one behind.
    let mut active = cycle(1, 3, 1);
    assert_eq!(behind(ids, 3, active, 8), Some(1));
    active = cycle(active, 3, 1);
    assert_eq!(behind(ids, 3, active, 7), None);
}

// ── Automatic arranging: dragging a tiled window's edge moves its split ──

#[test]
fn dragging_a_dwindle_edge_moves_the_split_both_neighbours_share() {
    let mut t = Dwindle::new();
    assert!(t.sync(&[1, 2, 3], None));
    // 1 | (2 over 3): the root splits side by side at 50%.
    let before = rects(&t, &[1, 2, 3], 6, 8);
    let work = AREA.inset(8);
    let border = work.x + (work.w as i32) * 70 / 100;
    assert!(t.resize(AREA, 8, 1, Dir::Right, border));
    let after = rects(&t, &[1, 2, 3], 6, 8);
    assert!(after[0].rect.w > before[0].rect.w, "window 1 grew: {:?} -> {:?}", before[0], after[0]);
    assert!(after[1].rect.w < before[1].rect.w && after[2].rect.w == after[1].rect.w);
    for i in 0..3 { assert!(inside(&after[i].rect)); for j in 0..i { assert!(apart(&after[i].rect, &after[j].rect)); } }
    // Window 2's left edge is the same border, seen from the other side.
    assert!(t.resize(AREA, 8, 2, Dir::Left, work.x + (work.w as i32) * 40 / 100));
    let back = rects(&t, &[1, 2, 3], 6, 8);
    assert!(back[0].rect.w < before[0].rect.w);
    // 2 over 3: moving 2's bottom edge moves the stack split only.
    let w0 = back[0].rect;
    assert!(t.resize(AREA, 8, 2, Dir::Down, back[1].rect.y + 100));
    let stacked = rects(&t, &[1, 2, 3], 6, 8);
    assert_eq!(stacked[0].rect, w0);
    assert!(stacked[1].rect.h < back[1].rect.h && stacked[2].rect.h > back[2].rect.h);
}

#[test]
fn a_screen_edge_does_not_resize_and_splits_stay_usable() {
    let mut t = Dwindle::new();
    assert!(t.sync(&[1, 2], None));
    // Window 1's left side is the screen edge: nothing to move.
    assert!(!t.resize(AREA, 8, 1, Dir::Left, 400));
    assert!(!t.resize(AREA, 8, 1, Dir::Up, 400));
    // Far past the screen: clamped, both windows keep real room.
    assert!(t.resize(AREA, 8, 1, Dir::Right, 100_000));
    let p = rects(&t, &[1, 2], 6, 8);
    assert!(p[1].rect.w >= AREA.w * SPLIT_MIN as u32 / 100 - 16, "{:?}", p);
    // Swapping keeps the split where it was.
    let w = p[0].rect.w;
    assert!(t.swap(1, 2));
    assert_eq!(t.place(AREA, 6, 8, 2).unwrap().rect.w, w);
}

#[test]
fn a_dropped_window_trades_places_with_the_tile_under_the_pointer() {
    let tiles = [Rect::new(0, 48, 640, 752), Rect::new(640, 48, 640, 376), Rect::new(640, 424, 640, 376)];
    // Dragged window 0 hovers over itself: no target; over tile 2: tile 2.
    assert_eq!(wm::drop_target(&tiles, 0, 100, 100), None);
    assert_eq!(wm::drop_target(&tiles, 0, 900, 600), Some(2));
    assert_eq!(wm::drop_target(&tiles, 0, 900, 100), Some(1));
    assert_eq!(wm::drop_target(&tiles, 0, 900, 10), None);
    // The master border follows the pointer, inside its limits.
    let work = AREA.inset(8);
    assert!((69..=70).contains(&wm::master_pct_at(AREA, 8, work.x + work.w as i32 * 70 / 100)));
    assert_eq!(wm::master_pct_at(AREA, 8, 0), wm::MASTER_MIN);
    assert_eq!(wm::master_pct_at(AREA, 8, 99_999), wm::MASTER_MAX);
    assert_eq!(wm::Tiling::STARTING.layout, Layout::Dwindle);
    assert_eq!(wm::Tiling::chosen(1), Layout::MasterStack);
}
