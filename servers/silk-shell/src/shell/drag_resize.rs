// SPDX-License-Identifier: GPL-3.0-only
//! Window drag, snap and resize.
use crate::*;

/// Window-move proof state: set on first drag move, cleared at drag end.
/// [silk.window.move.proof.done] fires once, at the end of the first drag
/// that actually moved a surface.
static mut DRAG_MOVED_THIS_DRAG: bool = false;
static mut WINDOW_MOVE_PROOF_DONE_EMITTED: bool = false;

/// Move a shell-managed surface by (dx, dy), clamped to the visible content
/// area via clamp_position. Covers legacy windows 100-103 and frame app
/// surfaces 200-204 whose positions emit_snapshot() already pushes to
/// sexdisplay via OP_SURFACE_UPDATE (0xEB).
/// Returns Some((new_x, new_y, clamped)) when the surface moved.
pub(crate) unsafe fn move_surface_by(sid: u64, dx: i32, dy: i32) -> Option<(i32, i32, u8)> {
    if sid == SURFACE_ID_APP && SURFACE_100_ALIVE {
        let w = WINDOWS.get_mut(1)?;
        let rx = w.desc.x.wrapping_add(dx);
        let ry = w.desc.y.wrapping_add(dy);
        let (cx, cy) = clamp_position(rx, ry, w.desc.width, w.desc.height);
        w.desc.x = cx; w.desc.y = cy;
        return Some((cx, cy, ((cx != rx) || (cy != ry)) as u8));
    }
    if sid == SURFACE_ID_STATIC && SURFACE_101_ALIVE {
        let rx = SURFACE_101_X.wrapping_add(dx);
        let ry = SURFACE_101_Y.wrapping_add(dy);
        let (cx, cy) = clamp_position(rx, ry, SURFACE_101_W, SURFACE_101_H);
        SURFACE_101_X = cx; SURFACE_101_Y = cy;
        return Some((cx, cy, ((cx != rx) || (cy != ry)) as u8));
    }
    if sid == SURFACE_ID_TEST3 && SURFACE_102_ALIVE {
        let rx = SURFACE_102_X.wrapping_add(dx);
        let ry = SURFACE_102_Y.wrapping_add(dy);
        let (cx, cy) = clamp_position(rx, ry, SURFACE_102_W, SURFACE_102_H);
        SURFACE_102_X = cx; SURFACE_102_Y = cy;
        return Some((cx, cy, ((cx != rx) || (cy != ry)) as u8));
    }
    if sid == SURFACE_ID_TEST4 && SURFACE_103_ALIVE {
        let rx = SURFACE_103_X.wrapping_add(dx);
        let ry = SURFACE_103_Y.wrapping_add(dy);
        let (cx, cy) = clamp_position(rx, ry, SURFACE_103_W, SURFACE_103_H);
        SURFACE_103_X = cx; SURFACE_103_Y = cy;
        return Some((cx, cy, ((cx != rx) || (cy != ry)) as u8));
    }
    // Any other window: where Shell has it now, moved, kept on screen.
    let (x, y, w, h) = get_surface_bounds(sid)?;
    let (rx, ry) = (x.wrapping_add(dx), y.wrapping_add(dy));
    let (cx, cy) = clamp_position(rx, ry, w, h);
    apply_window_geometry(sid, cx, cy, w, h);
    Some((cx, cy, ((cx != rx) || (cy != ry)) as u8))
}

/// Mission drag markers, shared by all drag-begin/end sites.
pub(crate) unsafe fn silk_drag_begin_mark(surface_id: u64, px: i32, py: i32) {
    DRAG_MOVED_THIS_DRAG = false;
    static mut SILK_DRAG_BEGIN_BUDGET: u32 = 16;
    if SILK_DRAG_BEGIN_BUDGET > 0 {
        SILK_DRAG_BEGIN_BUDGET -= 1;
        serial_println!("[silk.drag.begin] surface={} x={} y={}", surface_id, px, py);
    }
}

pub(crate) unsafe fn silk_drag_end_mark(surface_id: u64) {
    static mut SILK_DRAG_END_BUDGET: u32 = 16;
    if SILK_DRAG_END_BUDGET > 0 {
        SILK_DRAG_END_BUDGET -= 1;
        serial_println!("[silk.drag.end] surface={} x={} y={}", surface_id, POINTER_X, POINTER_Y);
    }
    if DRAG_MOVED_THIS_DRAG && !WINDOW_MOVE_PROOF_DONE_EMITTED {
        WINDOW_MOVE_PROOF_DONE_EMITTED = true;
        serial_println!("[silk.window.move.proof.done] ok=1");
    }
    DRAG_MOVED_THIS_DRAG = false;
}

/// Move the surface tracked by the current Drag state by (dx, dy).
/// Returns true if the surface was actually moved.
/// Uses the Drag state's recorded surface_id, not FOCUSED_SURFACE_ID,
/// so keyboard focus changes during drag do not corrupt the target.
pub(crate) unsafe fn drag_move_focused(dx: i32, dy: i32) -> bool {
    if let InteractionState::Dragging { surface_id, .. } = INTERACTION {
        if dx != 0 || dy != 0 {
            let _ = space_slide_glue::maybe_unsnap_on_drag_move(surface_id, POINTER_X, POINTER_Y);
        }
        let move_result = move_surface_by(surface_id, dx, dy);
        let moved = move_result.is_some();
        if let Some((nx, ny, clamped)) = move_result {
            DRAG_MOVED_THIS_DRAG = true;
            static mut SILK_DRAG_MOVE_BUDGET: u32 = 24;
            if SILK_DRAG_MOVE_BUDGET > 0 {
                SILK_DRAG_MOVE_BUDGET -= 1;
                serial_println!("[silk.drag.move] surface={} x={} y={} clamped={}", surface_id, nx, ny, clamped);
            }
        }
        if moved {
            unsafe { INPUT_TRACE_DRAG_MOVES = INPUT_TRACE_DRAG_MOVES.wrapping_add(1); }
            unsafe {
                static mut INTERACT_DRAG_MOVE_BUDGET: u32 = 24;
                let b = &mut INTERACT_DRAG_MOVE_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[shell.interact.drag.move] sid={} dx={} dy={}", surface_id, dx, dy);
                    serial_println!(
                        "[shell.drag.update] sid={} frame=0 x={} y={} dx={} dy={}",
                        surface_id, POINTER_X, POINTER_Y, dx, dy
                    );
                }
                static mut DRAG_MOVE_OK_BUDGET: u32 = 8;
                if DRAG_MOVE_OK_BUDGET > 0 {
                    DRAG_MOVE_OK_BUDGET -= 1;
                    serial_println!("[silk.drag.move.ok] sid={} dx={} dy={}", surface_id, dx, dy);
                }
            }
            // Integrated contract diagnostic: logs drag target surface_id and
            // current FOCUSED_SURFACE_ID. When id == focus, drag target matches
            // the focused surface (normal case). If a FocusToggle occurs during
            // drag, they would differ, proving drag_move_focused reads from
            // InteractionState::Dragging, not FOCUSED_SURFACE_ID.
            unsafe {
                static mut INTEGRATED_DRAG_TARGET_BUDGET: u32 = 4;
                let b = &mut INTEGRATED_DRAG_TARGET_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[shell.integrated.drag_target] id={} focus={}", surface_id, FOCUSED_SURFACE_ID);
                }
            }
            if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
                let live = surface_is_alive(surface_id) as u8;
                serial_println!(
                    "[shell.interact.stage.drag_capture] phase=move target={} live={} capture=1 release=0 ok=1",
                    surface_id, live
                );
                shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_DRAG);
                shell_interaction_contract_try_done();
            }
            if CLICK_DRAG_PROOF_ENABLED {
                let live = surface_is_alive(surface_id) as u8;
                DRAG_CAPTURE_MOVE_SEEN = true;
                serial_println!(
                    "[drag.capture.move] target={} live={} dx={} dy={} ok=1",
                    surface_id, live, dx, dy
                );
            }
            // AP9: drag target liveness guard on move
            {
                let live = surface_is_alive(surface_id) as u8;
                surface_input_lifetime_mark_drag_target(surface_id, live, "move", live);
                surface_input_lifetime_try_done();
            }
        }
        moved
    } else {
        false
    }
}

/// Compute the resize edge/corner from pointer position relative to surface bounds.
pub(crate) fn compute_resize_edge(px: i32, py: i32, sx: i32, sy: i32, sw: u32, sh: u32) -> ResizeEdge {
    let right = sx + sw as i32 - 1;
    let bottom = sy + sh as i32 - 1;
    let rz = FRAME_RESIZE_ZONE_PX;
    let on_left   = px < sx + rz;
    let on_right  = px > right - rz;
    let on_top    = py < sy + rz;
    let on_bottom = py > bottom - rz;
    match (on_left, on_right, on_top, on_bottom) {
        (true,  _,    true,  _    ) => ResizeEdge::TopLeft,
        (_,     true, true,  _    ) => ResizeEdge::TopRight,
        (true,  _,    _,     true ) => ResizeEdge::BottomLeft,
        (_,     true, _,     true ) => ResizeEdge::BottomRight,
        (true,  _,    _,     _    ) => ResizeEdge::Left,
        (_,     true, _,     _    ) => ResizeEdge::Right,
        (_,     _,    true,  _    ) => ResizeEdge::Top,
        _                           => ResizeEdge::Bottom,
    }
}

/// Accumulate pointer delta into the current Resizing state.
/// Returns true if state was updated (caller should set mutated).
pub(crate) unsafe fn resize_accumulate_delta(dx: i32, dy: i32) -> bool {
    if let InteractionState::Resizing { surface_id, edge, start_x, start_y, start_w, start_h, pending_dx, pending_dy } = INTERACTION {
        let new_dx = pending_dx + dx;
        let new_dy = pending_dy + dy;
        INTERACTION = InteractionState::Resizing {
            surface_id, edge, start_x, start_y, start_w, start_h,
            pending_dx: new_dx, pending_dy: new_dy,
        };
        unsafe {
            static mut RESIZE_DELTA_BUDGET: u32 = 16;
            let b = &mut RESIZE_DELTA_BUDGET;
            if *b > 0 {
                *b -= 1;
                serial_println!("[silk.resize.delta] sid={} edge={:?} dx={} dy={} total_dx={} total_dy={}", surface_id, edge, dx, dy, new_dx, new_dy);
            }
        }
        true
    } else {
        false
    }
}

/// If currently resizing a surface that is dead, cancel the resize.
pub(crate) unsafe fn clear_resize_if_dead() {
    if let InteractionState::Resizing { surface_id, .. } = INTERACTION {
        if !surface_is_alive(surface_id) {
            serial_println!("[shell.resize.clear_dead] sid={} reason=dead", surface_id);
            try_transition(InteractionState::Idle);
        }
    }
}

/// Evaluate drag-to-snap at pointer release. Applies SnapLeft, SnapRight, corners, or zoom
/// based on final pointer position. Uses existing 0xEC display path. Frame-only.
/// Returns true if snap was applied (caller should set mutated).
pub(crate) unsafe fn try_snap_on_drag_release(surface_id: u64, px: i32, py: i32) -> bool {
    space_slide_glue::on_drag_release(surface_id, px, py)
}

/// Compute new surface geometry from current bounds, edge, and pointer delta.
/// Clamps to screen bounds and minimums. Adjusts leading-edge position when
/// size clamping prevents further shrinking (right/bottom stays fixed).
fn compute_resize_rect(
    cur_x: i32, cur_y: i32, cur_w: u32, cur_h: u32,
    edge: ResizeEdge, dx: i32, dy: i32,
) -> (i32, i32, u32, u32) {
    let (raw_x, raw_w_i) = match edge {
        ResizeEdge::Left | ResizeEdge::BottomLeft | ResizeEdge::TopLeft =>
            (cur_x + dx, cur_w as i32 - dx),
        ResizeEdge::Right | ResizeEdge::BottomRight | ResizeEdge::TopRight =>
            (cur_x, cur_w as i32 + dx),
        _ => (cur_x, cur_w as i32),
    };
    let (raw_y, raw_h_i) = match edge {
        ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight =>
            (cur_y + dy, cur_h as i32 - dy),
        ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight =>
            (cur_y, cur_h as i32 + dy),
        _ => (cur_y, cur_h as i32),
    };
    let raw_w = raw_w_i.max(0) as u32;
    let raw_h = raw_h_i.max(0) as u32;
    let (clamped_w, clamped_h) = clamp_surface_size(raw_x, raw_y, raw_w, raw_h);
    // If left/top edge moved and size was clamped, keep opposite edge fixed.
    let adj_x = match edge {
        ResizeEdge::Left | ResizeEdge::BottomLeft | ResizeEdge::TopLeft => {
            (cur_x + cur_w as i32) - clamped_w as i32
        }
        _ => raw_x,
    };
    let adj_y = match edge {
        ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight => {
            (cur_y + cur_h as i32) - clamped_h as i32
        }
        _ => raw_y,
    };
    let (fx, fy) = clamp_position(adj_x, adj_y, clamped_w, clamped_h);
    (fx, fy, clamped_w, clamped_h)
}

/// Apply pointer resize geometry delta to the surface in Resizing state.
/// Uses existing 0xEC display path. Skips zoomed frames.
/// Returns true if geometry was sent to display.
pub(crate) unsafe fn apply_resize_geometry(dx: i32, dy: i32) -> bool {
    let (surface_id, edge) = match INTERACTION {
        InteractionState::Resizing { surface_id, edge, .. } => (surface_id, edge),
        _ => return false,
    };
    if !surface_is_alive(surface_id) {
        serial_println!("[silk.resize.reject.dead] sid={} reason=dead", surface_id);
        try_transition(InteractionState::Idle);
        return false;
    }
    // Skip resize for zoomed frames (geometry is maximized).
    if let Some(fid) = frame_for_surface(surface_id) {
        if frame_is_zoomed(fid) {
            return false;
        }
    }
    let (cur_x, cur_y, cur_w, cur_h) = match get_surface_bounds(surface_id) {
        Some(b) => b,
        None => {
            serial_println!("[silk.resize.reject.dead] sid={} reason=no_bounds", surface_id);
            return false;
        }
    };
    let (nx, ny, nw, nh) = compute_resize_rect(cur_x, cur_y, cur_w, cur_h, edge, dx, dy);
    if nx == cur_x && ny == cur_y && nw == cur_w && nh == cur_h {
        return false;
    }
    // Detect if size was clamped (minimum or screen boundary hit).
    let expected_w = match edge {
        ResizeEdge::Right | ResizeEdge::BottomRight | ResizeEdge::TopRight =>
            (cur_w as i32 + dx).max(0) as u32,
        ResizeEdge::Left | ResizeEdge::BottomLeft | ResizeEdge::TopLeft =>
            (cur_w as i32 - dx).max(0) as u32,
        _ => cur_w,
    };
    let expected_h = match edge {
        ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight =>
            (cur_h as i32 + dy).max(0) as u32,
        ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight =>
            (cur_h as i32 - dy).max(0) as u32,
        _ => cur_h,
    };
    if nw != expected_w || nh != expected_h {
        unsafe {
            static mut RESIZE_CLAMP_BUDGET: u32 = 16;
            let b = &mut RESIZE_CLAMP_BUDGET;
            if *b > 0 {
                *b -= 1;
                serial_println!("[silk.resize.clamp] sid={} edge={:?} want_w={} got_w={} want_h={} got_h={}", surface_id, edge, expected_w, nw, expected_h, nh);
            }
        }
    }
    serial_println!("[silk.resize.apply] sid={} edge={:?} x={} y={} w={} h={}", surface_id, edge, nx, ny, nw, nh);
    // The same geometry step as tiling and moves, so every record of the window agrees.
    apply_window_geometry(surface_id, nx, ny, nw, nh);
    unsafe {
        static mut RESIZE_FLUSH_BUDGET: u32 = 16;
        let b = &mut RESIZE_FLUSH_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[silk.resize.flush] sid={} x={} y={} w={} h={}", surface_id, nx, ny, nw, nh);
        }
    }
    true
}
