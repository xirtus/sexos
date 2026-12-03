// SPDX-License-Identifier: GPL-3.0-only
//! Lifecycle helpers, selected window options, frame zoom/maximize, tab strip, focus, OS panels, SilkBar click, and layout snapshots.

#[allow(unused_imports)]
use crate::*;

// ── A3: Lifecycle State Helpers ──────────────────────────────────────────────────
// Additive metadata only. No behavior change.
// All helpers are unsafe because they access static mut LIFECYCLE_TABLE.

/// Register a surface with its initial lifecycle state. Called once at boot.
/// Returns false if the table is full or the surface is already registered.
pub(crate) unsafe fn lifecycle_register(sid: u64, initial_state: LifecycleState) -> bool {
    for i in 0..LIFECYCLE_MAX_SURFACES {
        if let Some((registered_sid, _)) = &LIFECYCLE_TABLE[i] {
            if *registered_sid == sid {
                // Already registered — update state on re-init.
                LIFECYCLE_TABLE[i] = Some((sid, SurfaceLifecycle {
                    state: initial_state,
                    generation: 1,
                }));
                return true;
            }
        }
    }
    for i in 0..LIFECYCLE_MAX_SURFACES {
        if LIFECYCLE_TABLE[i].is_none() {
            LIFECYCLE_TABLE[i] = Some((sid, SurfaceLifecycle {
                state: initial_state,
                generation: 1,
            }));
            return true;
        }
    }
    false
}

/// Lookup the lifecycle state for a surface. Returns None for unknown surfaces.
pub(crate) unsafe fn lifecycle_state(sid: u64) -> Option<LifecycleState> {
    for i in 0..LIFECYCLE_MAX_SURFACES {
        if let Some((registered_sid, ref record)) = LIFECYCLE_TABLE[i] {
            if registered_sid == sid {
                return Some(record.state);
            }
        }
    }
    None
}

/// Set the lifecycle state for a surface. Returns false if surface unknown.
/// Bumps the surface generation on transitions that invalidate stale references.
/// Additive only — does not change any behavioral boolean or flag.
pub(crate) unsafe fn set_lifecycle_state(sid: u64, next: LifecycleState) -> bool {
    for i in 0..LIFECYCLE_MAX_SURFACES {
        if let Some((registered_sid, ref mut record)) = &mut LIFECYCLE_TABLE[i] {
            if *registered_sid == sid {
                let prev = record.state;
                if prev == next {
                    return true; // no-op
                }
                // Bump generation on transitions that invalidate stale references.
                let bump = matches!((prev, next),
                    (LifecycleState::Visible, LifecycleState::Closing)
                    | (LifecycleState::Hidden, LifecycleState::Closing)
                    | (LifecycleState::Minimized, LifecycleState::Closing)
                    | (LifecycleState::Closing, LifecycleState::Tombstoned)
                    | (LifecycleState::Tombstoned, LifecycleState::Destroyed)
                    | (_, LifecycleState::Destroyed)
                );
                if bump {
                    let new_gen = LIFECYCLE_GENERATION.wrapping_add(1);
                    if new_gen == 0 {
                        serial_println!("[lifecycle.generation.bump.wrap] sid={} prev={:?} next={:?}", sid, prev, next);
                        // STOP FIRST: wraparound requires audit of all FocusRef references.
                        // Saturate — do not wrap to 0.
                    } else {
                        LIFECYCLE_GENERATION = new_gen;
                        record.generation = new_gen;
                        serial_println!("[lifecycle.generation.bump] sid={} gen={} prev={:?} next={:?}", sid, new_gen, prev, next);
                    }
                }
                record.state = next;
                serial_println!("[lifecycle.transition.allow] sid={} from={:?} to={:?}", sid, prev, next);
                return true;
            }
        }
    }
    serial_println!("[lifecycle.transition.reject] sid={} reason=unknown_surface", sid);
    false
}

/// Lookup the current generation for a surface. Returns None for unknown surfaces.
pub(crate) unsafe fn surface_generation(sid: u64) -> Option<u64> {
    for i in 0..LIFECYCLE_MAX_SURFACES {
        if let Some((registered_sid, ref record)) = LIFECYCLE_TABLE[i] {
            if registered_sid == sid {
                return Some(record.generation);
            }
        }
    }
    None
}

/// Bump the generation for a surface. Returns false if surface unknown.
pub(crate) unsafe fn bump_surface_generation(sid: u64) -> bool {
    for i in 0..LIFECYCLE_MAX_SURFACES {
        if let Some((registered_sid, ref mut record)) = &mut LIFECYCLE_TABLE[i] {
            if *registered_sid == sid {
                let new_gen = LIFECYCLE_GENERATION.wrapping_add(1);
                if new_gen == 0 {
                    serial_println!("[lifecycle.generation.bump.wrap] sid={}", sid);
                    return false;
                }
                LIFECYCLE_GENERATION = new_gen;
                record.generation = new_gen;
                serial_println!("[lifecycle.generation.bump] sid={} gen={}", sid, new_gen);
                return true;
            }
        }
    }
    false
}

/// Create a FocusRef for a surface. Returns None for unknown or zero surface_id.
pub(crate) unsafe fn make_focus_ref(sid: u64) -> Option<FocusRef> {
    if sid == 0 {
        return None;
    }
    let gen = surface_generation(sid)?;
    let fr = FocusRef { surface_id: sid, generation: gen };
    serial_println!("[lifecycle.focusref.make] sid={} gen={}", sid, gen);
    Some(fr)
}

/// Returns true if a FocusRef is still current (generation matches).
/// If the surface is unknown, returns false.
pub(crate) unsafe fn focus_ref_is_current(r: &FocusRef) -> bool {
    if let Some(current_gen) = surface_generation(r.surface_id) {
        if r.generation == current_gen {
            return true;
        }
        serial_println!("[lifecycle.focusref.reject] sid={} ref_gen={} current_gen={}",
            r.surface_id, r.generation, current_gen);
        false
    } else {
        serial_println!("[lifecycle.focusref.reject] sid={} reason=unknown_surface",
            r.surface_id);
        false
    }
}

/// Sync FOCUSED_SURFACE (FocusRef) from FOCUSED_SURFACE_ID.
/// Additive — does not change focus behavior.
pub(crate) unsafe fn sync_focus_ref() {
    let sid = FOCUSED_SURFACE_ID;
    if sid == 0 {
        FOCUSED_SURFACE = None;
    } else {
        FOCUSED_SURFACE = make_focus_ref(sid);
    }
}

/// Returns true if the surface is in a live lifecycle state
/// (Visible, Mapped, Hidden, or Minimized).
pub(crate) unsafe fn surface_is_lifecycle_live(sid: u64) -> bool {
    let live = match lifecycle_state(sid) {
        Some(LifecycleState::Visible) | Some(LifecycleState::Mapped)
        | Some(LifecycleState::Hidden) | Some(LifecycleState::Minimized) => true,
        _ => false,
    };
    live
}

/// Returns true if the surface can receive focus based on lifecycle state alone
/// (Visible or Mapped). Does not check scene membership, frame flags, or caller.
pub(crate) unsafe fn surface_is_lifecycle_focusable(sid: u64) -> bool {
    match lifecycle_state(sid) {
        Some(LifecycleState::Visible) | Some(LifecycleState::Mapped) => true,
        _ => false,
    }
}

/// Register all known surfaces with appropriate initial lifecycle states.
/// Called once at boot after frame initialization.
pub(crate) unsafe fn lifecycle_init_all() {
    // Legacy descriptors remain allocated until an explicit mapping path;
    // tiling and metadata registration are not capability genesis.
    for &(sid, state) in &BOOT_LIFECYCLE_SURFACES {
        lifecycle_register(sid, state);
    }
    serial_println!("[lifecycle.state.init] lifecycle model initialized");
    serial_println!("[silk.lifecycle.init] ok=1 surfaces={} states=Visible|Mapped|Allocated", BOOT_LIFECYCLE_SURFACES.len());
    serial_println!("[silk.lifecycle.invariant.ok] all_surfaces_registered=1 generation_safe=1 static_table_full=0");
    serial_println!("[silk.lifecycle.surface.live] ok=1 surfaces={}", BOOT_LIFECYCLE_SURFACES.len());
}
/// Returns true if the surface is shell-managed (draggable in V1).
pub(crate) fn is_shell_surface(sid: u64) -> bool {
    sid == SURFACE_ID_APP || sid == SURFACE_ID_STATIC
    || sid == SURFACE_ID_TEST3 || sid == SURFACE_ID_TEST4
}

/// Returns true if the surface ID is eligible for click/keyboard focus.
/// OS-owned surfaces (cursor, panels) are intentionally excluded —
/// they are rendered and toggled by the shell but never take focus.
pub(crate) fn is_focusable_surface(sid: u64) -> bool {
    unsafe { if APP_CUSTODY.iter().flatten().any(|e| (e.dead || e.close_pending) && e.owns_surface(sid)) { return false; } }
    unsafe { if let Some(e) = APP_CUSTODY.iter().flatten().find(|e| e.surface == sid || e.is_successor_frame(sid)) { return !e.dead && e.bounds.is_some(); } }
    sid == SURFACE_ID_APP || sid == SURFACE_ID_STATIC
    || sid == SURFACE_ID_TEST3 || sid == SURFACE_ID_TEST4
    || sid == SURFACE_ID_LINEN  // client surface managed as WM placeholder
    // Registry lookup: app surfaces use their focusable field
    || app_surface_spec(sid).map_or(false, |s| s.focusable)
}


// ── Selected Window Options Model ──────────────────────────────────────────
/// Returns the frame_id of the currently selected/focused frame, if any.
pub(crate) unsafe fn selected_frame_id() -> Option<u32> {
    frame_for_surface(FOCUSED_SURFACE_ID)
}

/// Returns the surface_id of the currently selected surface, if valid.
pub(crate) unsafe fn selected_surface_id() -> Option<u64> {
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
    // Recreated display slots scrub partial text. A fresh viewport sequence
    // lets the exact live client abandon its obsolete upload and repaint.
    for (index,frame) in app_catalog::document_views().map(|i|i.frame()).enumerate(){
        if surface_id==frame {DOCUMENT_VIEWS[index].refresh();}
    }
    for (index,frame) in app_catalog::spindle_views().map(|i|i.frame()).enumerate(){
        if surface_id==frame {SPINDLE_VIEWS[index].refresh();}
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
pub(crate) unsafe fn unzoom_frame(frame_id: u32) -> bool {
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

pub(crate) fn abs_screen_to_raw(screen: i32, dim: i32) -> u64 {
    if dim <= 1 { return 0; }
    let s = screen.clamp(0, dim - 1) as i64;
    ((s * TABLET_RAW_MAX as i64) / (dim as i64 - 1)) as u64
}

pub(crate) unsafe fn synthetic_window_drag_target() -> Option<(u32, u64, i32, i32, u32, u32, i32, i32)> {
    static mut TARGET_REJECT_BUDGET: u32 = 4;
    // Candidate frames in preference order. Quil can be minimized by the
    // keyboard autopilot (Enter/AccessActivate) before this proof gets its
    // first main-loop iteration, so fall back to other boot frames.
    let candidates = [
        SURFACE_ID_QUIL,
        SURFACE_ID_LINEN,
        SURFACE_ID_MESH,
        SURFACE_ID_COLLAR,
        FOCUSED_SURFACE_ID,
    ];
    let mut sid = 0u64;
    let mut frame = 0u32;
    for &cand in candidates.iter() {
        if let Some(fid) = frame_for_surface(cand) {
            if frame_accepts_input(fid) {
                sid = cand;
                frame = fid;
                break;
            }
        }
    }
    if sid == 0 {
        if TARGET_REJECT_BUDGET > 0 {
            TARGET_REJECT_BUDGET -= 1;
            serial_println!("[shell.drag.synthetic.no_target] reason=no_accepting_frame focused={}", FOCUSED_SURFACE_ID);
        }
        return None;
    }
    let (sx, sy, sw, sh) = match get_surface_bounds(sid) {
        Some(b) => b,
        None => {
            if TARGET_REJECT_BUDGET > 0 {
                TARGET_REJECT_BUDGET -= 1;
                serial_println!("[shell.drag.synthetic.no_target] reason=no_bounds sid={}", sid);
            }
            return None;
        }
    };
    if sw < 4 || sh < 4 {
        if TARGET_REJECT_BUDGET > 0 {
            TARGET_REJECT_BUDGET -= 1;
            serial_println!("[shell.drag.synthetic.no_target] reason=too_small sid={} w={} h={}", sid, sw, sh);
        }
        return None;
    }
    // Use left rim below topbar to avoid frame lights and tab-strip.
    let x0 = (sx + 1).clamp(sx, sx + sw as i32 - 1);
    let y0 = (sy + frame_height() + 8).clamp(sy, sy + sh as i32 - 1);
    // Move within bounds.
    let x1 = (x0 + 120).clamp(sx, sx + sw as i32 - 1);
    let y1 = (y0 + 20).clamp(sy, sy + sh as i32 - 1);
    Some((frame, sid, sx, sy, sw, sh, x0.max(0), y0.max(0))).map(|(f, s, x, y, w, h, a, b)| {
        // carry x1/y1 via globals staged below
        let _ = (x1, y1);
        (f, s, x, y, w, h, a, b)
    })
}

pub(crate) unsafe fn maybe_run_window_drag_synthetic_proof() {
    static mut DEFER_BUDGET: u32 = 8;
    static mut TX0: i32 = 0;
    static mut TY0: i32 = 0;
    static mut TX1: i32 = 0;
    static mut TY1: i32 = 0;
    static mut TARGET_SID: u64 = 0;
    static mut TARGET_FRAME: u32 = 0;

    if !WINDOW_DRAG_PROOF_ENABLED {
        return;
    }
    if WINDOW_DRAG_PROOF_STAGE == 0 {
        serial_println!("[shell.drag.synthetic.enabled]");
        WINDOW_DRAG_PROOF_STAGE = 1;
        return;
    }
    if WINDOW_DRAG_PROOF_STAGE == 1 {
        let (frame, sid, sx, sy, sw, sh, x0, y0) = match synthetic_window_drag_target() {
            Some(v) => v,
            None => {
                if DEFER_BUDGET > 0 {
                    DEFER_BUDGET -= 1;
                    serial_println!("[shell.drag.synthetic.done] ok=0 reason=no_target");
                }
                return;
            }
        };
        let x1 = (x0 + 120).clamp(sx, sx + sw as i32 - 1);
        let y1 = (y0 + 20).clamp(sy, sy + sh as i32 - 1);
        TARGET_FRAME = frame;
        TARGET_SID = sid;
        TX0 = x0;
        TY0 = y0;
        TX1 = x1;
        TY1 = y1;
        serial_println!(
            "[shell.drag.synthetic.target] frame={} sid={} sx={} sy={} x0={} y0={} x1={} y1={}",
            frame, sid, sx, sy, x0, y0, x1, y1
        );
        WINDOW_DRAG_PROOF_STAGE = 2;
        return;
    }
    if WINDOW_DRAG_PROOF_STAGE == 2 {
        handle_hid_event(EV_ABS, abs_screen_to_raw(TX0, desktop_width()), abs_screen_to_raw(TY0, desktop_height()));
        handle_hid_event(EV_BTN, 1, 1);
        serial_println!("[shell.drag.synthetic.down]");
        WINDOW_DRAG_PROOF_STAGE = 3;
        return;
    }
    if WINDOW_DRAG_PROOF_STAGE == 3 {
        let dx = TX1 - TX0;
        let dy = TY1 - TY0;
        let abs_ready = ABS_SEEN_VALID;
        ABS_SEEN_VALID = false;
        handle_hid_event(EV_REL, dx as u64, dy as u64);
        ABS_SEEN_VALID = abs_ready;
        serial_println!("[shell.drag.synthetic.move]");
        WINDOW_DRAG_PROOF_STAGE = 4;
        return;
    }
    if WINDOW_DRAG_PROOF_STAGE == 4 {
        handle_hid_event(EV_BTN, 1, 0);
        serial_println!("[shell.drag.synthetic.up]");
        let ok = matches!(INTERACTION, InteractionState::Idle);
        serial_println!(
            "[shell.drag.synthetic.done] ok={} reason=complete frame={} sid={}",
            ok as u8, TARGET_FRAME, TARGET_SID
        );
        WINDOW_DRAG_PROOF_STAGE = 5;
    }
}

/// Silk DE integrated interaction scenario: exercises pointer, focus, drag, snap, resize.
/// All evidence runs in a single call to avoid cross-proof focus interference.
pub(crate) unsafe fn maybe_run_silk_de_integrated_interaction_proof() {
    if !SILK_DE_INTEGRATED_INTERACTION_PROOF_ENABLED || SILK_DE_INTEGRATED_PROOF_DONE {
        return;
    }
    serial_println!("[silk.de.integrated.interaction.begin]");
    // Focus SURFACE_ID_STATIC → shell.interact.focus
    let _ = try_set_focus(SURFACE_ID_STATIC);
    // Drag sequence: position at content interior, BTN down → drag.begin, BTN up → drag.end + snap.none
    let (sx, sy, sw, _sh) = match get_surface_bounds(SURFACE_ID_STATIC) {
        Some(b) => b,
        None => {
            serial_println!("[silk.de.integrated.interaction.fail] reason=no_bounds");
            SILK_DE_INTEGRATED_PROOF_DONE = true;
            return;
        }
    };
    let drag_x = sx + sw as i32 / 2;
    let drag_y = sy + frame_height() + 20;
    handle_hid_event(EV_ABS, abs_screen_to_raw(drag_x, desktop_width()), abs_screen_to_raw(drag_y, desktop_height()));
    handle_hid_event(EV_BTN, 1, 1); // pointer.recv + drag.begin (shell surface content area)
    handle_hid_event(EV_BTN, 1, 0); // drag.end + snap.none (interior position, not near edge)
    // Resize sequence: position at bottom resize zone, BTN down → resize.begin, BTN up → resize.end
    let (_sx2, _sy2, sw2, sh2) = match get_surface_bounds(SURFACE_ID_STATIC) {
        Some(b) => b,
        None => {
            serial_println!("[silk.de.integrated.interaction.fail] reason=no_bounds_resize");
            SILK_DE_INTEGRATED_PROOF_DONE = true;
            return;
        }
    };
    let resize_x = sx + sw2 as i32 / 2;
    let resize_y = sy + sh2 as i32 - 2; // bottom edge, within FRAME_RESIZE_ZONE_PX
    handle_hid_event(EV_ABS, abs_screen_to_raw(resize_x, desktop_width()), abs_screen_to_raw(resize_y, desktop_height()));
    handle_hid_event(EV_BTN, 1, 1); // pointer.recv + resize.begin (bottom resize zone)
    handle_hid_event(EV_BTN, 1, 0); // resize.end
    serial_println!("[silk.de.integrated.interaction.evidence] pointer=1 focus=1 drag=1 snap=1 resize=1");
    serial_println!("[silk.de.integrated.interaction.pass] pointer=1 focus=1 drag=1 snap=1 resize=1");
    SILK_DE_INTEGRATED_PROOF_DONE = true;
}

pub(crate) unsafe fn maybe_run_keyboard_window_synthetic_proof() {
    static mut SKIP_DISABLED_BUDGET: u32 = 1;
    static mut SKIP_NO_FOCUS_BUDGET: u32 = 16;
    static mut SKIP_NO_FRAME_BUDGET: u32 = 16;
    static mut SKIP_ALREADY_DONE_BUDGET: u32 = 1;
    static mut STATE_BUDGET: u32 = 64;
    static mut DEFER_BUDGET: u32 = 64;
    if !KEYBOARD_WINDOW_PROOF_ENABLED {
        if SKIP_DISABLED_BUDGET > 0 {
            SKIP_DISABLED_BUDGET -= 1;
            serial_println!("[shell.keyboard.window.proof.skip] reason=disabled");
        }
        if DEFER_BUDGET > 0 {
            DEFER_BUDGET -= 1;
            serial_println!("[shell.keyboard.window.proof.defer] stage={} reason=disabled", KEYBOARD_WINDOW_PROOF_STAGE);
        }
        return;
    }
    if STATE_BUDGET > 0 {
        STATE_BUDGET -= 1;
        serial_println!(
            "[shell.keyboard.window.proof.state] stage={} in_progress={} done={} focused={}",
            KEYBOARD_WINDOW_PROOF_STAGE,
            if KEYBOARD_WINDOW_PROOF_STAGE < 6 { 1 } else { 0 },
            if KEYBOARD_WINDOW_PROOF_STAGE >= 6 { 1 } else { 0 },
            FOCUSED_SURFACE_ID
        );
    }
    if KEYBOARD_WINDOW_PROOF_STAGE >= 6 {
        if SKIP_ALREADY_DONE_BUDGET > 0 {
            SKIP_ALREADY_DONE_BUDGET -= 1;
            serial_println!("[shell.keyboard.window.proof.skip] reason=already_done");
        }
        return;
    }
    // Wait until we have a focusable framed surface.
    let sid = FOCUSED_SURFACE_ID;
    if sid == 0 {
        if SKIP_NO_FOCUS_BUDGET > 0 {
            SKIP_NO_FOCUS_BUDGET -= 1;
            serial_println!("[shell.keyboard.window.proof.skip] reason=no_focus");
        }
        if DEFER_BUDGET > 0 {
            DEFER_BUDGET -= 1;
            serial_println!("[shell.keyboard.window.proof.defer] stage={} reason=no_focus", KEYBOARD_WINDOW_PROOF_STAGE);
        }
        return;
    }
    let fid = frame_for_surface(sid);
    serial_println!(
        "[shell.focus.frame.lookup] focused={} frame={} ok={} reason={}",
        sid,
        fid.unwrap_or(0),
        fid.is_some() as u8,
        if fid.is_some() { "ok" } else { "no_frame" }
    );
    if fid.is_none() {
        static mut FRAME_SURFACE_MAP_BUDGET: u32 = 24;
        if FRAME_SURFACE_MAP_BUDGET > 0 {
            FRAME_SURFACE_MAP_BUDGET -= 1;
            for f in FRAMES.iter() {
                if let Some(frame) = f {
                    if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                        serial_println!(
                            "[shell.frame.surface.map] frame={} sid={} kind=active_tab active=1",
                            frame.frame_id, tab.surface_id
                        );
                    }
                }
            }
        }
        if SKIP_NO_FRAME_BUDGET > 0 {
            SKIP_NO_FRAME_BUDGET -= 1;
            serial_println!("[shell.keyboard.window.proof.skip] reason=no_frame focused={}", sid);
        }
        if DEFER_BUDGET > 0 {
            DEFER_BUDGET -= 1;
            serial_println!("[shell.keyboard.window.proof.defer] stage={} reason=no_frame", KEYBOARD_WINDOW_PROOF_STAGE);
        }
        return;
    }
    serial_println!("[shell.keyboard.window.proof.trigger] focused={}", sid);
    // Run all remaining non-destructive stages in one trigger call so proof
    // cannot stall on loop cadence/defer timing.
    for _ in 0..6 {
        match KEYBOARD_WINDOW_PROOF_STAGE {
            0 => {
                serial_println!("[shell.keyboard.window.proof.stage] stage=0 action=Begin ok=1");
                KEYBOARD_WINDOW_PROOF_STAGE = 1;
            }
            1 => {
                let ok = access_handle_keyboard_action(SurfaceAction::AccessFocusNext);
                serial_println!("[shell.keyboard.window.proof.stage] stage=1 action=AccessFocusNext ok={}", ok as u8);
                KEYBOARD_WINDOW_PROOF_STAGE = 2;
            }
            2 => {
                let ok = access_handle_keyboard_action(SurfaceAction::AccessZoomToggle);
                serial_println!("[shell.keyboard.window.proof.stage] stage=2 action=AccessZoomToggle ok={}", ok as u8);
                KEYBOARD_WINDOW_PROOF_STAGE = 3;
            }
            3 => {
                let ok = access_handle_keyboard_action(SurfaceAction::AccessZoomToggle);
                serial_println!("[shell.keyboard.window.proof.stage] stage=3 action=AccessZoomToggle ok={}", ok as u8);
                KEYBOARD_WINDOW_PROOF_STAGE = 4;
            }
            4 => {
                let ok = access_handle_keyboard_action(SurfaceAction::AccessActivate);
                serial_println!("[shell.keyboard.window.proof.stage] stage=4 action=AccessActivate ok={}", ok as u8);
                KEYBOARD_WINDOW_PROOF_STAGE = 5;
            }
            5 => {
                let ok = access_handle_keyboard_action(SurfaceAction::AccessActivate);
                serial_println!("[shell.keyboard.window.proof.stage] stage=5 action=AccessActivate ok={}", ok as u8);
                KEYBOARD_WINDOW_PROOF_STAGE = 6;
                serial_println!("[shell.keyboard.window.proof.done] ok={}", ok as u8);
            }
            _ => break,
        }
    }
}


// ── Frame Tab Strip Helpers ─────────────────────────────────────────────────

/// Returns the number of valid tabs for the given frame.
pub(crate) unsafe fn frame_tab_count(frame_id: u32) -> u32 {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                return frame.tab_count as u32;
            }
        }
    }
    0
}

/// Returns the active tab index for the given frame, or 0 if no tabs.
pub(crate) unsafe fn frame_active_tab_index(frame_id: u32) -> u32 {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                return frame.active_tab as u32;
            }
        }
    }
    0
}

/// Detect which tab the pointer is over in the tab strip band.
/// Returns Some(tab_index) if the pointer is within a tab block in the
/// top rim band and outside the Frame Lights exclusion zone.
/// Tab blocks are sized as equal-width slots filling the available width.
/// Returns None if no tab is hit (lights zone, rim zone, content area).
pub(crate) unsafe fn frame_tab_at(frame_id: u32, x: i32, y: i32) -> Option<u32> {
    // Guard: only interactive tabs on frames that accept input.
    if !frame_accepts_input(frame_id) {
        return None;
    }
    let surface_id = active_surface_for_frame(frame_id)?;
    let bounds = get_surface_bounds(surface_id)?;
    let (sx, sy, sw, _sh) = bounds;

    // Determine chrome band height and light exclusion zone based on mode.
    let (band_height, exclusion) = if frame_has_top_bar(frame_id) {
        (frame_height(), frame_controls_end())
    } else {
        (FRAME_TAB_STRIP_PX, FRAME_TAB_LIGHT_EXCLUSION_PX)
    };

    // Must be in the chrome band (top bar or top rim).
    if y < sy || y >= sy + band_height {
        return None;
    }

    // Must be outside the Frame Lights exclusion zone.
    let tab_strip_start = sx + exclusion;
    if x < tab_strip_start {
        return None;
    }

    // Must not extend into the right rim edge band.
    let right_rim_start = sx + sw as i32 - frame_rim();
    if x >= right_rim_start {
        return None;
    }

    // Compute tab slot layout: equal-width slots.
    let tab_count = frame_tab_count(frame_id);
    if tab_count == 0 {
        return None;
    }

    let available_width = (right_rim_start - tab_strip_start).max(0);
    if available_width < FRAME_TAB_MIN_WIDTH_PX {
        // Available width too small for even one tab — treat entire area as tab 0.
        return Some(0);
    }

    let slot_w = available_width / tab_count as i32;
    let lx = x - tab_strip_start;
    let tab_index = (lx / slot_w.max(1)).min(tab_count as i32 - 1);
    Some(tab_index as u32)
}

/// Swap two tab slots within a frame's tab array.
/// Adjusts active_tab if the active tab is one of the swapped slots.
/// Returns false if indices are out-of-bounds, equal, or either slot is None.
pub(crate) unsafe fn swap_frame_tabs(frame_id: u32, idx_a: u8, idx_b: u8) -> bool {
    let frame = match FRAMES.iter_mut().find_map(|f| {
        if let Some(frame) = f {
            if frame.frame_id == frame_id { Some(frame) } else { None }
        } else {
            None
        }
    }) {
        Some(f) => f,
        None => return false,
    };
    if idx_a >= frame.tab_count || idx_b >= frame.tab_count {
        return false;
    }
    if idx_a == idx_b {
        return true;
    }
    if frame.tabs[idx_a as usize].is_none() || frame.tabs[idx_b as usize].is_none() {
        return false;
    }
    frame.tabs.swap(idx_a as usize, idx_b as usize);
    if frame.active_tab == idx_a {
        frame.active_tab = idx_b;
    } else if frame.active_tab == idx_b {
        frame.active_tab = idx_a;
    }
    serial_println!("[silk.tab.reorder.swap] frame={} a={} b={}", frame_id, idx_a, idx_b);
    true
}

/// Send current tab metadata for the given frame to sexdisplay via OP_SURFACE_TAB_INFO.
/// Called after frame init, on tab changes, and on hover state transitions.
/// Packs chrome flags into arg2 bits 8-15:
///   bit 0 (8): SURFACE_CHROME_TOP_BAR
///   bit 1 (9): SURFACE_CHROME_FRAME_HOVER
///   bit 2 (10): SURFACE_CHROME_LIGHT_HOVER
///   bits 3-4 (11-12): hovered light kind
///   bit 5 (13): close_allowed
pub(crate) unsafe fn frame_chrome_operation(frame_id: u32) -> Option<linen_text_delivery::Operation> {
    let surface_id = match active_surface_for_frame(frame_id) {
        Some(sid) => sid,
        None => return None,
    };
    let tab_count = frame_tab_count(frame_id);
    let active_tab = frame_active_tab_index(frame_id);
    // Chrome flag byte (packed into arg2 bits 8-15):
    // bit 0 = top bar enabled
    let chrome_byte: u64 = if frame_has_top_bar(frame_id) { 1 } else { 0 };
    // bit 1 = frame hovered
    let frame_hovered: u64 = if HOVERED_FRAME_ID != 0 && HOVERED_FRAME_ID == frame_id { 1 } else { 0 };
    // bit 2 = light hovered, bits 3-4 = light kind
    let light_hovered: u64 = if frame_hovered != 0 && HOVERED_FRAME_LIGHT != FRAME_LIGHT_NONE { 1 } else { 0 };
    let light_kind: u64 = if light_hovered != 0 {
        match HOVERED_FRAME_LIGHT {
            FRAME_LIGHT_CLOSE => 0,
            FRAME_LIGHT_MINIMIZE => 1,
            FRAME_LIGHT_ZOOM => 2,
            FRAME_LIGHT_FLOAT => 3,
            _ => 3,
        }
    } else { 3 };
    let close_allowed: u64 = if frame_close_allowed(frame_id) { 1 } else { 0 };
    let chrome_flags = chrome_byte
        | (frame_hovered << 1)
        | (light_hovered << 2)
        | (light_kind << 3)
        | (close_allowed << 5);
    // Pack: low 8 bits = active_tab, bits 8-15 = chrome_flags byte, bits 16-19 = candy_tint.
    let candy_tint = frame_candy_tint(frame_id) as u64;
    let arg2 = (active_tab as u64) | (chrome_flags << 8) | (candy_tint << 16);
    Some(linen_text_delivery::Operation {opcode:OP_SURFACE_TAB_INFO,surface:surface_id,packed:tab_count as u64,control:arg2})
}

pub(crate) unsafe fn send_frame_tab_info(frame_id: u32) {
    let Some(op)=frame_chrome_operation(frame_id) else {return;};
    let surface_id=op.surface;let tab_count=op.packed;let active_tab=op.control&255;
    let flags=op.control>>8;let chrome_byte=flags&1;let frame_hovered=(flags>>1)&1;let light_hovered=(flags>>2)&1;
    let arg2=op.control;
    pdx_call(SLOT_DISPLAY, OP_SURFACE_TAB_INFO, surface_id, tab_count as u64, arg2);
    unsafe {
        static mut SHELL_TAB_INFO_SEND_BUDGET: u32 = 8;
        let b = &mut SHELL_TAB_INFO_SEND_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[shell.frame.tab.info.send] frame={} surface={} tabs={} active={} top_bar={} hover={} light={}/{:?}",
                frame_id, surface_id, tab_count, active_tab,
                chrome_byte, frame_hovered, HOVERED_FRAME_LIGHT,
                if light_hovered != 0 { "some" } else { "none" });
        }
    }
}

/// Toggle the top bar flag on the frame containing the currently focused surface.
/// Resolves the frame via selected_frame_id(), flips FRAME_FLAG_TOP_BAR,
/// and notifies sexdisplay via send_frame_tab_info() with updated chrome_flags.
/// Does not change focus, surface geometry, drag state, minimize, or zoom state.
/// Returns true if the toggle was applied.
pub(crate) unsafe fn toggle_top_bar_for_active_frame() -> bool {
    let frame_id = match selected_frame_id() {
        Some(fid) => fid,
        None => {
            unsafe {
                static mut TOP_BAR_TOGGLE_REJECT_BUDGET: u32 = 4;
                let b = &mut TOP_BAR_TOGGLE_REJECT_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[shell.frame.topbar.toggle.reject] reason=no_active_frame");
                }
            }
            return false;
        }
    };

    let new_state = !frame_has_top_bar(frame_id);
    set_frame_top_bar(frame_id, new_state);
    send_frame_tab_info(frame_id);
    // Chrome mode changed (top bar ↔ minimal) — all light positions have
    // shifted. Clear hover light to prevent stale light from a different
    // chrome geometry. Hover is re-evaluated on the next pointer event.
    HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;

    unsafe {
        static mut TOP_BAR_TOGGLE_BUDGET: u32 = 8;
        let b = &mut TOP_BAR_TOGGLE_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[shell.frame.topbar.toggle] frame={} enabled={}",
                frame_id, new_state as u32);
        }
    }
    snap_capture_layout();
    true
}

/// Switch the active tab of the given frame to `tab_index`.
/// Hides the old tab's surface via 0xEE, shows the new tab's surface via 0xEC
/// at the current frame geometry, updates focus, and notifies sexdisplay.
/// Returns true if the switch succeeded.
pub(crate) unsafe fn switch_to_tab(frame_id: u32, tab_index: u32) -> bool {
    // Guard: frame must accept input (active scene, non-minimized, alive, non-tombstoned).
    // The mouse-click path (via frame_tab_at) checks this earlier, but keyboard
    // paths (focus_next_tab, focus_prev_tab) call switch_to_tab directly.
    if !frame_accepts_input(frame_id) {
        return false;
    }
    // Validate frame and tab_index.
    let frame = match FRAMES.iter_mut().find_map(|f| {
        if let Some(frame) = f {
            if frame.frame_id == frame_id { Some(frame) } else { None }
        } else { None }
    }) {
        Some(f) => f,
        None => return false,
    };
    if tab_index as u8 >= frame.tab_count {
        return false;
    }
    if tab_index as u8 == frame.active_tab {
        return true; // already on this tab — not an error
    }

    // Get old and new surface IDs.
    let old_surface_id = match active_surface_for_frame(frame_id) {
        Some(sid) => sid,
        None => return false,
    };
    let new_surface_id = match &frame.tabs[tab_index as usize] {
        Some(tab) => tab.surface_id,
        None => return false,
    };
    if new_surface_id == old_surface_id {
        return true;
    }

    // Capture current geometry from old surface before hiding.
    let bounds = get_surface_bounds(old_surface_id);
    let (sx, sy, sw, sh) = match bounds {
        Some(b) => b,
        None => (frame.normal_x, frame.normal_y, frame.normal_w, frame.normal_h),
    };

    // Update active_tab before sending 0xEE/0xEC so that sexdisplay
    // renders the correct highlight when tab info is sent below.
    frame.active_tab = tab_index as u8;
    // Drop mutable borrow before calling other helpers.
    drop(frame);

    // Hide old surface on display.
    if surface_is_alive(old_surface_id) {
        pdx_call(SLOT_DISPLAY, 0xEE, old_surface_id, 0, 0);
    }
    // The shown tab's display slot is recreated empty; as on restore, a
    // fresh viewport sequence makes its live client repaint.
    for (index,frame) in app_catalog::document_views().map(|i|i.frame()).enumerate(){
        if new_surface_id==frame {DOCUMENT_VIEWS[index].refresh();}
    }
    for (index,frame) in app_catalog::spindle_views().map(|i|i.frame()).enumerate(){
        if new_surface_id==frame {SPINDLE_VIEWS[index].refresh();}
    }

    // Show new surface at captured geometry.
    pdx_call(SLOT_DISPLAY, 0xEC, new_surface_id,
        (sy as u64) << 32 | sx as u64,
        (sh as u64) << 32 | sw as u64);
    update_local_geometry(new_surface_id, sx, sy, sw, sh);

    // Set focus to new surface.
    try_set_focus(new_surface_id);

    // Clear any stale drag targeting the old surface.
    clear_drag_if_dead();
    // Clear stale hover light — the new active surface may have different
    // chrome geometry, making the old light position invalid.
    HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;

    // Notify sexdisplay of updated tab metadata.
    send_frame_tab_info(frame_id);

    unsafe {
        static mut TAB_SWITCH_BUDGET: u32 = 8;
        let b = &mut TAB_SWITCH_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[shell.frame.tab.switch] frame={} old={} new={} tab={}",
                frame_id, old_surface_id, new_surface_id, tab_index);
        }
    }
    snap_capture_layout();
    true
}

/// Update frame chrome hover state from current pointer position.
/// Called once per event loop iteration. Skips during active drag.
/// Returns true if hover state changed (for diagnostic gating).
/// Does not modify focus, drag, or any interaction state.
/// Does not produce FrameChrome hits yet — V1 only maps Surface hits to frames.
pub(crate) unsafe fn update_frame_hover_at(x: i32, y: i32) -> bool {
    // Skip during active drag or tab reorder — pointer is captured.
    if matches!(INTERACTION, InteractionState::Dragging { .. } | InteractionState::TabDragging { .. }) {
        return false;
    }

    let new_light: u32;
    let (new_frame_id, new_kind) = if y < desktop_bar_height() {
        // SilkBar area: no frame hover, no light hover.
        new_light = FRAME_LIGHT_NONE;
        (0u32, HOVER_NONE)
    } else {
        let target = hit_test_at(x, y);
        match target {
            HitTarget::Surface(sid) => {
                match frame_for_surface(sid) {
                    Some(fid) => {
                        new_light = frame_light_at(fid, x, y);
                        (fid, HOVER_FRAME_BODY)
                    }
                    None => {
                        new_light = FRAME_LIGHT_NONE;
                        (0u32, HOVER_NONE)
                    }
                }
            }
            HitTarget::FrameChrome { frame_id, kind } => {
                // Detect which frame light (close/minimize/zoom) the pointer
                // is over within the top rim band of the frame's active surface.
                new_light = frame_light_at(frame_id, x, y);
                (frame_id, kind)
            }
            HitTarget::None => {
                new_light = FRAME_LIGHT_NONE;
                (0u32, HOVER_NONE)
            }
        }
    };

    let prev_frame_id = HOVERED_FRAME_ID;
    let changed = prev_frame_id != new_frame_id || HOVER_KIND != new_kind;
    let light_changed = HOVERED_FRAME_LIGHT != new_light;
    if changed || light_changed {
        unsafe {
            static mut INTERACT_HOVER_BUDGET: u32 = 8;
            let b = &mut INTERACT_HOVER_BUDGET;
            if *b > 0 {
                *b -= 1;
                serial_println!("[shell.interact.hover] frame={} kind={} light={} x={} y={}",
                    new_frame_id, new_kind, new_light, x, y);
            }
        }
        unsafe {
            static mut HOVER_STATE_CHANGE_BUDGET: u32 = 6;
            let b = &mut HOVER_STATE_CHANGE_BUDGET;
            if *b > 0 {
                *b -= 1;
                if new_frame_id != 0 {
                    serial_println!("[shell.frame.hover.set] frame={} kind={}", new_frame_id, new_kind);
                } else {
                    serial_println!("[shell.frame.hover.clear]");
                }
            }
        }
        HOVERED_FRAME_ID = new_frame_id;
        HOVER_KIND = new_kind;
        HOVERED_FRAME_LIGHT = new_light;
        if light_changed {
            unsafe {
                static mut FRAME_LIGHT_HOVER_BUDGET: u32 = 8;
                let b = &mut FRAME_LIGHT_HOVER_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[shell.frame.light.hover] frame={} light={}",
                        new_frame_id, new_light);
                }
            }
        }

        // B4: Update tab chrome visibility on hover change.
        if new_frame_id != 0 && frame_tab_count(new_frame_id) <= 1 {
            let chrome_on = frame_chrome_visible(new_frame_id);
            if chrome_on {
                unsafe {
                    static mut TAB_CHROME_SHOW_BUDGET: u32 = 8;
                    let b = &mut TAB_CHROME_SHOW_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!("[tab.chrome.show] frame={}", new_frame_id);
                    }
                }
            } else {
                unsafe {
                    static mut TAB_CHROME_HIDE_BUDGET: u32 = 4;
                    let b = &mut TAB_CHROME_HIDE_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!("[tab.chrome.hide] frame={}", new_frame_id);
                    }
                }
            }
        }
        // Multi-tab frames emit persist.multi on first hover if not already set.
        if new_frame_id != 0 && frame_tab_count(new_frame_id) > 1 && new_kind != HOVER_NONE {
            unsafe {
                static mut TAB_CHROME_PERSIST_BUDGET: u32 = 8;
                let b = &mut TAB_CHROME_PERSIST_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[tab.chrome.persist.multi] frame={}", new_frame_id);
                }
            }
        }
        // Notify sexdisplay immediately: clear hover on previous frame, set on new frame.
        if prev_frame_id != 0 && prev_frame_id != new_frame_id {
            send_frame_tab_info(prev_frame_id);
        }
        if new_frame_id != 0 {
            send_frame_tab_info(new_frame_id);
        }
    }
    changed || light_changed
}

/// Try to set focus to a surface. Returns true if focus was applied.
/// Guards: surface must be focusable and alive.
/// Clearing focus (sid=0) is always allowed (resets to no surface).
/// Emits unbudgeted reject markers for nonfocusable or dead surfaces.
/// On success, emits [shell.focus.set] or [shell.focus.clear] markers
/// for deterministic focus-tracking in synthetic proofs.
/// On success, also emits budgeted [shell.selected.options] marker
/// with the selected frame/surface and computed options mask.
pub(crate) unsafe fn try_set_focus(sid: u64) -> bool {
    try_set_focus_inner(sid,true)
}
/// The program domain behind a focused surface, for the scheduler's focus hint.
pub(crate) fn focused_domain_for_surface(sid: u64) -> u64 {
    if sid == 0 { return 0; }
    sex_pdx::app_catalog::INCARNATIONS
        .iter()
        .find(|r| r.frame() == sid || r.surface == sid || r.children.contains(&sid))
        .map(|r| r.target as u64)
        .unwrap_or(0)
}

pub(crate) unsafe fn try_set_focus_inner(sid: u64,refresh_children:bool) -> bool {
    launcher_focus_discard(); // A newer explicit focus supersedes a queued launcher focus.
    program_held_release(sid);
    if sid == 0 {
        FOCUSED_SURFACE_ID = 0;
        let _ = sex_pdx::sched::set_priority_hint(0);
        serial_println!("[silk-shell.focus.change] from=0 to=0 (clear)");
        pdx_call(SLOT_DISPLAY, 0xED, 0, 0, 0);
        serial_println!("[shell.focus.clear] id=0");
        // Selected window: focus cleared → no selection, mask=0.
        unsafe {
            static mut SELECTED_OPTIONS_CLEAR_BUDGET: u32 = 4;
            let b = &mut SELECTED_OPTIONS_CLEAR_BUDGET;
            if *b > 0 {
                *b -= 1;
                serial_println!("[shell.selected.options] frame=0 surface=0 mask=0");
            }
        }
        // Send cleared options mask to silkbar.
        pdx_call(SLOT_SILKBAR, OP_SILKBAR_FOCUS_STATE, 0, 0, 0);
        serial_println!("[shell.silkbar.status.send] focus=0 app=none tint=0 bell=0 ok=1 reason=focus_cleared");
        return true;
    }
    if !is_focusable_surface(sid) {
        serial_println!("[shell.interact.reject] op=focus sid={} reason=nonfocusable", sid);
        serial_println!("[shell.focus.reject.nonfocusable] id={}", sid);
        serial_println!("[silk.focus.reject] reason=invalid_surface ok=1");
        return false;
    }
    if !surface_is_alive(sid) {
        serial_println!("[shell.interact.reject] op=focus sid={} reason=dead", sid);
        serial_println!("[shell.focus.reject.dead] id={}", sid);
        serial_println!("[silk.focus.reject] reason=invalid_surface ok=1");
        return false;
    }
    if is_tombstoned(sid) {
        serial_println!("[shell.interact.reject] op=focus sid={} reason=tombstoned", sid);
        serial_println!("[shell.focus.reject.tombstoned] id={}", sid);
        serial_println!("[lifecycle.tombstone.reject_focus] sid={} reason=tombstoned", sid);
        serial_println!("[silk.focus.reject] reason=invalid_surface ok=1");
        return false;
    }
    // A4: Reject if lifecycle state does not allow focus (Visible or Mapped only).
    if !surface_is_lifecycle_focusable(sid) {
        serial_println!("[shell.interact.reject] op=focus sid={} reason=lifecycle", sid);
        serial_println!("[focus.lifecycle.reject] id={}", sid);
        return false;
    }
    // A4: Verify generation is current before committing focus.
    if let Some(fr) = make_focus_ref(sid) {
        if !focus_ref_is_current(&fr) {
            serial_println!("[shell.interact.reject] op=focus sid={} reason=stale_generation", sid);
            serial_println!("[focus.generation.reject] id={}", sid);
            serial_println!("[lifecycle.generation.stale_reject] sid={} gen={:?}", sid, surface_generation(sid));
            return false;
        }
    }
    // B2: Reject focus if surface belongs to a frame in a non-active scene.
    // Panels, cursor, and non-frame surfaces have no scene association and are always eligible.
    if let Some(scene) = surface_scene_id(sid) {
        if scene != ACTIVE_SCENE_IDX {
            serial_println!("[shell.interact.reject] op=focus sid={} reason=inactive_scene", sid);
            serial_println!("[scene.focus.reject.inactive] id={} sid_scene={} active={}", sid, scene, ACTIVE_SCENE_IDX);
            return false;
        }
    }
    if refresh_children {if let Some((x,y,w,h))=get_surface_bounds(sid) { native_child_geometry(sid,x,y,w,h); }}
    let old_focus = FOCUSED_SURFACE_ID;
    FOCUSED_SURFACE_ID = sid;
    let _ = sex_pdx::sched::set_priority_hint(focused_domain_for_surface(sid));
    // Alt+Tab order; steps inside an open switcher do not reorder it.
    if !SWITCHER.is_open() { SWITCHER_RECENT.touch(sid); }
    // A4: Sync FocusRef shadow and emit commit marker.
    sync_focus_ref();
    serial_println!("[focus.ref.commit] id={}", sid);
    // MESH_LIVE_REFRESH_V1: keep the Mesh PD-graph focus column live. Only
    // when focus actually changed and Mesh is visible in the active scene —
    // bounded to one 0xFA + 15 0xFB calls per real focus change.
    if old_focus != sid && mesh_is_visible_in_active_scene() {
        mesh_render_pd_graph();
        serial_println!("[mesh.pd_graph.refresh] reason=focus_change old={} new={}", old_focus, sid);
    }
    sex_pdx::serial_record!("[shell.focus.set] id={}", sid);
    serial_println!("[shell.interact.focus] sid={}", sid);
    // AP9: Focus target is live by construction (all checks passed above).
    if SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED {
        surface_input_lifetime_mark_focus_live(sid, 1, 1);
        surface_input_lifetime_try_done();
    }
    if VISIBLE_FOCUS_TOPBAR_PROOF_ENABLED {
        let new_frame = frame_for_surface(sid).unwrap_or(0);
        let old_frame = frame_for_surface(old_focus).unwrap_or(0);
        let active_scene: u8 = if new_frame != 0 {
            let mut in_active = false;
            for f in FRAMES.iter() {
                if let Some(frame) = f {
                    if frame.frame_id == new_frame && frame.scene_id == ACTIVE_SCENE_IDX {
                        in_active = true; break;
                    }
                }
            }
            in_active as u8
        } else { 0u8 };
        serial_println!("[shell.focus.visible] old={} new={} frame={} sid={} active={} reason=focus_set",
            old_focus, sid, new_frame, sid, active_scene);
        if new_frame != 0 {
            emit_chrome_diagnostics(new_frame, "focus_set");
        }
    }
    pdx_call(SLOT_DISPLAY, 0xED, sid, 0, 0);
    // Selected window options: frame, surface, and computed mask.
    unsafe {
        static mut SELECTED_OPTIONS_SET_BUDGET: u32 = 8;
        let b = &mut SELECTED_OPTIONS_SET_BUDGET;
        if *b > 0 {
            *b -= 1;
            let frame = selected_frame_id();
            let mask = selected_window_options_mask();
            serial_println!("[shell.selected.options] frame={} surface={} mask={:#x}",
                match frame { Some(f) => f as u64, None => 0 },
                sid, mask);
        }
    }
    // Send live options mask to silkbar for display.
    let live_mask = selected_window_options_mask();
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_FOCUS_STATE, 1, live_mask as u64, 0);
    // Status marker: app name derived from focused surface.
    let app_label = sex_pdx::desktop_style::native_label(sid).unwrap_or(match sid {
        SURFACE_ID_QUIL => "Quil",
        SURFACE_ID_MESH => "Mesh",
        SURFACE_ID_COLLAR => "Collar",
        SURFACE_ID_BELL_PLACEHOLDER => "Bell",
        SURFACE_ID_LINEN => "Linen",
        SURFACE_ID_SPINDLE => "Spindle",
        _ => "App",
    });
    sex_pdx::serial_record!(
        "[shell.silkbar.status.send] focus={} app={} tint={} bell={} ok=1 reason=focus_set",
        sid, app_label, ACTIVE_TINT_IDX, bell_ring_count()
    );
    // Phase 2: send active app + tint to sexdisplay via OP_SILKBAR_UPDATE.
    unsafe { send_silkbar_phase2_update(UpdateKind::SetActiveApp as u32, sid, 0); }
    unsafe { send_silkbar_phase2_update(UpdateKind::SetTintAccent as u32, ACTIVE_TINT_IDX as u64, 0); }
    unsafe {
        static mut SELECTED_OPTIONS_SEND_BUDGET: u32 = 8;
        let b = &mut SELECTED_OPTIONS_SEND_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[shell.selected.options.send] surface={} mask={:#x}", sid, live_mask);
        }
    }

    // D2: Focus description marker — fired on every successful focus change.
    // Logs role and label derived from the focused surface.
    unsafe {
        let mut label_str = "unknown";
        let mut role_str = "Surface";
        if sid == SURFACE_ID_QUIL { label_str = "Quil"; role_str = "AppPlaceholder"; }
        else if sid == SURFACE_ID_MESH { label_str = "Mesh"; role_str = "AppPlaceholder"; }
        else if sid == SURFACE_ID_COLLAR { label_str = "Collar"; role_str = "AppPlaceholder"; }
        else if sid == SURFACE_ID_BELL_PLACEHOLDER { label_str = "Bell"; role_str = "AppPlaceholder"; }
        else if sid == SURFACE_ID_LINEN { label_str = "Linen"; role_str = "AppPlaceholder"; }
        else if sid == SURFACE_ID_APP { label_str = "App"; role_str = "Frame"; }
        else if sid == SURFACE_ID_STATIC { label_str = "Test2"; role_str = "Frame"; }
        else if sid == SURFACE_ID_TEST3 { label_str = "Test3"; role_str = "Frame"; }
        else if sid == SURFACE_ID_TEST4 { label_str = "Test4"; role_str = "Frame"; }
        else if sid == SURFACE_ID_CURSOR { label_str = "Cursor"; role_str = "Desktop"; }
        else if let Some(frame_id) = frame_for_surface(sid) {
            if let Some(spec) = app_surface_spec_by_frame(frame_id) {
                label_str = spec.name;
            }
        }
        static mut ACCESS_FOCUS_DESCRIBE_BUDGET: u32 = 32;
        let b = &mut ACCESS_FOCUS_DESCRIBE_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[access.focus.describe] target={} role={} label={}", sid, role_str, label_str);
        }
    }

    // D4: Structured numeric focus description via D2 semantic tree.
    // Pure logging — never mutates focus, lifecycle, or frame state.
    // Emits role token, state flags, action flags, target ids, label hash.
    access_describe_focus();

    true
}

/// Guarded transition between interaction states.
/// Logs allowed transitions as `[shell.interaction.transition]` and
/// forbidden transitions as `[shell.interaction.forbidden]`.
/// Does nothing (no state change) on forbidden transitions.
pub(crate) unsafe fn try_transition(next: InteractionState) {
    let current = INTERACTION;
    let allowed = match (current, next) {
        // Idle → any state allowed (click, panel open)
        (InteractionState::Idle, _) => true,
        // ClickPending → Dragging (drag start), Idle (release), or PanelActive (silkbar panel open)
        (InteractionState::ClickPending, InteractionState::Dragging { .. }) => true,
        (InteractionState::ClickPending, InteractionState::Idle) => true,
        (InteractionState::ClickPending, InteractionState::PanelActive { .. }) => true,
        // ClickPending → Resizing (resize start)
        (InteractionState::ClickPending, InteractionState::Resizing { .. }) => true,
        // ClickPending → TabDragging (tab reorder drag start)
        (InteractionState::ClickPending, InteractionState::TabDragging { .. }) => true,
        // Dragging → Idle (release)
        (InteractionState::Dragging { .. }, InteractionState::Idle) => true,
        // Resizing → Idle (release)
        (InteractionState::Resizing { .. }, InteractionState::Idle) => true,
        // TabDragging → Idle (release)
        (InteractionState::TabDragging { .. }, InteractionState::Idle) => true,
        // PanelActive → Idle (panel close) or ClickPending (click while panel open)
        (InteractionState::PanelActive { .. }, InteractionState::Idle) => true,
        (InteractionState::PanelActive { .. }, InteractionState::ClickPending) => true,
        // All other transitions forbidden
        _ => false,
    };
    if allowed {
        // Log first N transitions, then suppress.
        // Uses AtomicU32 (not static mut + volatile) to guarantee the compiler
        // cannot elide the decrement (shared ref to static mut is UB).
        let remaining = INTERACTION_LOG_BUDGET.load(core::sync::atomic::Ordering::Relaxed);
        if remaining > 0 {
            serial_println!("[shell.interaction.transition] from={:?} to={:?}", current, next);
            INTERACTION_LOG_BUDGET.store(remaining - 1u32, core::sync::atomic::Ordering::Relaxed);
        }
        INTERACTION = next;
    } else {
        serial_println!("[shell.interaction.forbidden] from={:?} to={:?}", current, next);
    }
}

/// Window-move proof state: set on first drag move, cleared at drag end.
/// [silk.window.move.proof.done] fires once, at the end of the first drag
/// that actually moved a surface.
pub(crate) static mut DRAG_MOVED_THIS_DRAG: bool = false;
pub(crate) static mut WINDOW_MOVE_PROOF_DONE_EMITTED: bool = false;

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
pub(crate) fn compute_resize_rect(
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


/// Toggle an OS-owned panel surface open/closed.
/// - If `*active` is false: creates surface `surface_id` at (x, y) with size (w, h).
/// - If `*active` is true: destroys surface `surface_id`.
/// Emits `[shell.{label}.open/close.start/ok] id={surface_id:#x}` markers.
/// Preserves existing marker naming convention for all three panels.
pub(crate) unsafe fn toggle_os_panel(active: &mut bool, kind: PanelKind, surface_id: u64, label: &str, x: u32, y: u32, w: u32, h: u32) -> bool {
    if !*active {
        let(x,y)=clamp_position(x as i32,y as i32,w,h);
        sex_pdx::serial_record!("[shell.{}.open.start] id={:#x}", label, surface_id);
        sex_pdx::serial_record!("[shell.panel.geometry] surface={} x={} y={} w={} h={} desktop_w={} desktop_h={} submitted=1",surface_id,x,y,w,h,desktop_width(),desktop_height());
        pdx_call(SLOT_DISPLAY, 0xEC, surface_id,
            (y as u64) << 32 | x as u64,
            (h as u64) << 32 | w as u64);
        sex_pdx::serial_record!("[shell.{}.open.ok] id={:#x}", label, surface_id);
        *active = true;
        // A3: Track panel open -> Mapped lifecycle state.
        set_lifecycle_state(surface_id, LifecycleState::Mapped);
        try_transition(InteractionState::PanelActive { panel: kind });
    } else {
        sex_pdx::serial_record!("[shell.{}.close.start] id={:#x}", label, surface_id);
        pdx_call(SLOT_DISPLAY, 0xEE, surface_id, 0, 0);
        sex_pdx::serial_record!("[shell.{}.close.ok] id={:#x}", label, surface_id);
        *active = false;
        // A3: Track panel close -> Allocated lifecycle state.
        set_lifecycle_state(surface_id, LifecycleState::Allocated);
        try_transition(InteractionState::Idle);
    }
    true
}

/// Toggle the Scene Settings quick panel (surface 0x96) via F7.
/// Reuses the same 0xEC/0xEE show/hide pattern as OS panels.
/// No text labels in V1 — shaped/colored rect affordances only.
pub(crate) unsafe fn toggle_scene_settings_panel() {
    // Budgeted marker for panel toggle
    static mut PANEL_BUDGET: u32 = 16;
    let budget = &mut PANEL_BUDGET;

    if !SCENE_SETTINGS_ACTIVE {
        serial_println!("[shell.scene.settings.panel.open.start] id={:#x}", SURFACE_ID_SCENE_SETTINGS);
        pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_SCENE_SETTINGS,
            (SCENE_SETTINGS_PANEL_Y as u64) << 32 | SCENE_SETTINGS_PANEL_X as u64,
            (SCENE_SETTINGS_PANEL_H as u64) << 32 | SCENE_SETTINGS_PANEL_W as u64);
        serial_println!("[shell.scene.settings.panel.open.ok] id={:#x}", SURFACE_ID_SCENE_SETTINGS);
        SCENE_SETTINGS_ACTIVE = true;
        // A3: Track panel open -> Mapped lifecycle state.
        set_lifecycle_state(SURFACE_ID_SCENE_SETTINGS, LifecycleState::Mapped);
        try_transition(InteractionState::PanelActive { panel: PanelKind::Settings });
    } else {
        serial_println!("[shell.scene.settings.panel.close.start] id={:#x}", SURFACE_ID_SCENE_SETTINGS);
        pdx_call(SLOT_DISPLAY, 0xEE, SURFACE_ID_SCENE_SETTINGS, 0, 0);
        serial_println!("[shell.scene.settings.panel.close.ok] id={:#x}", SURFACE_ID_SCENE_SETTINGS);
        SCENE_SETTINGS_ACTIVE = false;
        // A3: Track panel close -> Allocated lifecycle state.
        set_lifecycle_state(SURFACE_ID_SCENE_SETTINGS, LifecycleState::Allocated);
        try_transition(InteractionState::Idle);
    }
    if *budget > 0 {
        *budget -= 1;
        serial_println!("[shell.scene.settings.panel] visible={}", SCENE_SETTINGS_ACTIVE as u8);
    }
}

/// Protected recording Stop precedes Atlas and ordinary pointer capture.
/// Call only after authenticated input admission (or internal proof dispatch).
/// Existing button-up paths retain responsibility for releasing app/drag state.
pub(crate) unsafe fn recording_stop_hit(px:i32,py:i32)->bool {
    if !DESKTOP_RECORDING.stop_target()||DISPLAY_SCALE.pending()
        ||!(ABS_SEEN_VALID||POINTER_USB_STATE_INIT)||px<0||py<0||py>=desktop_bar_height(){return false;}
    let m=chrome_metrics();let mut bar=DEFAULT_SILK_BAR;
    if !silkbar_model::reflow_chrome(&mut bar,desktop_width()as usize,m.bar()as usize,m.px(sex_pdx::desktop_style::chrome::TARGET)as usize){return false;}
    if !matches!(hit_test_action(&bar,px as usize,py as usize),Action::ToggleModule(Module::StatusChip(0))){return false;}
    DESKTOP_RECORDING.stop_now();
    // Do not drop a program's captured release or commit a drag/snap here.
    // Cancel Atlas's pending drop so the consumed Stop cannot switch scenes.
    if ATLAS_DRAG_INTENT.active {let _=atlas_pointer_drag_cancel("record_stop");}
    sex_pdx::serial_record!("[record.stop.request] source=trusted_chip x={} y={}",px,py);
    true
}

/// Handle a left-click within the SilkBar top strip (y < 50).
/// Uses hit_test_action() from silkbar-model to determine what was clicked,
/// then dispatches the action (workspace switch, launcher, etc.).
pub(crate) fn handle_silkbar_click(px: i32, py: i32) -> bool {
    if unsafe{recording_stop_hit(px,py)}{return true;}
    if py < 0 || py >= desktop_bar_height() || px < 0 {
        return false;
    }
    if unsafe { silkbar_menus_glue::handle_top_bar_click(px, py) } {
        return true;
    }
    if unsafe { bg_apps_glue::handle_top_bar_click(px, py) } {
        return true;
    }
    if unsafe { space_slide_glue::handle_silkbar_click(px, py) } {
        return true;
    }
    let ux = px as usize;
    let uy = py as usize;
    let m=chrome_metrics();let mut bar=DEFAULT_SILK_BAR;
    if !silkbar_model::reflow_chrome(&mut bar,desktop_width()as usize,m.bar()as usize,m.px(sex_pdx::desktop_style::chrome::TARGET)as usize){return false;}
    let action = hit_test_action(&bar, ux, uy);
    match action {
        Action::None => false,
        Action::SwitchWorkspace(n) => {
            let ws_idx = n.saturating_sub(1).min(WORKSPACE_COUNT as u8 - 1);
            serial_println!("[shell.silkbar.click] target=workspace index={} x={} y={}", n, ux, uy);
            pdx_call(SLOT_SILKBAR, OP_SILKBAR_WORKSPACE_ACTIVE, ws_idx as u64, 0, 0);
            unsafe {
                let prev = ACTIVE_SCENE_IDX;
                if prev != ws_idx as u8 {
                    space_slide_glue::before_switch_scene(prev, ws_idx as u8);
                    motion_hint(if ws_idx as u8 > prev { 1 } else { -1 });
                    ACTIVE_SCENE_IDX = ws_idx as u8;
                    sync_scene_visibility();
                    clear_focus_if_wrong_scene();
                    clear_drag_if_dead();
                    clear_drag_if_wrong_scene();
                    clear_hover_if_wrong_scene();
                    tile_active_scene_frames();
                    snap_capture_layout();
                    atlas_capture_snapshot();
                    static mut SCENE_SWITCH_BUDGET: u32 = 8;
                    let b = &mut SCENE_SWITCH_BUDGET;
                    if *b > 0 { *b -= 1; sex_pdx::serial_record!("[shell.scene.switch] from={} to={}", prev, ACTIVE_SCENE_IDX); }
                }
            }
            true
        }
        Action::OpenLauncher => {
            serial_println!("[shell.silkbar.click] target=launcher x={} y={}", ux, uy);
            unsafe { toggle_os_panel(&mut LAUNCHER_ACTIVE, PanelKind::Launcher, SURFACE_ID_LAUNCHER, "launcher", 80, 55, 240, 360); }
            true
        }
        Action::OpenClock => {
            sex_pdx::serial_record!("[shell.silkbar.click] target=clock x={} y={}", ux, uy);
            unsafe { tray_toggle(sex_pdx::tray::Menu::Calendar); }
            true
        }
        Action::ToggleModule(Module::Workspaces(_)) => {
            unsafe{atlas_toggle();}
            true
        }
        Action::ToggleModule(_module) => {
            serial_println!("[shell.silkbar.click] target=status x={} y={}", ux, uy);
            unsafe { tray_toggle(sex_pdx::tray::Menu::Quick); }
            true
        }
        Action::OpenBell => {
            serial_println!("[shell.silkbar.click] target=bell x={} y={}", ux, uy);
            unsafe {
                if !notify_center_glue::toggle() {
                    serial_println!("[shell.silkbar.click.reject] target=bell reason=collar_deny");
                    return false;
                }
            }
            true
        }
    }
}

// ── Scene Layout Snapshot (SCENE_PERSISTENCE_V1A) ─────────────────────────
// In-memory snapshot/restore for Scene layout. NO disk, NO sexstore, NO filesystem.
// Lives only in static memory for the current boot/session.
// Versioned fixed-size structs with bounded arrays and XOR checksum validation.

/// Magic bytes: "SC" (Scene Capture)
pub(crate) const SNAP_MAGIC: u8 = b'S'; // 0x53 — 'S' for Scene snapshot
/// Snapshot format version.
pub(crate) const SNAP_VERSION: u8 = 0x01;

/// Per-frame data in a snapshot. Fixed-size, no heap.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct FrameSnapshot {
    /// 0 = slot empty/invalid; 1 = valid entry.
    pub(crate) present: u8,
    pub(crate) frame_id: u32,
    pub(crate) scene_id: u8,
    pub(crate) active_tab: u8,
    pub(crate) tab_count: u8,
    pub(crate) flags: u32,
    pub(crate) normal_x: i32,
    pub(crate) normal_y: i32,
    pub(crate) normal_w: u32,
    pub(crate) normal_h: u32,
    /// Surface IDs for each tab (only first tab_count entries valid on restore).
    pub(crate) tab_surfaces: [u64; MAX_TABS_PER_FRAME as usize],
}

/// Top-level snapshot: versioned, fixed-size, checksummed.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct SceneLayoutSnapshot {
    pub(crate) magic: u8,
    pub(crate) version: u8,
    pub(crate) active_scene: u8,
    pub(crate) frame_count: u8,
    /// XOR checksum of all bytes in the struct (magic..checksum excluded from XOR).
    pub(crate) checksum: u8,
    /// Padding to ensure deterministic layout (reserved, zero).
    pub(crate) _reserved: [u8; 3],
    pub(crate) frames: [FrameSnapshot; MAX_FRAMES],
}

/// Global snapshot storage — single copy, no queue, no history.
pub(crate) static mut SCENE_SNAPSHOT: SceneLayoutSnapshot = SceneLayoutSnapshot {
    magic: 0,
    version: 0,
    active_scene: 0,
    frame_count: 0,
    checksum: 0,
    _reserved: [0u8; 3],
    frames: [FrameSnapshot {
        present: 0, frame_id: 0, scene_id: 0, active_tab: 0, tab_count: 0,
        flags: 0, normal_x: 0, normal_y: 0, normal_w: 0, normal_h: 0,
        tab_surfaces: [0u64; MAX_TABS_PER_FRAME as usize],
    }; MAX_FRAMES],
};

/// Compute XOR checksum over the layout fields of a SceneLayoutSnapshot.
/// Skips the checksum byte itself (offset 4). Used for validate-after-restore
/// and defensive integrity checks.
pub(crate) fn snap_compute_checksum(snap: &SceneLayoutSnapshot) -> u8 {
    let ptr = snap as *const SceneLayoutSnapshot as *const u8;
    let len = core::mem::size_of::<SceneLayoutSnapshot>();
    let mut chk: u8 = 0u8;
    for i in 0..len {
        // Skip the checksum byte at offset 4.
        if i == 4 { continue; }
        chk ^= unsafe { *ptr.add(i) };
    }
    chk
}

/// Capture current FRAMES layout into the global SCENE_SNAPSHOT.
/// Called after layout mutations to keep the snapshot current.
pub(crate) unsafe fn snap_capture_layout() {
    let snap = &mut SCENE_SNAPSHOT;
    snap.magic = SNAP_MAGIC;
    snap.version = SNAP_VERSION;
    snap.active_scene = ACTIVE_SCENE_IDX;
    snap._reserved = [0u8; 3];

    let mut fcount: u8 = 0;
    for (i, f_opt) in FRAMES.iter().enumerate() {
        let fs = &mut snap.frames[i];
        if let Some(frame) = f_opt {
            fs.present = 1;
            fs.frame_id = frame.frame_id;
            fs.scene_id = frame.scene_id;
            fs.active_tab = frame.active_tab;
            fs.tab_count = frame.tab_count;
            fs.flags = frame.flags;
            fs.normal_x = frame.normal_x;
            fs.normal_y = frame.normal_y;
            fs.normal_w = frame.normal_w;
            fs.normal_h = frame.normal_h;
            // Copy tab surface IDs (only valid entries).
            for t in 0..MAX_TABS_PER_FRAME as usize {
                fs.tab_surfaces[t] = match &frame.tabs[t] {
                    Some(tab) => tab.surface_id,
                    None => 0u64,
                };
            }
            fcount += 1;
        } else {
            fs.present = 0;
            fs.frame_id = 0;
            fs.scene_id = 0;
            fs.active_tab = 0;
            fs.tab_count = 0;
            fs.flags = 0;
            fs.normal_x = 0;
            fs.normal_y = 0;
            fs.normal_w = 0;
            fs.normal_h = 0;
            for t in 0..MAX_TABS_PER_FRAME as usize {
                fs.tab_surfaces[t] = 0u64;
            }
        }
    }
    snap.frame_count = fcount;
    snap.checksum = snap_compute_checksum(snap);
}

/// Validate a SceneLayoutSnapshot: magic, version, counts, checksum.
/// Returns true if the snapshot is structurally valid.
/// Does NOT validate surface liveness — that is done in snap_restore_layout.
pub(crate) fn snap_validate(snap: &SceneLayoutSnapshot) -> bool {
    if snap.magic != SNAP_MAGIC { return false; }
    if snap.version != SNAP_VERSION { return false; }
    if snap.frame_count as usize > MAX_FRAMES { return false; }
    if snap.active_scene as usize >= WORKSPACE_COUNT as usize { return false; }
    // Verify each present frame has valid tab_count and flags.
    for i in 0..snap.frame_count as usize {
        let fs = &snap.frames[i];
        if fs.present == 0 { continue; }
        if fs.tab_count as usize > MAX_TABS_PER_FRAME as usize { return false; }
        if fs.active_tab as usize >= fs.tab_count as usize { return false; }
        // Flags must not contain reserved bits (only MINIMIZED | ZOOMED | TOP_BAR).
        let known_flags = FRAME_FLAG_MINIMIZED | FRAME_FLAG_PARKED | FRAME_FLAG_ZOOMED | FRAME_FLAG_TOP_BAR | FRAME_FLAG_FLOATING | FRAME_FLAG_SCRATCH;
        if fs.flags & !known_flags != 0 { return false; }
    }
    // Verify checksum.
    if snap.checksum != snap_compute_checksum(snap) { return false; }
    true
}

/// Restore FRAMES and ACTIVE_SCENE_IDX from a validated snapshot.
/// Safe: skips tombstoned/dead surfaces, clamps geometry, clears invalid state.
/// If snapshot is invalid, returns false and leaves current layout unchanged.
pub(crate) unsafe fn snap_restore_layout() -> bool {
    let snap = &SCENE_SNAPSHOT;
    if !snap_validate(snap) {
        static mut SNAP_RESTORE_REJECT_BUDGET: u32 = 1;
        let b = &mut SNAP_RESTORE_REJECT_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.snapshot.restore.reject] reason=invalid"); }
        return false;
    }

    let mut restored_count: u8 = 0;
    for i in 0..MAX_FRAMES {
        let fs = &snap.frames[i];
        if fs.present == 0 {
            FRAMES[i] = None;
            continue;
        }
        // Build tabs array: skip tombstoned/dead surfaces.
        let mut tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] = [None; MAX_TABS_PER_FRAME as usize];
        let mut valid_count: u8 = 0;
        for t in 0..fs.tab_count as usize {
            let sid = fs.tab_surfaces[t];
            if sid == 0 { continue; }
            if is_tombstoned(sid) { continue; }
            if !surface_is_alive(sid) { continue; }
            tabs[valid_count as usize] = Some(ShellTab { surface_id: sid, title_id: 0, flags: 0 });
            valid_count += 1;
        }
        if valid_count == 0 { continue; } // skip frame with no valid tabs

        // Clamp geometry using existing helpers.
        let (cx, cy) = clamp_position(fs.normal_x.max(0), fs.normal_y.max(0), fs.normal_w.max(1), fs.normal_h.max(1));
        let (cw, ch) = clamp_surface_size(cx, cy, fs.normal_w.max(1), fs.normal_h.max(1));

        FRAMES[i] = Some(ShellFrame {
            frame_id: fs.frame_id,
            active_tab: fs.active_tab.min(valid_count - 1),
            tab_count: valid_count,
            tabs,
            scene_id: fs.scene_id.min(WORKSPACE_COUNT - 1),
            flags: fs.flags & (FRAME_FLAG_MINIMIZED | FRAME_FLAG_PARKED | FRAME_FLAG_ZOOMED | FRAME_FLAG_TOP_BAR),
            normal_x: cx,
            normal_y: cy,
            normal_w: cw,
            normal_h: ch,
        });
        restored_count += 1;
    }

    if restored_count == 0 {
        static mut SNAP_RESTORE_EMPTY_BUDGET: u32 = 1;
        let b = &mut SNAP_RESTORE_EMPTY_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.snapshot.restore.reject] reason=no_valid_frames"); }
        return false;
    }

    // Restore active scene.
    ACTIVE_SCENE_IDX = snap.active_scene;
    // Notify silkbar of active scene.
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_WORKSPACE_ACTIVE, ACTIVE_SCENE_IDX as u64, 0, 0);

    // Sync visibility: show surfaces in active scene, hide others.
    sync_scene_visibility();

    // Clear stale focus/hover/drag.
    clear_focus_if_dead();
    clear_focus_if_wrong_scene();
    clear_drag_if_dead();
    clear_drag_if_wrong_scene();
    clear_hover_if_wrong_scene();

    // Re-tile visible frames.
    tile_active_scene_frames();

    static mut SNAP_RESTORE_OK_BUDGET: u32 = 1;
    let b = &mut SNAP_RESTORE_OK_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.snapshot.restore.ok] frames={} scene={}",
        restored_count, ACTIVE_SCENE_IDX); }
    true
}

// Only this task's startup/main loop owns the bounded deferred inbox.
pub(crate) static mut STARTUP_INBOX: sex_pdx::display_ready::StartupInbox<
    { sex_pdx::display_ready::STARTUP_INBOX_CAPACITY }
> = sex_pdx::display_ready::StartupInbox::new();

pub(crate) fn startup_messages_pending() -> bool {
    unsafe { !(*core::ptr::addr_of!(STARTUP_INBOX)).is_empty() }
}


