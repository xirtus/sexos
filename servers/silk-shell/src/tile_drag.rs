// SPDX-License-Identifier: GPL-3.0-only
//! Automatic arranging (`desktop.arrange`, Tatami › Desktop › Windows), in the
//! style of Hyprland on Omarchy: windows stay in the tiling when the mouse
//! touches them.
//!
//! - Dragging a tiled window by its title bar moves it within the tiling: the
//!   tile under the pointer is outlined, and letting go there trades places
//!   with it. Let go anywhere else and the window glides back to its tile.
//! - Dragging the edge of a tiled window moves the border it shares with its
//!   neighbours (the dwindle split, or the master column's width).
//! - Only "Don't Tile" (title-bar menu, Super+Shift+V) makes a window float.
//!
//! With "Arrange windows: Freely" the old behaviour stays: the first drag or
//! resize turns a window floating. The arithmetic lives in `wm.rs` and
//! `layouts.rs` (host-tested); this file is the glue to frames and pointer.

use crate::wm::{self, Dir};
use crate::{ResizeEdge, FRAME_FLAG_FLOATING, FRAME_FLAG_ZOOMED, MAX_FRAMES};
use sex_config::id;

/// The frame of a tiled window being dragged by its title bar, else 0.
static mut DRAGGED: u32 = 0;
/// The tiled frame the pointer is over during that drag, else 0.
static mut TARGET: u32 = 0;
static mut RECORD_BUDGET: u32 = 256;

/// True when windows are arranged automatically (the default).
pub fn automatic() -> bool { crate::config_watch::value(id::ARRANGE) == 0 }

unsafe fn record(args: core::fmt::Arguments) {
    let b = &mut *core::ptr::addr_of_mut!(RECORD_BUDGET);
    if *b > 0 { *b -= 1; sex_pdx::serial_record!("[shell.tile.drag] {}", args); }
}

/// Frame `fid` is in the tiling: neither floating nor maximised.
unsafe fn tiled(fid: u32) -> bool {
    crate::wm_frame_flags(fid).is_some_and(|f| f & (FRAME_FLAG_FLOATING | FRAME_FLAG_ZOOMED) == 0)
}

/// A title-bar drag of frame `fid` starts. True when the window stays tiled;
/// false tells the caller to float it, as before.
pub unsafe fn drag_begin(fid: u32) -> bool {
    *core::ptr::addr_of_mut!(TARGET) = 0;
    let keep = automatic() && tiled(fid);
    *core::ptr::addr_of_mut!(DRAGGED) = if keep { fid } else { 0 };
    if keep { record(format_args!("begin frame={}", fid)); }
    keep
}

/// True while a tiled window is being dragged.
pub unsafe fn dragging() -> bool { *core::ptr::addr_of!(DRAGGED) != 0 }

/// The pointer moved during the drag: the tile a drop at (`px`, `py`) would
/// land in, to outline, if any.
pub unsafe fn drag_move(px: i32, py: i32) -> Option<wm::Rect> {
    let dragged = *core::ptr::addr_of!(DRAGGED);
    if dragged == 0 { return None; }
    let mut frames = [(0u32, 0u64, wm::Rect::default()); MAX_FRAMES];
    let n = crate::wm_visible_frames(&mut frames, true);
    let mut rects = [wm::Rect::default(); MAX_FRAMES];
    for i in 0..n { rects[i] = frames[i].2; }
    let skip = frames[..n].iter().position(|f| f.0 == dragged).unwrap_or(usize::MAX);
    let hit = wm::drop_target(&rects[..n], skip, px, py);
    *core::ptr::addr_of_mut!(TARGET) = hit.map_or(0, |i| frames[i].0);
    hit.map(|i| rects[i])
}

/// The drag of `sid` ended at (`px`, `py`). True when this handled it: the
/// window traded places with the tile under the pointer, or went back to
/// its own; either way the workspace is tiled again.
pub unsafe fn drag_end(sid: u64, px: i32, py: i32) -> bool {
    let fid = core::mem::replace(&mut *core::ptr::addr_of_mut!(DRAGGED), 0);
    if fid == 0 { return false; }
    // The window may have been carried to another workspace in the strip;
    // it stays tiled there and only needs the tiling to take it back.
    let target = if crate::frame_for_surface(sid) == Some(fid) {
        *core::ptr::addr_of_mut!(DRAGGED) = fid;
        let _ = drag_move(px, py);
        *core::ptr::addr_of_mut!(DRAGGED) = 0;
        core::mem::replace(&mut *core::ptr::addr_of_mut!(TARGET), 0)
    } else { 0 };
    *core::ptr::addr_of_mut!(TARGET) = 0;
    let mut swapped = false;
    if target != 0 && target != fid {
        // Both the tiling order (master, grid) and the dwindle tree trade places.
        let _ = (*core::ptr::addr_of_mut!(crate::WM_ORDER)).swap(fid, target);
        crate::layouts_glue::swapped(fid, target);
        swapped = true;
    }
    record(format_args!("end frame={} sid={} target={} swapped={} x={} y={}", fid, sid, target, swapped as u8, px, py));
    crate::tile_active_scene_frames();
    true
}

/// An edge drag of frame `fid` starts. True when the window stays tiled.
pub unsafe fn resize_begin(fid: u32) -> bool { automatic() && tiled(fid) }

fn sides(edge: ResizeEdge) -> [Option<Dir>; 2] {
    match edge {
        ResizeEdge::Left => [Some(Dir::Left), None],
        ResizeEdge::Right => [Some(Dir::Right), None],
        ResizeEdge::Top => [Some(Dir::Up), None],
        ResizeEdge::Bottom => [Some(Dir::Down), None],
        ResizeEdge::TopLeft => [Some(Dir::Up), Some(Dir::Left)],
        ResizeEdge::TopRight => [Some(Dir::Up), Some(Dir::Right)],
        ResizeEdge::BottomLeft => [Some(Dir::Down), Some(Dir::Left)],
        ResizeEdge::BottomRight => [Some(Dir::Down), Some(Dir::Right)],
    }
}

/// The edge drag of tiled window `sid` ended: the borders it moved become the
/// layout's, and the workspace is tiled again. True when this handled it.
pub unsafe fn resize_end(sid: u64, edge: ResizeEdge) -> bool {
    let Some(fid) = crate::frame_for_surface(sid) else { return false };
    if !automatic() || !tiled(fid) { return false; }
    let Some((x, y, w, h)) = crate::get_surface_bounds(sid) else { return false };
    let t = crate::wm_tiling();
    let area = crate::wm_work_area();
    let mut changed = false;
    for side in sides(edge).into_iter().flatten() {
        let at = match side {
            Dir::Left => x,
            Dir::Right => x + w as i32,
            Dir::Up => y,
            Dir::Down => y + h as i32,
        };
        changed |= match t.layout {
            wm::Layout::Dwindle => crate::layouts_glue::resize(fid, side, at),
            wm::Layout::MasterStack if matches!(side, Dir::Left | Dir::Right) => {
                // The master's right edge, or a stack window's left edge, is the column border.
                let master = master_frame() == Some(fid);
                if master == (side == Dir::Right) {
                    let pct = wm::master_pct_at(area, t.gap_outer, at);
                    let m = &mut crate::wm_tiling_mut().master_pct;
                    core::mem::replace(m, pct) != pct
                } else { false }
            }
            _ => false,
        };
    }
    record(format_args!("resize frame={} sid={} edge={:?} layout={} changed={}", fid, sid, edge, t.layout.name(), changed as u8));
    crate::tile_active_scene_frames();
    true
}

/// The first window in the tiling order: the master column's.
unsafe fn master_frame() -> Option<u32> {
    let mut frames = [(0u32, 0u64, wm::Rect::default()); MAX_FRAMES];
    let n = crate::wm_visible_frames(&mut frames, true);
    let mut ids = [0u32; MAX_FRAMES];
    for i in 0..n { ids[i] = frames[i].0; }
    (*core::ptr::addr_of_mut!(crate::WM_ORDER)).sort(&mut ids[..n]);
    (n > 0).then(|| ids[0])
}

/// `desktop.arrange` changed. Back to automatic: windows the mouse had set
/// floating stay where they are until "Tile Again"; the tiling is redone.
pub unsafe fn arrange_changed(automatic: bool) {
    record(format_args!("arrange automatic={}", automatic as u8));
    crate::tile_active_scene_frames();
}

/// The Control Hub's Windows row (or another switch here): saves `desktop.arrange`
/// and applies it at once.
pub unsafe fn set_automatic(on: bool) {
    if automatic() == on { return; }
    crate::config_watch::changed_here(id::ARRANGE, if on { 0 } else { 1 });
    arrange_changed(on);
}

/// `desktop.tile_layout` changed: every workspace takes the chosen layout.
pub unsafe fn layout_changed(index: i32) {
    let layout = wm::Tiling::chosen(index);
    for t in (*core::ptr::addr_of_mut!(crate::WM_TILING)).iter_mut() {
        t.layout = layout;
        t.before_monocle = layout;
    }
    record(format_args!("layout chosen={}", layout.name()));
    crate::tile_active_scene_frames();
}
