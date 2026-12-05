// SPDX-License-Identifier: GPL-3.0-only
//! Frames: minimise, zoom, park, close and frame lights.
use crate::*;

/// Width and height of each frame light square in pixels (fits within 4px rim).
const FRAME_LIGHT_SIZE_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.light_size_px;
/// Gap between adjacent frame lights in pixels.
const FRAME_LIGHT_GAP_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.light_gap_px;

/// Width and height of each frame light in default mode (larger than minimal mode).
const FRAME_TOP_BAR_LIGHT_SIZE_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.top_bar_light_size_px;
/// Gap between adjacent frame lights in default mode.
const FRAME_TOP_BAR_LIGHT_GAP_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.top_bar_light_gap_px;

/// Find the first non-minimized frame in the active scene, optionally starting
/// from `start_frame_id` (exclusive, wrapping). Used by next/prev frame helpers.
/// Returns None if no valid frame exists in the active scene.
unsafe fn next_frame_in_scene(start_frame_id: u32, forward: bool) -> Option<u32> {
    let mut best: Option<u32> = None;
    if forward {
        // Find the next frame after start_frame_id (wrapping to 0).
        for f in FRAMES.iter() {
            if let Some(frame) = f {
                if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
                if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 { continue; }
                if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                    if !surface_is_alive(tab.surface_id) { continue; }
                    if is_tombstoned(tab.surface_id) { continue; }
                } else { continue; }
                if frame.frame_id <= start_frame_id { continue; }
                if best.map_or(true, |b| frame.frame_id < b) {
                    best = Some(frame.frame_id);
                }
            }
        }
        // Wrap: if no frame after start, try from the beginning.
        if best.is_none() {
            for f in FRAMES.iter() {
                if let Some(frame) = f {
                    if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
                    if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 { continue; }
                    if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                        if !surface_is_alive(tab.surface_id) { continue; }
                        if is_tombstoned(tab.surface_id) { continue; }
                    } else { continue; }
                    if frame.frame_id >= start_frame_id { continue; }
                    if best.map_or(true, |b| frame.frame_id < b) {
                        best = Some(frame.frame_id);
                    }
                }
            }
        }
    } else {
        // Find the previous frame before start_frame_id (wrapping to end).
        for f in FRAMES.iter() {
            if let Some(frame) = f {
                if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
                if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 { continue; }
                if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                    if !surface_is_alive(tab.surface_id) { continue; }
                    if is_tombstoned(tab.surface_id) { continue; }
                } else { continue; }
                if frame.frame_id >= start_frame_id { continue; }
                if best.map_or(true, |b| frame.frame_id > b) {
                    best = Some(frame.frame_id);
                }
            }
        }
        // Wrap: if no frame before start, try from the end.
        if best.is_none() {
            for f in FRAMES.iter() {
                if let Some(frame) = f {
                    if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
                    if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 { continue; }
                    if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                        if !surface_is_alive(tab.surface_id) { continue; }
                        if is_tombstoned(tab.surface_id) { continue; }
                    } else { continue; }
                    if frame.frame_id <= start_frame_id { continue; }
                    if best.map_or(true, |b| frame.frame_id > b) {
                        best = Some(frame.frame_id);
                    }
                }
            }
        }
    }
    best
}

/// Move focus to the next non-minimized frame in the active scene (wrapping).
pub(crate) unsafe fn focus_next_frame() {
    let current_fid = selected_frame_id().unwrap_or(0);
    if let Some(next_fid) = next_frame_in_scene(current_fid, true) {
        if let Some(sid) = active_surface_for_frame(next_fid) {
            if try_set_focus(sid) {
                static mut FOCUS_NEXT_FRAME_BUDGET: u32 = 4;
                let b = &mut FOCUS_NEXT_FRAME_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[shell.shortcut.focus_next_frame] frame={}", next_fid); }
            }
        }
    }
}

/// Move focus to the previous non-minimized frame in the active scene (wrapping).
pub(crate) unsafe fn focus_prev_frame() {
    let current_fid = selected_frame_id().unwrap_or(MAX_FRAMES as u32);
    if let Some(prev_fid) = next_frame_in_scene(current_fid, false) {
        if let Some(sid) = active_surface_for_frame(prev_fid) {
            if try_set_focus(sid) {
                static mut FOCUS_PREV_FRAME_BUDGET: u32 = 4;
                let b = &mut FOCUS_PREV_FRAME_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[shell.shortcut.focus_prev_frame] frame={}", prev_fid); }
            }
        }
    }
}

/// Switch to the next tab in the focused frame (wraps around).
/// Does nothing if only one tab is present.
unsafe fn focus_next_tab() {
    let fid = match selected_frame_id() {
        Some(f) => f,
        None => return,
    };
    let frame = match FRAMES.iter().find_map(|f| {
        if let Some(fr) = f { if fr.frame_id == fid { Some(fr) } else { None } } else { None }
    }) {
        Some(fr) => fr,
        None => return,
    };
    if frame.tab_count <= 1 { return; }
    let next_tab = (frame.active_tab as u32 + 1) % frame.tab_count as u32;
    // Drop the borrow before calling switch_to_tab (which mutates FRAMES).
    drop(frame);
    if switch_to_tab(fid, next_tab) {
        static mut FOCUS_NEXT_TAB_BUDGET: u32 = 4;
        let b = &mut FOCUS_NEXT_TAB_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.shortcut.focus_next_tab] frame={} tab={}", fid, next_tab); }
    }
}

/// Switch to the previous tab in the focused frame (wraps around).
/// Does nothing if only one tab is present.
unsafe fn focus_prev_tab() {
    let fid = match selected_frame_id() {
        Some(f) => f,
        None => return,
    };
    let frame = match FRAMES.iter().find_map(|f| {
        if let Some(fr) = f { if fr.frame_id == fid { Some(fr) } else { None } } else { None }
    }) {
        Some(fr) => fr,
        None => return,
    };
    if frame.tab_count <= 1 { return; }
    let prev_tab = if frame.active_tab == 0 { frame.tab_count - 1 } else { frame.active_tab - 1 };
    drop(frame);
    if switch_to_tab(fid, prev_tab as u32) {
        static mut FOCUS_PREV_TAB_BUDGET: u32 = 4;
        let b = &mut FOCUS_PREV_TAB_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.shortcut.focus_prev_tab] frame={} tab={}", fid, prev_tab); }
    }
}

/// Toggle minimize/restore for the frame containing the focused surface.
/// If minimized → restore. If not minimized → minimize.
/// Returns true if state changed.
unsafe fn toggle_minimize_focused_frame() -> bool {
    let fid = match selected_frame_id() {
        Some(f) => f,
        None => return false,
    };
    if frame_is_minimized(fid) {
        restore_minimized_frame(fid)
    } else {
        minimize_frame(fid)
    }
}

/// Toggle zoom/unzoom for the frame containing the focused surface.
/// Returns true if state changed.
pub(crate) unsafe fn toggle_zoom_focused_frame() -> bool {
    let fid = match selected_frame_id() {
        Some(f) => f,
        None => return false,
    };
    toggle_zoom_frame(fid)
}

/// Close the focused frame's active tab (or entire frame if last tab).
/// Falls back to close_surface_from_frame_light on the active surface.
/// Safe: only destroys closeable surfaces, clears focus, tombstones.
unsafe fn close_focused_tab_or_frame_safe() -> bool {
    let fid = match selected_frame_id() {
        Some(f) => f,
        None => return false,
    };
    let sid = match active_surface_for_frame(fid) {
        Some(s) => s,
        None => return false,
    };
    if is_closeable_surface(sid) {
        close_surface_from_frame_light(sid)
    } else {
        false
    }
}

// ── Frame Chrome Query Helpers ─────────────────────────────────────────────────
// These are shell-policy queries that map between surface_id (display/input
// object) and the Frame/Tab model (window management abstraction).
// In V1 the mapping is 1:1: one frame, one tab, one surface. Future phases
// extend to N tabs per frame and N frames.

/// Find the frame_id that owns a tab with the given surface_id, if any.
pub(crate) unsafe fn frame_for_surface(surface_id: u64) -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            for t in frame.tabs.iter() {
                if let Some(tab) = t {
                    if tab.surface_id == surface_id {
                        return Some(frame.frame_id);
                    }
                }
            }
        }
    }
    None
}

/// Get the active surface_id for a given frame_id, if any.
/// Returns the surface_id of the active tab in the specified frame.
pub(crate) unsafe fn active_surface_for_frame(frame_id: u32) -> Option<u64> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                    return Some(tab.surface_id);
                }
            }
        }
    }
    None
}

// ── Selected Window Options Model ──────────────────────────────────────────
/// Returns the frame_id of the currently selected/focused frame, if any.
pub(crate) unsafe fn selected_frame_id() -> Option<u32> {
    frame_for_surface(FOCUSED_SURFACE_ID)
}

/// Returns the surface_id of the currently selected surface, if valid.
unsafe fn selected_surface_id() -> Option<u64> {
    let sid = FOCUSED_SURFACE_ID;
    if sid != 0 && surface_is_alive(sid) { Some(sid) } else { None }
}

/// Compute the options mask for the currently selected window.
/// V1: MOVE is set for frame-owned surfaces. Other bits reserved.
/// No action behavior implemented — model only.
pub(crate) unsafe fn selected_window_options_mask() -> u32 {
    let mut mask = 0u32;
    if let Some(_fid) = selected_frame_id() {
        // Frame-owned surface: can be moved via rim drag.
        mask |= OPTION_MOVE;
        // Future: CLOSE if destroyable (not linen), ZOOM if resizable, MINIMIZE if minimizable.
    }
    // Non-frame surfaces get no options in V1 (standalone surfaces are legacy/app content).
    mask
}

/// Returns true if the given surface can be safely closed/destroyed.
/// OS-owned surfaces (linen, cursor, panels) and unknown surfaces cannot be closed.
/// Disposable app surfaces (100-103) are always closeable for proof/testing.
pub(crate) unsafe fn is_closeable_surface(surface_id: u64) -> bool {
    if let Some(entry) = APP_CUSTODY.iter().flatten().find(|e|e.owns_surface(surface_id)) {
        return !entry.dead && !entry.close_pending;
    }
    // Budgeted marker for close_allowed gate decision.
    static mut CLOSE_ALLOWED_GATE_BUDGET: u32 = 16;
    let result: bool;
    let reason: &str;
    match surface_id {
        SURFACE_ID_CURSOR | SURFACE_ID_LAUNCHER | SURFACE_ID_STATUS
        | SURFACE_ID_CLOCK | SURFACE_ID_BELL
        | SURFACE_ID_SCENE_SETTINGS => {
            result = false;
            reason = "os_protected";
        }
        SURFACE_ID_APP | SURFACE_ID_STATIC | SURFACE_ID_TEST3 | SURFACE_ID_TEST4 => {
            result = true;
            reason = "app_disposable";
        }
        _ => {
            // Registry lookup: app surfaces use their closeable field
            if let Some(spec) = app_surface_spec(surface_id) {
                serial_println!("[shell.app_registry.lookup] closeable sid={} val={}", surface_id, spec.closeable);
                result = spec.closeable;
                reason = "registry";
            } else if lifecycle_state(surface_id).is_some() {
                // Fallback: dynamically registered app surfaces (via lifecycle) are closeable
                result = true;
                reason = "lifecycle";
            } else {
                result = surface_is_alive(surface_id);
                reason = "alive_fallback";
            }
        }
    }
    if CLOSE_ALLOWED_GATE_BUDGET > 0 {
        CLOSE_ALLOWED_GATE_BUDGET -= 1;
        serial_println!("[silk.close_allowed.gate] sid={} allowed={} reason={}",
            surface_id, result as u8, reason);
    }
    result
}

/// Returns true when the active surface for a frame can be safely closed.
pub(crate) unsafe fn frame_close_allowed(frame_id: u32) -> bool {
    match active_surface_for_frame(frame_id) {
        Some(sid) => is_closeable_surface(sid),
        None => false,
    }
}

/// Close the given surface: mark inactive via its alive flag, notify sexdisplay
/// via 0xEE opcode, and fall back focus if the closed surface was focused.
/// Reuses the same destroy mechanism as keyboard SurfaceAction::DestroyFocused.
/// Returns true if the surface was actually destroyed.
pub(crate) unsafe fn close_surface_from_frame_light(surface_id: u64) -> bool {
    if !DESKTOP_RECORDING.before_hide(surface_id){return false}
    serial_println!("[silk.close.request] sid={}", surface_id);
    serial_println!("[silk.lifecycle.close.begin] sid={}", surface_id);
    // Must be closeable (checks registry, lifecycle registration, or alive flags).
    if !is_closeable_surface(surface_id) {
        serial_println!("[silk.close.blocked.core] sid={} reason=not_closeable", surface_id);
        return false;
    }
    serial_println!("[silk.close.allowed] sid={}", surface_id);
    // A6: Reject close if surface already in Closing/Tombstoned/Destroyed state.
    if let Some(state) = lifecycle_state(surface_id) {
        match state {
            LifecycleState::Closing | LifecycleState::Tombstoned | LifecycleState::Destroyed => {
                serial_println!("[tombstone.close.reject.dead] sid={} state={:?}", surface_id, state);
                serial_println!("[lifecycle.destroy.reject] sid={} state={:?} reason=already_dead", surface_id, state);
                serial_println!("[silk.lifecycle.dead.reject] sid={} state={:?} reason=already_closing_tombstoned_or_destroyed", surface_id, state);
                return false;
            }
            _ => {}
        }
    }
    shell_request_app_close(surface_id);
    // Document and ordinary programs may decline Close for unsaved work. Keep
    // their surfaces until attested retirement; a decline restores input to the
    // existing dialog. Programs that ignore Close retain the five-second fence.
    if APP_CUSTODY.iter().flatten().any(|e|e.owns_surface(surface_id)
        && (app_catalog::is_document_app(e.target)
            || app_catalog::by_surface(e.target,e.surface).is_some_and(|row|row.app==app_catalog::App::Program))
        &&e.close_pending&&!e.dead) {
        sex_pdx::serial_record!("[silk.close.deferred] sid={} reason=app_decides",surface_id);
        return true;
    }
    // A5: Check drag before lifecycle transition. Cancel drag on target surface.
    if let InteractionState::Dragging { surface_id: drag_sid, .. } = INTERACTION {
        if drag_sid == surface_id {
            serial_println!("[frame.light.close.reject.drag] sid={} cancel_drag", surface_id);
            // A6: Record tombstone for drag cancelled before close.
            let st = lifecycle_state(surface_id).unwrap_or(LifecycleState::Allocated);
            record_tombstone_event(surface_id, st, st, TombstoneReason::DragCancelled);
            serial_println!("[silk.close.state.clear] sid={} reason=drag_cancel", surface_id);
            try_transition(InteractionState::Idle);
        }
    }
    // Clear Resizing state if target surface is being resized.
    if let InteractionState::Resizing { surface_id: res_sid, .. } = INTERACTION {
        if res_sid == surface_id {
            serial_println!("[silk.close.state.clear] sid={} reason=resize_cancel", surface_id);
            try_transition(InteractionState::Idle);
        }
    }
    // Clear TabDragging state if the dragged tab belongs to the closing surface's frame.
    if let InteractionState::TabDragging { frame_id: td_fid, .. } = INTERACTION {
        if let Some(close_fid) = frame_for_surface(surface_id) {
            if td_fid == close_fid {
                serial_println!("[silk.close.state.clear] sid={} reason=tab_drag_cancel", surface_id);
                try_transition(InteractionState::Idle);
            }
        }
    }
    // A5: Clear focus first if this surface was focused.
    if FOCUSED_SURFACE_ID == surface_id {
        clear_focus_if_dead();
    }
    match surface_id {
        SURFACE_ID_APP    => SURFACE_100_ALIVE = false,
        SURFACE_ID_STATIC => SURFACE_101_ALIVE = false,
        SURFACE_ID_TEST3  => SURFACE_102_ALIVE = false,
        SURFACE_ID_TEST4  => SURFACE_103_ALIVE = false,
        _ => {} // dynamic surfaces: lifecycle state is authority; no alive flag needed
    }
    // A3/A6: Track lifecycle state transition: live -> Closing -> Tombstoned.
    // Record tombstone events for each stage.
    serial_println!("[silk.close.tombstone] sid={}", surface_id);
    let old_state = lifecycle_state(surface_id).unwrap_or(LifecycleState::Visible);
    set_lifecycle_state(surface_id, LifecycleState::Closing);
    record_tombstone_event(surface_id, old_state, LifecycleState::Closing, TombstoneReason::CloseRequested);
    set_lifecycle_state(surface_id, LifecycleState::Tombstoned);
    record_tombstone_event(surface_id, LifecycleState::Closing, LifecycleState::Tombstoned, TombstoneReason::CloseRequested);
    // A6: Complete the lifecycle FSM: Tombstoned -> Destroyed.
    set_lifecycle_state(surface_id, LifecycleState::Destroyed);
    record_tombstone_event(surface_id, LifecycleState::Tombstoned, LifecycleState::Destroyed, TombstoneReason::FinalDestroy);
    serial_println!("[lifecycle.destroy.record] sid={}", surface_id);
    serial_println!("[frame.light.close.fsm] sid={}", surface_id);
    serial_println!("[silk.lifecycle.tab.close.ok] sid={}", surface_id);
    // Deactivate surface on display (active=false). Sexdisplay does not free resources;
    // the shell's lifecycle FSM (Tombstoned) prevents reuse without generation safety.
    pdx_call(SLOT_DISPLAY, OP_SURFACE_DEACTIVATE, surface_id, 0, 0);
    // ── Tab removal from frame model ─────────────────────────────────────────
    // Remove the closed surface's tab from its owning frame.  This makes
    // [silk.lifecycle.frame.empty.destroy] reachable because tab_count is
    // actually decremented and the tab slot is cleared.
    // [silk.chrome.glitch.audit] Track surviving frame so we can push updated
    // tab_count to sexdisplay after tab removal.  Without this, sexdisplay
    // retains the old tab_count and renders ghost tab slots in the chrome strip.
    let mut frame_emptied: Option<u32> = None;
    let mut surviving_frame_id: Option<u32> = None;
    let mut next_focus_sid: Option<u64> = None;
    for frame_slot in FRAMES.iter_mut() {
        if let Some(frame) = frame_slot {
            let mut removed_idx: Option<usize> = None;
            for (ti, tab_opt) in frame.tabs.iter().enumerate() {
                if let Some(tab) = tab_opt {
                    if tab.surface_id == surface_id {
                        removed_idx = Some(ti);
                        break;
                    }
                }
            }
            if let Some(ti) = removed_idx {
                // Clear the tab slot.
                frame.tabs[ti] = None;
                // Left-compact remaining tabs so indices stay dense.
                for j in ti..(MAX_TABS_PER_FRAME as usize - 1) {
                    frame.tabs[j] = frame.tabs[j + 1];
                }
                frame.tabs[MAX_TABS_PER_FRAME as usize - 1] = None;
                // Decrement tab count.  Frame is valid while count > 0.
                if frame.tab_count > 0 {
                    frame.tab_count -= 1;
                }
                // Adjust active_tab after compaction.
                if frame.tab_count > 0 {
                    if frame.active_tab as usize == ti {
                        // Removed the active tab — select first remaining tab.
                        frame.active_tab = 0;
                    } else if frame.active_tab as usize > ti {
                        // Active tab index shifted left by compaction.
                        frame.active_tab -= 1;
                    }
                    // Capture the new active tab's surface for focus handoff.
                    if let Some(next_tab) = frame.tabs[frame.active_tab as usize] {
                        next_focus_sid = Some(next_tab.surface_id);
                    }
                }
                if frame.tab_count == 0 {
                    frame_emptied = Some(frame.frame_id);
                } else {
                    // [silk.chrome.glitch.root] Frame survives with fewer tabs.
                    // Capture frame_id so we can push updated tab_count to sexdisplay.
                    surviving_frame_id = Some(frame.frame_id);
                }
                break; // surface belongs to at most one frame
            }
        }
    }
    // Destroy empty frame and clear the FRAMES slot.
    if let Some(fid) = frame_emptied {
        serial_println!("[silk.close.frame.empty] frame={} sid={}", fid, surface_id);
        serial_println!("[silk.lifecycle.frame.empty.destroy] frame={} sid={}", fid, surface_id);
        for frame_slot in FRAMES.iter_mut() {
            if let Some(frame) = frame_slot {
                if frame.frame_id == fid {
                    *frame_slot = None;
                    break;
                }
            }
        }
    }
    // [silk.chrome.glitch.fix] Push updated tab_count/active_tab to sexdisplay
    // for the surviving frame.  Without this, sexdisplay retains the pre-close
    // tab_count and renders ghost tab slots, producing the top chrome glitch strip.
    if let Some(fid) = surviving_frame_id {
        serial_println!("[silk.chrome.glitch.fix] frame={} sid={} pushing updated tab_count to sexdisplay", fid, surface_id);
        send_frame_tab_info(fid);
    }
    // Focus fallback: clear remaining stale focus and drag.
    clear_focus_if_dead();
    // Prefer neighbor tab in same frame over z-order fallback.
    if let Some(nsid) = next_focus_sid {
        if surface_is_alive(nsid) && !is_tombstoned(nsid) {
            serial_println!("[silk.close.focus.next] sid={} next={}", surface_id, nsid);
            try_set_focus(nsid);
        }
    }
    // Phase 3 marker: after clearing dead focus, next live surface may be selected.
    serial_println!("[silk.lifecycle.focus.next_live] after_close_sid={} current_focus={}", surface_id, FOCUSED_SURFACE_ID);
    clear_drag_if_dead();
    clear_hover_if_dead();
    clear_hover_if_wrong_scene();
    // Clear hover if the closed surface's frame is no longer valid.
    clear_hover_if_wrong_scene();
    serial_println!("[silk.close.state.clear] sid={} reason=post_close_sweep", surface_id);
    // Re-tile remaining visible frames (empty frame already removed above).
    tile_active_scene_frames();
    snap_capture_layout();
    serial_println!("[silk.lifecycle.close.done] sid={} ok=1", surface_id);
    true
}

/// Returns true if the given frame is currently minimized.
pub(crate) unsafe fn frame_is_minimized(frame_id: u32) -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id && (frame.flags & FRAME_FLAG_MINIMIZED) != 0 {
                return true;
            }
        }
    }
    false
}

/// Returns true if the given frame is currently parked in the SilkBar background tray.
pub(crate) unsafe fn frame_is_parked(frame_id: u32) -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id && (frame.flags & FRAME_FLAG_PARKED) != 0 {
                return true;
            }
        }
    }
    false
}

/// Returns true if the given frame should receive pointer/keyboard input.
/// Guards: must be in active scene, non-minimized, and have alive/non-tombstoned active tab.
pub(crate) unsafe fn frame_accepts_input(frame_id: u32) -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                if frame.scene_id != ACTIVE_SCENE_IDX { return false; }
                if (frame.flags & FRAME_FLAG_MINIMIZED) != 0 { return false; }
                if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                    if !surface_is_alive(tab.surface_id) {
                        serial_println!("[tab.focus.reject.dead] frame={} tab={} surface={}",
                            frame_id, frame.active_tab, tab.surface_id);
                        return false;
                    }
                    if is_tombstoned(tab.surface_id) {
                        serial_println!("[tab.focus.reject.dead] frame={} tab={} surface={} reason=tombstoned",
                            frame_id, frame.active_tab, tab.surface_id);
                        return false;
                    }
                }
                return true;
            }
        }
    }
    false
}

/// B4: Derive tab chrome visibility for a frame.
/// multi-tab frame → always visible
/// single-tab + hover/rim hit → visible
/// otherwise → hidden
/// inactive/dead/minimized/tombstoned frames never show chrome.
pub(crate) unsafe fn frame_chrome_visible(frame_id: u32) -> bool {
    // Inactive scene frames never show chrome.
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                if frame.scene_id != ACTIVE_SCENE_IDX { return false; }
                if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 { return false; }
                break;
            }
        }
    }
    // Check active tab surface is alive and not tombstoned.
    if let Some(sid) = active_surface_for_frame(frame_id) {
        if !surface_is_alive(sid) { return false; }
        if is_tombstoned(sid) { return false; }
    } else {
        return false;
    }
    let tab_count = frame_tab_count(frame_id);
    if tab_count > 1 {
        return true; // multi-tab always visible
    }
    // Single-tab: visible only when hovered by pointer.
    HOVERED_FRAME_ID == frame_id && HOVER_KIND != HOVER_NONE
}

/// If the hovered frame no longer accepts input (wrong scene, minimized, etc.),
/// clear hover state to avoid stale highlights. Call after scene switch or minimize.
pub(crate) unsafe fn clear_hover_if_wrong_scene() {
    if HOVERED_FRAME_ID != 0 && !frame_accepts_input(HOVERED_FRAME_ID) {
        serial_println!("[shell.hover.clear_dead] frame={} reason=invalid_target", HOVERED_FRAME_ID);
        HOVERED_FRAME_ID = 0;
        HOVER_KIND = HOVER_NONE;
        HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;
        serial_println!("[shell.frame.hover.clear.wrong-scene]");
    }
}

/// Set or clear the minimized flag on the given frame.
pub(crate) unsafe fn set_frame_minimized(frame_id: u32, minimized: bool) {
    for f in FRAMES.iter_mut() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                if minimized {
                    frame.flags |= FRAME_FLAG_MINIMIZED;
                } else {
                    frame.flags &= !FRAME_FLAG_MINIMIZED;
                }
                break;
            }
        }
    }
}

/// Find the first minimized frame's ID, if any.
/// Used by keyboard restore to locate a frame to un-minimize.
pub(crate) unsafe fn first_minimized_frame_id() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if (frame.flags & FRAME_FLAG_MINIMIZED) != 0 {
                return Some(frame.frame_id);
            }
        }
    }
    None
}

/// Minimize the active surface of the given frame: hide via 0xEE, set flag,
/// clear focus and drag if the surface was focused or being dragged.
/// Returns true if the surface was actually hidden.
pub(crate) unsafe fn minimize_frame(frame_id: u32) -> bool {
    serial_println!("[silk.lifecycle.minimize.begin] frame={}", frame_id);
    if frame_is_minimized(frame_id) {
        return false; // already minimized
    }
    let surface_id = match active_surface_for_frame(frame_id) {
        Some(sid) => sid,
        None => return false,
    };
    if !surface_is_alive(surface_id) {
        return false;
    }
    if !DESKTOP_RECORDING.before_hide(surface_id){return false}
    // Mark frame as minimized.
    set_frame_minimized(frame_id, true);
    serial_println!("[silk.lifecycle.minimize.snapshot] frame={} sid={} scene={}", frame_id, surface_id, ACTIVE_SCENE_IDX);
    // A3: Track lifecycle state transition: Visible/Hidden -> Minimized.
    set_lifecycle_state(surface_id, LifecycleState::Minimized);
    // Hide surface on display (deactivate). Restore uses 0xEC to re-activate.
    // Same 0xEE opcode as close, but lifecycle state differs (Minimized vs Tombstoned).
    if surface_id == SURFACE_ID_COMMAND_PALETTE {
        PALETTE_VISIBILITY.set(linen_text_delivery::Operation { opcode:0xEE, surface:surface_id, packed:0, control:0 });
    } else { pdx_call(SLOT_DISPLAY, OP_SURFACE_DEACTIVATE, surface_id, 0, 0); }
    sex_pdx::serial_record!("[silk.lifecycle.minimize.hidden] sid={} frame={}", surface_id, frame_id);
    // Clear drag if dragging this surface.
    clear_drag_if_dead();
    // Clear hover if the minimized frame was hovered.
    if HOVERED_FRAME_ID == frame_id {
        HOVERED_FRAME_ID = 0;
        HOVER_KIND = HOVER_NONE;
        HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;
        serial_println!("[shell.frame.minimize.hover.clear] frame={}", frame_id);
    }
    // Fall back focus if this surface was focused.
    clear_focus_if_dead();
    unsafe {
        static mut FRAME_MINIMIZE_BUDGET: u32 = 8;
        let b = &mut FRAME_MINIMIZE_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[frame.light.minimize.fsm] frame={} surface={}", frame_id, surface_id);
        }
    }
    // A8: Re-tile after minimize — frame removed from visible set.
    tile_active_scene_frames();
    serial_println!("[shell.interact.tile.return] source=minimize frame={}", frame_id);
    serial_println!("[shell.interact.minimize] frame={} sid={}", frame_id, surface_id);
    static mut TILE_AFTER_MINIMIZE_BUDGET: u32 = 8;
    let b = &mut TILE_AFTER_MINIMIZE_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.tile.after_minimize] frame={}", frame_id); }
    snap_capture_layout();
    true
}

/// Restore a minimized frame: re-activate its surface via 0xEC, clear the
/// minimized flag, and set focus to the restored surface.
/// Returns true if the frame was actually restored.
pub(crate) unsafe fn restore_minimized_frame(frame_id: u32) -> bool {
    restore_minimized_frame_inner(frame_id,true)
}
pub(crate) unsafe fn restore_minimized_frame_inner(frame_id: u32, focus:bool) -> bool {
    serial_println!("[silk.lifecycle.restore.begin] frame={}", frame_id);
    if !frame_is_minimized(frame_id) {
        return false; // not minimized
    }
    let surface_id = match active_surface_for_frame(frame_id) {
        Some(sid) => sid,
        None => return false,
    };
    if !surface_is_alive(surface_id) {
        return false;
    }
    // A6: Reject restore for Tombstoned/Destroyed/Closing lifecycle states.
    if let Some(state) = lifecycle_state(surface_id) {
        if matches!(state, LifecycleState::Tombstoned | LifecycleState::Destroyed | LifecycleState::Closing) {
            serial_println!("[lifecycle.tombstone.reject_restore] sid={} state={:?}", surface_id, state);
            serial_println!("[silk.lifecycle.restore.reject_dead] frame={} sid={} state={:?}", frame_id, surface_id, state);
            return false;
        }
    }
    if surface_id == SURFACE_ID_LINEN && sex_pdx::display_boot::quiet_desktop() {
        return focus && open_loom();
    }
    // Recreated display slots scrub partial text. A fresh viewport sequence
    // lets the exact live client abandon its obsolete upload and repaint.
    for (index,frame) in app_catalog::document_views().map(|i|i.frame()).enumerate(){
        if surface_id==frame {DOCUMENT_VIEWS[index].refresh();}
    }
    for (index,frame) in app_catalog::spindle_views().map(|i|i.frame()).enumerate(){
        if surface_id==frame {SPINDLE_VIEWS[index].refresh();}
    }
    if surface_id == SURFACE_ID_QUIL && sex_pdx::display_boot::quiet_desktop() {
        if pdx_call_checked(SLOT_DISPLAY, sex_pdx::display_boot::OP_REVEAL_BOOT_FRAME, surface_id, 0, 0).is_err() { return false; }
    }
    // Clear minimized flag.
    set_frame_minimized(frame_id, false);
    // A3: Track lifecycle state transition: Minimized -> Visible.
    set_lifecycle_state(surface_id, LifecycleState::Visible);
    // Re-activate surface on display via 0xEC upsert.
    // If frame was zoomed before minimize, restore to maximized geometry.
    if frame_is_zoomed(frame_id) {
        let (zx, zy, zw, zh) = layout_maximize();
        if surface_id == SURFACE_ID_COMMAND_PALETTE {
            PALETTE_VISIBILITY.set(linen_text_delivery::Operation { opcode:0xEC, surface:surface_id,
                packed:(zy as u32 as u64)<<32 | zx as u32 as u64, control:(zh as u64)<<32 | zw as u64 });
        } else { pdx_call(SLOT_DISPLAY,0xEC,surface_id,(zy as u64)<<32|zx as u64,(zh as u64)<<32|zw as u64); }
        update_local_geometry(surface_id, zx, zy, zw, zh);
    } else {
        let bounds = get_surface_bounds(surface_id);
        if let Some((rx, ry, rw, rh)) = bounds {
            if surface_id == SURFACE_ID_COMMAND_PALETTE {
                PALETTE_VISIBILITY.set(linen_text_delivery::Operation { opcode:0xEC, surface:surface_id,
                    packed:(ry as u32 as u64)<<32 | rx as u32 as u64, control:(rh as u64)<<32 | rw as u64 });
            } else { pdx_call(SLOT_DISPLAY,0xEC,surface_id,(ry as u64)<<32|rx as u64,(rh as u64)<<32|rw as u64); }
        } else {
            return false; // geometry unavailable
        }
    }
    // After 0xEE deactivate + 0xEC reactivate, sexdisplay creates a fresh
    // Surface slot with chrome_flags=0.  Re-send tab info so the top-bar
    // chrome bit (and any hover state) is restored immediately.
    send_frame_tab_info(frame_id);
    // Generic restore keeps its existing focus behavior. The launcher passes
    // focus=false and owns its full parent/child admission barrier separately.
    if focus&&DESKTOP_STATES.ready(surface_id){try_set_focus(surface_id);}
    serial_println!("[frame.light.restore.fsm] frame={} surface={}", frame_id, surface_id);
    serial_println!("[silk.lifecycle.restore.record] frame={} sid={} state=Visible", frame_id, surface_id);
    // Re-tile to include the restored frame.
    tile_active_scene_frames();
    serial_println!("[shell.interact.tile.return] source=restore frame={}", frame_id);
    serial_println!("[shell.interact.restore] frame={} sid={}", frame_id, surface_id);
    unsafe {
        static mut FRAME_RESTORE_BUDGET: u32 = 8;
        let b = &mut FRAME_RESTORE_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[shell.frame.restore] frame={} surface={}", frame_id, surface_id);
        }
    }
    snap_capture_layout();
    emit_chrome_diagnostics(frame_id, "restore");
    sex_pdx::serial_record!("[silk.lifecycle.restore.ok] frame={} sid={}", frame_id, surface_id);
    true
}

// ── Frame Zoom/Maximize Helpers ─────────────────────────────────────────────────

/// Returns true if the given frame is currently zoomed (maximized).
pub(crate) unsafe fn frame_is_zoomed(frame_id: u32) -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id && (frame.flags & FRAME_FLAG_ZOOMED) != 0 {
                return true;
            }
        }
    }
    false
}

/// Set or clear the zoomed flag on the given frame.
pub(crate) unsafe fn set_frame_zoomed(frame_id: u32, zoomed: bool) {
    for f in FRAMES.iter_mut() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                if zoomed {
                    frame.flags |= FRAME_FLAG_ZOOMED;
                } else {
                    frame.flags &= !FRAME_FLAG_ZOOMED;
                }
                break;
            }
        }
    }
}

/// Returns true if the given frame has the top bar enabled (default mode).
/// When true, hit targets use frame_height() for the top chrome band.
/// When false, hit targets use the 4px rim model (minimal mode).
pub(crate) unsafe fn frame_has_top_bar(frame_id: u32) -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id && (frame.flags & FRAME_FLAG_TOP_BAR) != 0 {
                return true;
            }
        }
    }
    false
}

/// Emit chrome size and state diagnostics when VISIBLE_FOCUS_TOPBAR_PROOF is
/// enabled.  Called after restore / zoom / unzoom / focus changes so the
/// topbar-height regression can be triaged from serial output alone.
pub(crate) unsafe fn emit_chrome_diagnostics(frame_id: u32, reason: &str) {
    if !VISIBLE_FOCUS_TOPBAR_PROOF_ENABLED { return; }
    let surface_id = match active_surface_for_frame(frame_id) {
        Some(sid) => sid,
        None => return,
    };
    let zoomed = frame_is_zoomed(frame_id);
    let minimized = frame_is_minimized(frame_id);
    let focused = FOCUSED_SURFACE_ID == surface_id;
    let top_bar = frame_has_top_bar(frame_id);
    let topbar_h = if top_bar { frame_height() } else { frame_rim() };
    let tab_h = FRAME_TAB_STRIP_PX;
    let toolbar_h = if top_bar { frame_height() } else { 0 };
    serial_println!("[shell.frame.chrome.size] frame={} sid={} topbar_h={} tab_h={} toolbar_h={} zoomed={} minimized={} focused={} reason={}",
        frame_id, surface_id, topbar_h, tab_h, toolbar_h, zoomed as u8, minimized as u8, focused as u8, reason);
    if let Some((sx, sy, sw, sh)) = get_surface_bounds(surface_id) {
        let active: bool = FRAMES.iter().any(|f| {
            if let Some(frame) = f {
                frame.frame_id == frame_id && frame.scene_id == ACTIVE_SCENE_IDX
            } else { false }
        });
        serial_println!("[shell.frame.chrome.state] frame={} sid={} x={} y={} w={} h={} focused={} active={} reason={}",
            frame_id, surface_id, sx, sy, sw, sh, focused as u8, active as u8, reason);
    }
}

/// Set or clear the top bar flag on the given frame.
pub(crate) unsafe fn set_frame_top_bar(frame_id: u32, enabled: bool) {
    for f in FRAMES.iter_mut() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                if enabled {
                    frame.flags |= FRAME_FLAG_TOP_BAR;
                } else {
                    frame.flags &= !FRAME_FLAG_TOP_BAR;
                }
                break;
            }
        }
    }
}

/// Geometry authority comes from the immutable boot catalog, never app input.
pub(crate) unsafe fn native_child_geometry(frame:u64,x:i32,y:i32,w:u32,h:u32) {
    if !APP_CUSTODY.iter().flatten().any(|e| !e.dead && !e.close_pending && e.owns_surface(frame)) {return;}
    if let Some(index)=app_catalog::spindle_views().position(|i|i.frame()==frame){
        if let Some(e)=APP_CUSTODY.iter().flatten().find(|e|!e.dead && !e.close_pending && e.owns_surface(frame)) {
            SPINDLE_VIEWS[index].queue(e.target,e.task,w,h);
        }
    }
    if let Some((index,view))=app_catalog::document_view_frame(frame){if let Some(e)=APP_CUSTODY.iter().flatten().find(|e|!e.dead&&!e.close_pending&&e.owns_surface(frame)){let(vw,vh)=if view.shell_surface.is_some(){{let b=chrome_metrics().body(w,h);(b.w,b.h)}}else{(w,h)};DOCUMENT_VIEWS[index].queue(e.target,e.task,vw,vh);}}
    for child in desktop_content::children(frame,x,y,w,h).iter().flatten() {
        if child.w>0 && child.h>0 {pdx_call(SLOT_DISPLAY,0xEC,child.sid,
            ((child.y as u32 as u64)<<32)|(child.x as u32 as u64),
            ((child.h as u64)<<32)|child.w as u64);}
        sex_pdx::serial_record!("[shell.app.viewport] target={} sid={} x={} y={} w={} h={}",APP_CUSTODY.iter().flatten().find(|e|!e.dead&&!e.close_pending&&e.owns_surface(frame)).map_or(0,|e|e.target),child.sid,child.x,child.y,child.w,child.h);
    }
}

/// Hide a window frame from the active Desktop Space without ending its domain/task
/// (`FRAME_FLAG_PARKED`), keeping background work alive and showing a SilkBar tray badge.
pub(crate) unsafe fn park_frame_by_surface(surface_id: u64) -> bool {
    let Some(frame_id) = frame_for_surface(surface_id) else {
        return false;
    };
    if !surface_is_alive(surface_id) || !DESKTOP_RECORDING.before_hide(surface_id) {
        return false;
    }
    let mut prev_scene = ACTIVE_SCENE_IDX;
    let mut changed = false;
    for f in FRAMES.iter_mut().flatten() {
        if f.frame_id == frame_id {
            if (f.flags & FRAME_FLAG_PARKED) != 0 {
                return false;
            }
            prev_scene = f.scene_id;
            f.flags |= FRAME_FLAG_PARKED;
            changed = true;
            break;
        }
    }
    if !changed {
        return false;
    }
    set_lifecycle_state(surface_id, LifecycleState::Minimized);
    if matches!(INTERACTION, InteractionState::Dragging { surface_id: s, .. } | InteractionState::Resizing { surface_id: s, .. } if s == surface_id)
        || matches!(INTERACTION, InteractionState::TabDragging { frame_id: f, .. } if f == frame_id)
    {
        try_transition(InteractionState::Idle);
    }
    pdx_call(SLOT_DISPLAY, OP_SURFACE_DEACTIVATE, surface_id, 0, 0);
    for child in desktop_content::children(surface_id, 0, 0, 0, 0).iter().flatten() {
        pdx_call(SLOT_DISPLAY, OP_SURFACE_DEACTIVATE, child.sid, 0, 0);
    }
    if HOVERED_FRAME_ID == frame_id {
        HOVERED_FRAME_ID = 0;
        HOVER_KIND = HOVER_NONE;
        HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;
    }
    clear_drag_if_dead();
    clear_focus_if_dead();
    scene_update_flags(prev_scene);
    tile_active_scene_frames();
    snap_capture_layout();
    true
}

/// Restores a parked background app window into the current active Desktop Space and focuses it.
pub(crate) unsafe fn reopen_parked_surface(surface_id: u64) -> bool {
    let Some(frame_id) = frame_for_surface(surface_id) else {
        return false;
    };
    if !surface_is_alive(surface_id) {
        return false;
    }
    if let Some(state) = lifecycle_state(surface_id) {
        if matches!(state, LifecycleState::Tombstoned | LifecycleState::Destroyed | LifecycleState::Closing) {
            return false;
        }
    }
    for (index, frame) in app_catalog::document_views().map(|i| i.frame()).enumerate() {
        if surface_id == frame {
            DOCUMENT_VIEWS[index].refresh();
        }
    }
    for (index, frame) in app_catalog::spindle_views().map(|i| i.frame()).enumerate() {
        if surface_id == frame {
            SPINDLE_VIEWS[index].refresh();
        }
    }
    let mut old_scene = ACTIVE_SCENE_IDX;
    let mut was_parked = false;
    for f in FRAMES.iter_mut().flatten() {
        if f.frame_id == frame_id {
            was_parked = (f.flags & FRAME_FLAG_PARKED) != 0;
            old_scene = f.scene_id;
            f.flags &= !(FRAME_FLAG_PARKED | FRAME_FLAG_MINIMIZED);
            f.scene_id = ACTIVE_SCENE_IDX;
            break;
        }
    }
    if !was_parked {
        return false;
    }
    session_placed(surface_id, ACTIVE_SCENE_IDX);
    set_lifecycle_state(surface_id, LifecycleState::Visible);
    if frame_is_zoomed(frame_id) {
        let (zx, zy, zw, zh) = layout_maximize();
        pdx_call(SLOT_DISPLAY, 0xEC, surface_id, (zy as u64) << 32 | zx as u64, (zh as u64) << 32 | zw as u64);
        update_local_geometry(surface_id, zx, zy, zw, zh);
        program_resize_note(surface_id, zw, zh);
    } else if let Some((rx, ry, rw, rh)) = get_surface_bounds(surface_id) {
        pdx_call(SLOT_DISPLAY, 0xEC, surface_id, (ry as u64) << 32 | rx as u64, (rh as u64) << 32 | rw as u64);
        native_child_geometry(surface_id, rx, ry, rw, rh);
        program_resize_note(surface_id, rw, rh);
    } else {
        return false;
    }
    send_frame_tab_info(frame_id);
    let _ = try_set_focus(surface_id);
    scene_update_flags(old_scene);
    scene_update_flags(ACTIVE_SCENE_IDX);
    tile_active_scene_frames();
    snap_capture_layout();
    true
}

/// Update local shell geometry statics to match a 0xEC update sent to sexdisplay.
/// This keeps shell hit-testing in sync with the display renderer.
/// Also fixes the stale-dimension bug on surface 100 (SURFACE_100_W/H were never
/// updated after resize operations).
pub(crate) unsafe fn update_local_geometry(surface_id: u64, x: i32, y: i32, w: u32, h: u32) {
    if APP_CUSTODY.iter().flatten().any(|e|(e.dead || e.close_pending) && e.owns_surface(surface_id)) {return;}
    // Every move, tile, maximize and resize passes here: a program window that
    // changed size owes its program a resize event.
    if get_surface_bounds(surface_id).map(|(_,_,bw,bh)|(bw,bh)) != Some((w,h)) { program_resize_note(surface_id, w, h); }
    if let Some(e) = APP_CUSTODY.iter_mut().flatten().find(|e| (e.surface == surface_id || e.is_successor_frame(surface_id)) && !e.dead) { e.bounds = Some((x,y,w,h)); }
    native_child_geometry(surface_id,x,y,w,h);


    match surface_id {
        SURFACE_ID_APP => {
            if let Some(wnd) = WINDOWS.get_mut(1) {
                wnd.desc.x = x;
                wnd.desc.y = y;
                wnd.desc.width = w;
                wnd.desc.height = h;
            }
            SURFACE_100_W = w;
            SURFACE_100_H = h;
        }
        SURFACE_ID_STATIC => {
            SURFACE_101_X = x; SURFACE_101_Y = y;
            SURFACE_101_W = w; SURFACE_101_H = h;
        }
        SURFACE_ID_TEST3 => {
            SURFACE_102_X = x; SURFACE_102_Y = y;
            SURFACE_102_W = w; SURFACE_102_H = h;
        }
        SURFACE_ID_TEST4 => {
            SURFACE_103_X = x; SURFACE_103_Y = y;
            SURFACE_103_W = w; SURFACE_103_H = h;
        }
        SURFACE_ID_LINEN => {
            let resized=SURFACE_200_W!=w || SURFACE_200_H!=h;
            SURFACE_200_X = x; SURFACE_200_Y = y;
            SURFACE_200_W = w; SURFACE_200_H = h;
            if resized && linen_object_count()!=0 { linen_render_object_list(); }
        }
        SURFACE_ID_QUIL => {
            SURFACE_201_X = x; SURFACE_201_Y = y;
            SURFACE_201_W = w; SURFACE_201_H = h;
        }
        SURFACE_ID_SPINDLE => {
            SURFACE_0x99_X=x; SURFACE_0x99_Y=y; SURFACE_0x99_W=w; SURFACE_0x99_H=h;
        }
        SURFACE_ID_MESH => {
            SURFACE_202_X = x; SURFACE_202_Y = y;
            SURFACE_202_W = w; SURFACE_202_H = h;
        }
        SURFACE_ID_COLLAR => {
            SURFACE_203_X = x; SURFACE_203_Y = y;
            SURFACE_203_W = w; SURFACE_203_H = h;
        }
        SURFACE_ID_BELL_PLACEHOLDER => {
            SURFACE_204_X = x; SURFACE_204_Y = y;
            SURFACE_204_W = w; SURFACE_204_H = h;
        }
        _ => {}
    }
}

/// Zoom (maximize) the active surface of the given frame to fill the area below
/// the SilkBar. Saves the current normal geometry in ShellFrame.normal_* for
/// later unzoom. Sends 0xEC with layout_maximize() geometry to sexdisplay.
/// Returns true if the surface was actually zoomed.
pub(crate) unsafe fn zoom_frame(frame_id: u32) -> bool {
    serial_println!("[silk.lifecycle.zoom.begin] frame={}", frame_id);
    if frame_is_zoomed(frame_id) {
        return false; // already zoomed
    }
    if frame_is_minimized(frame_id) {
        return false; // cannot zoom a minimized frame
    }
    let surface_id = match active_surface_for_frame(frame_id) {
        Some(sid) => sid,
        None => return false,
    };
    if !surface_is_alive(surface_id) {
        serial_println!("[silk.lifecycle.zoom.reject_dead] frame={} sid={} reason=surface_not_alive", frame_id, surface_id);
        return false;
    }
    // Save current normal geometry for unzoom.
    let bounds = get_surface_bounds(surface_id);
    let (nx, ny, nw, nh) = match bounds {
        Some(b) => b,
        None => return false,
    };
    // Store normal geometry in ShellFrame.
    for f in FRAMES.iter_mut() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                frame.normal_x = nx;
                frame.normal_y = ny;
                frame.normal_w = nw;
                frame.normal_h = nh;
                break;
            }
        }
    }
    serial_println!("[silk.lifecycle.zoom.snapshot] frame={} nx={} ny={} nw={} nh={}", frame_id, nx, ny, nw, nh);
    // Set zoomed flag.
    set_frame_zoomed(frame_id, true);
    // Send maximized geometry to sexdisplay.
    let (zx, zy, zw, zh) = layout_maximize();
    pdx_call(SLOT_DISPLAY, 0xEC, surface_id,
        (zy as u64) << 32 | zx as u64,
        (zh as u64) << 32 | zw as u64);
    // Update local geometry to match display.
    update_local_geometry(surface_id, zx, zy, zw, zh);
    sex_pdx::serial_record!("[silk.lifecycle.zoom.active] frame={} sid={} zx={} zy={} zw={} zh={}", frame_id, surface_id, zx, zy, zw, zh);
    // Clear stale hover light — zoom changes surface geometry completely,
    // invalidating any light position from the previous (non-zoomed) chrome.
    HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;
    // Preserve focus (zoom does not change focus).
    unsafe {
        static mut FRAME_ZOOM_BUDGET: u32 = 8;
        let b = &mut FRAME_ZOOM_BUDGET;
        if *b > 0 {
            *b -= 1;
            sex_pdx::serial_record!("[shell.frame.zoom] frame={} surface={}", frame_id, surface_id);
        }
    }
    snap_capture_layout();
    emit_chrome_diagnostics(frame_id, "zoom");
    true
}

/// Unzoom (restore) the active surface of the given frame to its saved normal
/// geometry. Sends 0xEC with the stored ShellFrame.normal_* rect to sexdisplay.
/// Returns true if the surface was actually unzoomed.
unsafe fn unzoom_frame(frame_id: u32) -> bool {
    if !frame_is_zoomed(frame_id) {
        return false; // not zoomed
    }
    let surface_id = match active_surface_for_frame(frame_id) {
        Some(sid) => sid,
        None => return false,
    };
    if !surface_is_alive(surface_id) {
        return false;
    }
    // Retrieve normal geometry from ShellFrame.
    let (nx, ny, nw, nh) = match FRAMES.iter().find_map(|f| {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                Some((frame.normal_x, frame.normal_y, frame.normal_w, frame.normal_h))
            } else { None }
        } else { None }
    }) {
        Some(b) => b,
        None => return false,
    };
    // Clear zoomed flag.
    set_frame_zoomed(frame_id, false);
    // Send normal geometry to sexdisplay.
    pdx_call(SLOT_DISPLAY, 0xEC, surface_id,
        (ny as u64) << 32 | nx as u64,
        (nh as u64) << 32 | nw as u64);
    // Update local geometry to match display.
    update_local_geometry(surface_id, nx, ny, nw, nh);
    serial_println!("[silk.lifecycle.zoom.restore] frame={} sid={} nx={} ny={} nw={} nh={}", frame_id, surface_id, nx, ny, nw, nh);
    // Clear stale hover light — unzoom restores normal geometry, which has
    // different chrome than the zoomed full-content-area geometry.
    HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;
    // Preserve focus.
    unsafe {
        static mut FRAME_UNZOOM_BUDGET: u32 = 8;
        let b = &mut FRAME_UNZOOM_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[shell.frame.unzoom] frame={} surface={}", frame_id, surface_id);
        }
    }
    // A8: Re-tile after unzoom — frame returns to tiled layout.
    tile_active_scene_frames();
    static mut TILE_AFTER_UNZOOM_BUDGET: u32 = 8;
    let b = &mut TILE_AFTER_UNZOOM_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.tile.after_unzoom] frame={}", frame_id); }
    snap_capture_layout();
    emit_chrome_diagnostics(frame_id, "unzoom");
    true
}

/// Toggle zoom state for the given frame. If zoomed, unzoom. If not zoomed, zoom.
/// Returns true if the state changed.
/// A floating window keeps the place it was moved to; tiling skips it.
/// After a window is let go of floating, the tiled windows take the whole content
/// area again; the floating one stays where it was put, above them.
pub(crate) unsafe fn retile_around_floating(surface_id: u64) {
    let Some(fid) = frame_for_surface(surface_id) else { return };
    let floating = FRAMES.iter().flatten().any(|f| f.frame_id == fid && (f.flags & FRAME_FLAG_FLOATING) != 0);
    if floating && !frame_is_zoomed(fid) {
        serial_println!("[shell.window.retile] frame={} sid={}", fid, surface_id);
        tile_active_scene_frames();
    }
}

pub(crate) unsafe fn set_frame_floating(frame_id: u32, floating: bool) {
    for f in FRAMES.iter_mut().flatten() {
        if f.frame_id == frame_id { if floating { f.flags |= FRAME_FLAG_FLOATING; } else { f.flags &= !FRAME_FLAG_FLOATING; } }
    }
}
pub(crate) unsafe fn toggle_zoom_frame(frame_id: u32) -> bool {
    // Zoom puts a moved window back under the tiling.
    set_frame_floating(frame_id, false);
    // A5: Reject zoom for Closing/Tombstoned/Destroyed surfaces.
    let surface_id = active_surface_for_frame(frame_id);
    if let Some(sid) = surface_id {
        match lifecycle_state(sid) {
            Some(LifecycleState::Closing) | Some(LifecycleState::Tombstoned)
            | Some(LifecycleState::Destroyed) => {
                serial_println!("[frame.light.zoom.fsm.reject] frame={} surface={} lifecycle=invalid", frame_id, sid);
                return false;
            }
            _ => {}
        }
    }
    let result = if frame_is_zoomed(frame_id) {
        unzoom_frame(frame_id)
    } else {
        zoom_frame(frame_id)
    };
    if result {
        serial_println!("[frame.light.zoom.fsm] frame={}", frame_id);
    } else {
        serial_println!("[frame.light.zoom.fsm.fail] frame={} zoomed={} minimized={}",
            frame_id,
            frame_is_zoomed(frame_id) as u8,
            frame_is_minimized(frame_id) as u8);
    }
    result
}

/// Map a Frame Light kind to its corresponding selected-window option bit.
/// Returns 0 for FRAME_LIGHT_NONE or unrecognized light kinds.
pub(crate) fn frame_light_to_option_mask(light: u32) -> u32 {
    match light {
        FRAME_LIGHT_CLOSE => OPTION_CLOSE,
        FRAME_LIGHT_MINIMIZE => OPTION_MINIMIZE,
        FRAME_LIGHT_ZOOM => OPTION_ZOOM,
        _ => 0,
    }
}

/// Detect which Frame Light the pointer is over, based on position within
/// the top rim band of a frame-owned surface. Lights are 4×4 squares at the
/// top-left of the surface, within the rim. Order: CLOSE, MINIMIZE, ZOOM
/// (left to right). Returns FRAME_LIGHT_NONE if not over any light.
pub(crate) unsafe fn frame_light_at(frame_id: u32, x: i32, y: i32) -> u32 {
    // Resolve active surface for this frame.
    let surface_id = match active_surface_for_frame(frame_id) {
        Some(sid) => sid,
        None => return FRAME_LIGHT_NONE,
    };
    // Get surface bounds for light geometry.
    let bounds = match get_surface_bounds(surface_id) {
        Some(b) => b,
        None => return FRAME_LIGHT_NONE,
    };
    let (sx, sy, _sw, _sh) = bounds;

    // One-shot light hitbox diagnostic.
    unsafe {
        static mut LIGHT_HITBOX_BUDGET: u32 = 4;
        if LIGHT_HITBOX_BUDGET > 0 {
            LIGHT_HITBOX_BUDGET -= 1;
            let gap = FRAME_TOP_BAR_LIGHT_GAP_PX;
            let sz = FRAME_TOP_BAR_LIGHT_SIZE_PX;
            serial_println!("[shell.frame.light.hitbox] frame={} sx={} sy={} close=({},{})-({},{}) min=({},{})-({},{}) zoom=({},{})-({},{})",
                frame_id, sx, sy,
                sx + gap, sy, sx + gap + sz, sy + frame_height(),
                sx + gap + sz + gap, sy, sx + gap + sz + gap + sz, sy + frame_height(),
                sx + gap + sz + gap + sz + gap, sy, sx + gap + sz + gap + sz + gap + sz, sy + frame_height());
        }
    }

    // Dispatch on chrome mode: top bar (default) vs minimal (4px rim).
    if frame_has_top_bar(frame_id) {
        let (lx,ly)=(x-sx,y-sy);
        if lx<0||ly<0||lx>=_sw as i32||ly>=_sh as i32{return FRAME_LIGHT_NONE;}
        for index in 0..sex_pdx::desktop_style::chrome::CONTROLS {
            if chrome_metrics().control(index).unwrap().contains(lx as u32,ly as u32){return index+1;}
        }
        FRAME_LIGHT_NONE
    } else {
        // Minimal mode: lights in 4px rim band (existing behavior).
        let top_rim_bottom = sy + frame_rim();
        if y < sy || y >= top_rim_bottom {
            return FRAME_LIGHT_NONE;
        }
        let lx = x - sx;
        // CLOSE: gap from left edge.
        if lx >= FRAME_LIGHT_GAP_PX && lx < FRAME_LIGHT_GAP_PX + FRAME_LIGHT_SIZE_PX {
            return FRAME_LIGHT_CLOSE;
        }
        // MINIMIZE: gap + size + gap.
        let l2_start = FRAME_LIGHT_GAP_PX + FRAME_LIGHT_SIZE_PX + FRAME_LIGHT_GAP_PX;
        if lx >= l2_start && lx < l2_start + FRAME_LIGHT_SIZE_PX {
            return FRAME_LIGHT_MINIMIZE;
        }
        // ZOOM: gap + size + gap + size + gap.
        let l3_start = l2_start + FRAME_LIGHT_SIZE_PX + FRAME_LIGHT_GAP_PX;
        if lx >= l3_start && lx < l3_start + FRAME_LIGHT_SIZE_PX {
            return FRAME_LIGHT_ZOOM;
        }
        FRAME_LIGHT_NONE
    }
}
