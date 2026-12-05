// SPDX-License-Identifier: GPL-3.0-only
//! Focus changes and interaction state transitions.
use crate::*;

/// Number of allowed [shell.interaction.transition] log lines remaining.
/// Uses AtomicU32 (not static mut) to guarantee the compiler cannot elide
/// the decrement — shared references to static mut are UB and get optimized.
static INTERACTION_LOG_BUDGET: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(16);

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
fn focused_domain_for_surface(sid: u64) -> u64 {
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
    // A full-screen program keeps full screen: fullscreen::poll() steps it
    // aside (or presents it again) on the next pass of the main loop.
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
        SURFACE_ID_SPINDLE => "Whorl",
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
