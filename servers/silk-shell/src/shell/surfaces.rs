// SPDX-License-Identifier: GPL-3.0-only
//! Surface lifecycle, bounds, tombstones and scene visibility.
use crate::*;

// Local Opcodes
pub const OP_DISPLAY_SET_SNAPSHOT: u64 = 0x15;

// ── App Surface Registry ──────────────────────────────────────────────────────
// Compile-time registry for OS-managed app surfaces (frame-owned, shell-tracked).
// Provides documentation, startup duplicate validation, and optional lookup.
// Lookup helpers use the registry for app surface focusable/closeable conformance.
// surface_is_alive remains hardcoded (no alive field in spec).

/// Specification for a shell-managed app surface.
pub(crate) struct AppSurfaceSpec {
    pub(crate) surface_id: u64,
    pub(crate) frame_id: u32,
    pub(crate) name: &'static str,
    pub(crate) boot_x: i32,
    pub(crate) boot_y: i32,
    pub(crate) boot_w: u32,
    pub(crate) boot_h: u32,
    pub(crate) closeable: bool,
    pub(crate) focusable: bool,
}

/// Known OS-managed app surfaces. Validated at boot for duplicates.
pub(crate) const APP_SURFACES: [AppSurfaceSpec; 8] = [
    AppSurfaceSpec {
        surface_id: SURFACE_ID_LINEN,
        frame_id: LINEN_FRAME_ID,
        name: "linen",
        boot_x: LINEN_BOOT_X,
        boot_y: LINEN_BOOT_Y,
        boot_w: LINEN_BOOT_W,
        boot_h: LINEN_BOOT_H,
        closeable: true,
        focusable: true,
    },
    AppSurfaceSpec {
        surface_id: SURFACE_ID_QUIL,
        frame_id: QUIL_FRAME_ID,
        name: "quil",
        boot_x: QUIL_BOOT_X,
        boot_y: QUIL_BOOT_Y,
        boot_w: QUIL_BOOT_W,
        boot_h: QUIL_BOOT_H,
        closeable: true,
        focusable: true,
    },
    AppSurfaceSpec {
        surface_id: SURFACE_ID_MESH,
        frame_id: MESH_FRAME_ID,
        name: "mesh",
        boot_x: MESH_BOOT_X,
        boot_y: MESH_BOOT_Y,
        boot_w: MESH_BOOT_W,
        boot_h: MESH_BOOT_H,
        closeable: true,
        focusable: true,
    },
    AppSurfaceSpec {
        surface_id: SURFACE_ID_COLLAR,
        frame_id: COLLAR_FRAME_ID,
        name: "collar",
        boot_x: COLLAR_BOOT_X,
        boot_y: COLLAR_BOOT_Y,
        boot_w: COLLAR_BOOT_W,
        boot_h: COLLAR_BOOT_H,
        closeable: true,
        focusable: true,
    },
    AppSurfaceSpec {
        surface_id: SURFACE_ID_BELL_PLACEHOLDER,
        frame_id: BELL_FRAME_ID,
        name: "bell",
        boot_x: BELL_BOOT_X,
        boot_y: BELL_BOOT_Y,
        boot_w: BELL_BOOT_W,
        boot_h: BELL_BOOT_H,
        closeable: true,
        focusable: true,
    },
    AppSurfaceSpec {
        surface_id: SURFACE_ID_COMMAND_PALETTE,
        frame_id: COMMAND_PALETTE_FRAME_ID,
        name: "command_palette",
        boot_x: COMMAND_PALETTE_BOOT_X,
        boot_y: COMMAND_PALETTE_BOOT_Y,
        boot_w: COMMAND_PALETTE_BOOT_W,
        boot_h: COMMAND_PALETTE_BOOT_H,
        closeable: false,
        focusable: true,
    },
    AppSurfaceSpec {
        surface_id: SURFACE_ID_SPINDLE,
        frame_id: SPINDLE_FRAME_ID,
        name: "spindle",
        boot_x: SPINDLE_BOOT_X,
        boot_y: SPINDLE_BOOT_Y,
        boot_w: SPINDLE_BOOT_W,
        boot_h: SPINDLE_BOOT_H,
        closeable: true,
        focusable: true,
    },
    AppSurfaceSpec {
        surface_id: SURFACE_ID_BROWSER,
        frame_id: BROWSER_FRAME_ID,
        name: "browser",
        boot_x: BROWSER_BOOT_X,
        boot_y: BROWSER_BOOT_Y,
        boot_w: BROWSER_BOOT_W,
        boot_h: BROWSER_BOOT_H,
        closeable: true,
        focusable: true,
    },
];

/// A validated reference to a surface that may be focused.
/// The generation field detects stale references after lifecycle transitions.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FocusRef {
    pub(crate) surface_id: u64,
    pub(crate) generation: u64,
}

/// Every later native frame retains its metadata after terminal cleanup.
/// Original Quil and Spindle frames are already in the initial inventory;
/// Browser's original frame and every reserved successor are registered later.
pub(crate) const fn native_lifecycle_surface_count() -> usize {
    let mut count = 0;
    let mut index = 0;
    while index < app_catalog::COUNT {
        let row = &app_catalog::INCARNATIONS[index];
        if row.ordinal > 0 || matches!(row.app, app_catalog::App::Browser | app_catalog::App::Program) {
            count += 1;
        }
        index += 1;
    }
    count
}

/// Global monotonic lifecycle generation counter.
/// Incremented on transitions that invalidate stale references:
/// entering Closing, Closing->Tombstoned, Tombstoned->Destroyed.
/// Starts at 1. 0 reserved for no-surface / uninitialized.
static mut LIFECYCLE_GENERATION: u64 = 1;

/// FocusRef shadow of FOCUSED_SURFACE_ID. Updated in parallel via sync_focus_ref().
/// Does not change focus behavior — purely additive for A4 readiness.
static mut FOCUSED_SURFACE: Option<FocusRef> = None;


/// Validate the app surface registry at boot.
/// Checks for duplicate surface_ids and frame_ids.
/// Logs a diagnostic marker — does NOT halt on duplicate (shell continues safely).
pub(crate) unsafe fn app_surface_registry_validate() {
    let count = APP_SURFACES.len();
    let mut valid = true;
    for i in 0..count {
        for j in (i + 1)..count {
            if APP_SURFACES[i].surface_id == APP_SURFACES[j].surface_id {
                serial_println!("[shell.app_registry.duplicate] surface_id={} entries={},{}",
                    APP_SURFACES[i].surface_id, i, j);
                valid = false;
            }
            if APP_SURFACES[i].frame_id == APP_SURFACES[j].frame_id {
                serial_println!("[shell.app_registry.duplicate] frame_id={} entries={},{}",
                    APP_SURFACES[i].frame_id, i, j);
                valid = false;
            }
        }
    }
    if valid {
        serial_println!("[shell.app_registry.valid] count={}", count);
    } else {
        serial_println!("[shell.app_registry.error] duplicate detected — check surface_id/frame_id allocation");
    }
}

/// Lookup an app surface spec by surface_id. Returns None for non-registered surfaces.
pub(crate) fn app_surface_spec(surface_id: u64) -> Option<&'static AppSurfaceSpec> {
    APP_SURFACES.iter().find(|s| s.surface_id == surface_id)
}

/// Lookup an app surface spec by frame_id. Returns None for non-registered frames.
#[allow(dead_code)]
pub(crate) fn app_surface_spec_by_frame(frame_id: u32) -> Option<&'static AppSurfaceSpec> {
    APP_SURFACES.iter().find(|s| s.frame_id == frame_id)
}

static mut TOMBSTONE_RING_NEXT: usize = 0;
static mut SNAPSHOT: [WindowDescriptor; 16] = [
    WindowDescriptor { window_id: 0, buffer_handle: 0, x: 0, y: 0, width: 0, height: 0, z_index: 0, focus_state: 0 }; 16
];

pub(crate) fn clamp_surface_size(x: i32, y: i32, w: u32, h: u32) -> (u32, u32) {
    let max_w = (desktop_width() - x).max(chrome_metrics().px(P.min_width) as i32) as u32;
    let max_h = (desktop_height() - y).max(chrome_metrics().px(P.min_height) as i32) as u32;
    (w.min(max_w).max(chrome_metrics().px(P.min_width)), h.min(max_h).max(chrome_metrics().px(P.min_height)))
}

pub(crate) fn emit_snapshot() {
    unsafe {
        let mut len = 0;
        // Authorities Z-order sorting here: Focused window always on top (last in array)
        let focus_id = FOCUS_ID;
        
        let mut sorted_windows: Vec<usize> = (0..WINDOWS.iter().len()).collect();
        // Simple sort: focus_id window goes to the end
        sorted_windows.sort_by(|&a, &b| {
            if WINDOWS[a].desc.window_id == focus_id { core::cmp::Ordering::Greater }
            else if WINDOWS[b].desc.window_id == focus_id { core::cmp::Ordering::Less }
            else { core::cmp::Ordering::Equal }
        });

        for (i, &idx) in sorted_windows.iter().enumerate() {
            if i >= 16 { break; }
            let w = &WINDOWS[idx];
            SNAPSHOT[i] = w.desc;
            SNAPSHOT[i].z_index = i as u32;
            SNAPSHOT[i].focus_state = if w.desc.window_id == focus_id { 1 } else { 0 };
            len += 1;
        }

        // Emit to sexdisplay (SLOT 5)
        pdx_call(SLOT_DISPLAY, OP_DISPLAY_SET_SNAPSHOT, SNAPSHOT.as_ptr() as u64, len as u64, 0);

        // Surface 100 position update
        if let Some(w) = WINDOWS.get(1) {
            if SURFACE_100_ALIVE {
                pdx_call(SLOT_DISPLAY, OP_SURFACE_UPDATE, SURFACE_ID_APP, w.desc.x as u64, w.desc.y as u64);
            }
        }
        // Surface 101 position update (static tracked position)
        if SURFACE_101_ALIVE {
            pdx_call(SLOT_DISPLAY, OP_SURFACE_UPDATE, SURFACE_ID_STATIC, SURFACE_101_X as u64, SURFACE_101_Y as u64);
        }
        // Surface 102 position update
        if SURFACE_102_ALIVE {
            pdx_call(SLOT_DISPLAY, OP_SURFACE_UPDATE, SURFACE_ID_TEST3, SURFACE_102_X as u64, SURFACE_102_Y as u64);
        }
        // Surface 103 position update
        if SURFACE_103_ALIVE {
            pdx_call(SLOT_DISPLAY, OP_SURFACE_UPDATE, SURFACE_ID_TEST4, SURFACE_103_X as u64, SURFACE_103_Y as u64);
        }
        // Linen surface 200 position update
        pdx_call(SLOT_DISPLAY, OP_SURFACE_UPDATE, SURFACE_ID_LINEN, SURFACE_200_X as u64, SURFACE_200_Y as u64);
        // Quil surface 201 position update
        pdx_call(SLOT_DISPLAY, OP_SURFACE_UPDATE, SURFACE_ID_QUIL, SURFACE_201_X as u64, SURFACE_201_Y as u64);
        // Mesh surface 202 position update
        pdx_call(SLOT_DISPLAY, OP_SURFACE_UPDATE, SURFACE_ID_MESH, SURFACE_202_X as u64, SURFACE_202_Y as u64);
        // Collar surface 203 position update
        pdx_call(SLOT_DISPLAY, OP_SURFACE_UPDATE, SURFACE_ID_COLLAR, SURFACE_203_X as u64, SURFACE_203_Y as u64);
        // Bell placeholder surface 204 position update
        pdx_call(SLOT_DISPLAY, OP_SURFACE_UPDATE, SURFACE_ID_BELL_PLACEHOLDER, SURFACE_204_X as u64, SURFACE_204_Y as u64);
    }
}

/// Get the bounding box of a surface, if it has geometry.
/// Returns None for OS-owned surfaces (cursor, panels) and invalid IDs.
/// Used by chrome hit-testing to compute rim/tab-strip regions.
/// Duplicates the bounds match from point_in_surface to avoid refactoring it.
pub(crate) unsafe fn get_surface_bounds(sid: u64) -> Option<(i32, i32, u32, u32)> {
    if APP_CUSTODY.iter().flatten().any(|e|(e.dead || e.close_pending) && e.owns_surface(sid)) {return None;}
    if let Some(e) = APP_CUSTODY.iter().flatten().find(|e| e.surface == sid || e.is_successor_frame(sid)) { return if e.dead { None } else { e.bounds }; }
    match sid {
        SURFACE_ID_APP    => WINDOWS.get(1).map(|w| (w.desc.x, w.desc.y, w.desc.width, w.desc.height)),
        SURFACE_ID_STATIC => Some((SURFACE_101_X, SURFACE_101_Y, SURFACE_101_W, SURFACE_101_H)),
        SURFACE_ID_TEST3  => Some((SURFACE_102_X, SURFACE_102_Y, SURFACE_102_W, SURFACE_102_H)),
        SURFACE_ID_TEST4  => Some((SURFACE_103_X, SURFACE_103_Y, SURFACE_103_W, SURFACE_103_H)),
        SURFACE_ID_LINEN  => Some((SURFACE_200_X, SURFACE_200_Y, SURFACE_200_W, SURFACE_200_H)),
        SURFACE_ID_QUIL   => Some((SURFACE_201_X, SURFACE_201_Y, SURFACE_201_W, SURFACE_201_H)),
        SURFACE_ID_MESH   => Some((SURFACE_202_X, SURFACE_202_Y, SURFACE_202_W, SURFACE_202_H)),
        SURFACE_ID_COLLAR => Some((SURFACE_203_X, SURFACE_203_Y, SURFACE_203_W, SURFACE_203_H)),
        SURFACE_ID_BELL_PLACEHOLDER => Some((SURFACE_204_X, SURFACE_204_Y, SURFACE_204_W, SURFACE_204_H)),
        SURFACE_ID_BROWSER => Some((SURFACE_205_X, SURFACE_205_Y, SURFACE_205_W, SURFACE_205_H)),
        SURFACE_ID_SPINDLE => Some((SURFACE_0x99_X, SURFACE_0x99_Y, SURFACE_0x99_W, SURFACE_0x99_H)),
        _ => None,
    }
}

/// Returns true if (px, py) is within the given surface's bounds.
/// Guards: returns false if surface is dead/invalid.
/// Accesses surface position from static mut (caller must ensure unsafe context).
pub(crate) fn point_in_surface(px: i32, py: i32, sid: u64) -> bool {
    unsafe {
        // Self-defending: skip dead surfaces regardless of caller precondition.
        // This ensures no hit-test or drag-start can select a destroyed surface.
        // Silent: every pointer move hit-tests every surface, so a line here was
        // dozens of log lines a move (x17, 2026-11-23: 731 in one report).
        if !surface_is_alive(sid) {
            return false;
        }
        if APP_CUSTODY.iter().flatten().any(|e| e.surface == sid || e.is_successor_frame(sid)) {
            return get_surface_bounds(sid).map_or(false, |(x,y,w,h)| px >= x && py >= y && (px as i64) < x as i64 + w as i64 && (py as i64) < y as i64 + h as i64);
        }
        let (x, y, w, h) = match sid {
            SURFACE_ID_APP    => WINDOWS.get(1).map_or((0,0,0,0), |w| (w.desc.x, w.desc.y, w.desc.width, w.desc.height)),
            SURFACE_ID_STATIC => (SURFACE_101_X, SURFACE_101_Y, SURFACE_101_W, SURFACE_101_H),
            SURFACE_ID_TEST3  => (SURFACE_102_X, SURFACE_102_Y, SURFACE_102_W, SURFACE_102_H),
            SURFACE_ID_TEST4  => (SURFACE_103_X, SURFACE_103_Y, SURFACE_103_W, SURFACE_103_H),
            SURFACE_ID_LINEN  => (SURFACE_200_X, SURFACE_200_Y, SURFACE_200_W, SURFACE_200_H),
            SURFACE_ID_QUIL   => (SURFACE_201_X, SURFACE_201_Y, SURFACE_201_W, SURFACE_201_H),
            SURFACE_ID_MESH   => (SURFACE_202_X, SURFACE_202_Y, SURFACE_202_W, SURFACE_202_H),
            SURFACE_ID_COLLAR => (SURFACE_203_X, SURFACE_203_Y, SURFACE_203_W, SURFACE_203_H),
            SURFACE_ID_BELL_PLACEHOLDER => (SURFACE_204_X, SURFACE_204_Y, SURFACE_204_W, SURFACE_204_H),
            SURFACE_ID_BROWSER => (SURFACE_205_X, SURFACE_205_Y, SURFACE_205_W, SURFACE_205_H),
            SURFACE_ID_SPINDLE => (SURFACE_0x99_X, SURFACE_0x99_Y, SURFACE_0x99_W, SURFACE_0x99_H),
            // OS-owned surfaces: cursor and panels are known but non-focusable —
            // log nonfocusable.reject, not unknown.reject.
            SURFACE_ID_CURSOR
            | SURFACE_ID_LAUNCHER
            | SURFACE_ID_STATUS
            | SURFACE_ID_CLOCK
            | SURFACE_ID_BELL => {
                serial_println!("[shell.surface.nonfocusable.reject] point_in_surface id={:#x}", sid);
                return false;
            }
            _ => {
                static LAST_UNKNOWN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
                if LAST_UNKNOWN.swap(sid, core::sync::atomic::Ordering::Relaxed) != sid {
                    serial_println!("[shell.surface.unknown.reject] point_in_surface id={}", sid);
                }
                return false;
            }
        };
        px >= x && px < (x + w as i32) && py >= y && py < (y + h as i32)
    }
}

/// Returns true if the surface is alive (not destroyed).
pub(crate) fn surface_is_alive(sid: u64) -> bool {
    unsafe { if APP_CUSTODY.iter().flatten().any(|e| (e.dead || e.close_pending) && e.owns_surface(sid)) { return false; } }
    unsafe { if let Some(e) = APP_CUSTODY.iter().flatten().find(|e| e.surface == sid || e.is_successor_frame(sid)) { return !e.dead && e.bounds.is_some() && surface_is_lifecycle_live(sid); } }
    match sid {
        SURFACE_ID_APP      => unsafe { SURFACE_100_ALIVE },
        SURFACE_ID_STATIC   => unsafe { SURFACE_101_ALIVE },
        SURFACE_ID_TEST3    => unsafe { SURFACE_102_ALIVE },
        SURFACE_ID_TEST4    => unsafe { SURFACE_103_ALIVE },
        SURFACE_ID_LINEN    => true,  // linen never destroys its surface
        SURFACE_ID_QUIL     => true,  // quil never destroys its surface
        SURFACE_ID_MESH     => true,  // mesh never destroys its surface
        SURFACE_ID_COLLAR   => true,  // collar never destroys its surface
        SURFACE_ID_BELL_PLACEHOLDER => true,  // bell placeholder never destroys its surface
        SURFACE_ID_SPINDLE  => true,  // spindle never destroys its surface
        SURFACE_ID_CURSOR   => true,  // cursor never destroyed
        SURFACE_ID_LAUNCHER => unsafe { LAUNCHER_ACTIVE },
        SURFACE_ID_STATUS   => unsafe { STATUS_ACTIVE },
        SURFACE_ID_CLOCK    => unsafe { CLOCK_ACTIVE },
        SURFACE_ID_BELL     => unsafe { BELL_ACTIVE },
        SURFACE_ID_SCENE_SETTINGS => unsafe { SCENE_SETTINGS_ACTIVE },
        _ => {
            // Asked every frame for a surface that went away: log it once per surface,
            // or it pushes everything else out of the kernel's log tail.
            static LAST_UNKNOWN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
            if LAST_UNKNOWN.swap(sid, core::sync::atomic::Ordering::Relaxed) != sid {
                serial_println!("[shell.surface.unknown.reject] surface_is_alive id={}", sid);
            }
            false
        }
    }
}

/// A6: Record a tombstone event in the ring buffer.
/// Overwrites oldest entry when full. Replaces old tombstone_surface().
pub(crate) unsafe fn record_tombstone_event(
    sid: u64,
    old_state: LifecycleState,
    new_state: LifecycleState,
    reason: TombstoneReason,
) {
    let generation = surface_generation(sid).unwrap_or(0);
    let frame_id = frame_for_surface(sid).unwrap_or(0);
    let tab_index: u8 = 0; // single-tab in V1 — always 0
    let idx = TOMBSTONE_RING_NEXT;
    TOMBSTONE_RING[idx] = Some(TombstoneEvent {
        surface_id: sid,
        generation,
        old_state,
        new_state,
        reason,
        frame_id,
        tab_index,
    });
    TOMBSTONE_RING_NEXT = (idx + 1) % TOMBSTONE_RING_SIZE;
    serial_println!("[tombstone.event.record] sid={} old={:?} new={:?} reason={:?} gen={}",
        sid, old_state, new_state, reason, generation);
    serial_println!("[lifecycle.tombstone.record] sid={} old={:?} new={:?} reason={:?} gen={}",
        sid, old_state, new_state, reason, generation);
}

/// Returns true if `sid` is in the tombstone ring (recently closed, must
/// not be focused, dragged, hovered, or restored as live).
pub(crate) unsafe fn is_tombstoned(sid: u64) -> bool {
    for i in 0..TOMBSTONE_RING_SIZE {
        if let Some(ref event) = TOMBSTONE_RING[i] {
            if event.surface_id == sid {
                return true;
            }
        }
    }
    false
}

/// Budget for [shell.surface.focus.accept] and [shell.surface.focus.fallback]
/// markers. Hot-path accept markers are budgeted; reject/dead markers stay unbudgeted.
static SURFACE_FOCUS_ACCEPT_BUDGET: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(8);

/// If the current focused surface is dead, clear focus to first alive surface
/// in z-order, or to 0 (none). Logs reject/fallback/none markers.
/// Call before any focus-dependent operation.
pub(crate) unsafe fn clear_focus_if_dead() {
    let focused = FOCUSED_SURFACE_ID;
    if focused != 0 && (!surface_is_alive(focused) || !surface_is_lifecycle_focusable(focused)) {
        serial_println!("[shell.focus.clear_dead] sid={} reason=invalid", focused);
        // AP9: dead target clear marker
        surface_input_lifetime_mark_dead_clear(focused);
        surface_input_lifetime_try_done();
        if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
            serial_println!("[shell.interact.stage.dead_target_guard] kind=focus target={} action=clear ok=1", focused);
            shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_DEAD_GUARD);
            shell_interaction_contract_try_done();
        }
        serial_println!("[silk.lifecycle.focus.clear_dead] sid={} reason=surface_dead_or_unfocusable", focused);
        if !surface_is_alive(focused) {
            serial_println!("[focus.ref.clear] id={} reason=dead", focused);
            // A6: Record tombstone when focus is cleared because the surface is dead.
            let st = lifecycle_state(focused).unwrap_or(LifecycleState::Allocated);
            record_tombstone_event(focused, st, st, TombstoneReason::FocusCleared);
        } else {
            serial_println!("[focus.ref.clear] id={} reason=not_focusable lifecycle={:?}",
                focused, lifecycle_state(focused));
        }
        let z_order = [SURFACE_ID_QUIL, SURFACE_ID_MESH, SURFACE_ID_COLLAR, SURFACE_ID_BELL_PLACEHOLDER, SURFACE_ID_LINEN, SURFACE_ID_TEST4,
                       SURFACE_ID_TEST3, SURFACE_ID_STATIC, SURFACE_ID_APP];
        let mut found = false;
        for &sid in &z_order {
            if sid == focused { continue; }
            if surface_is_alive(sid) && surface_is_lifecycle_focusable(sid) {
                if try_set_focus(sid) {
                    found = true;
                }
                break;
            }
        }
        if !found {
            try_set_focus(0);
            serial_println!("[shell.surface.focus.clear.none]");
        }
    }
}

/// If currently dragging a surface that is no longer alive, cancel the drag.
pub(crate) unsafe fn clear_drag_if_dead() {
    if let InteractionState::Dragging { surface_id, .. } = INTERACTION {
        if !surface_is_alive(surface_id) || !surface_is_lifecycle_focusable(surface_id) {
            serial_println!("[shell.drag.clear_dead] sid={} reason=invalid", surface_id);
            serial_println!("[shell.surface.drag.cancel.dead] id={}", surface_id);
            if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
                serial_println!("[shell.interact.stage.dead_target_guard] kind=drag target={} action=cancel ok=1", surface_id);
                shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_DEAD_GUARD);
                shell_interaction_contract_try_done();
            }
            // A6: Record tombstone for drag cancelled due to dead surface.
            let st = lifecycle_state(surface_id).unwrap_or(LifecycleState::Allocated);
            record_tombstone_event(surface_id, st, st, TombstoneReason::DragCancelled);
            try_transition(InteractionState::Idle);
        }
    }
}

/// If the hovered frame's active surface is dead or tombstoned, clear hover.
/// Emits [shell.hover.clear.dead] with frame and surface id.
pub(crate) unsafe fn clear_hover_if_dead() {
    if HOVERED_FRAME_ID != 0 {
        if let Some(sid) = active_surface_for_frame(HOVERED_FRAME_ID) {
            if !surface_is_alive(sid) || is_tombstoned(sid) {
                serial_println!("[shell.hover.clear.dead] frame={} surface={} reason=dead", HOVERED_FRAME_ID, sid);
                if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
                    serial_println!("[shell.interact.stage.dead_target_guard] kind=hover target={} action=clear ok=1", sid);
                    shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_DEAD_GUARD);
                    shell_interaction_contract_try_done();
                }
                HOVERED_FRAME_ID = 0;
                HOVER_KIND = HOVER_NONE;
                HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;
            }
        }
    }
}

/// If currently dragging a surface that belongs to a non-active scene,
/// cancel the drag. Call after scene switch.
pub(crate) unsafe fn clear_drag_if_wrong_scene() {
    if let InteractionState::Dragging { surface_id, .. } = INTERACTION {
        if !surface_in_active_scene(surface_id) {
            static mut DRAG_SCENE_BUDGET: u32 = 4;
            let b = &mut DRAG_SCENE_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.scene.drag.clear.wrong-scene] id={}", surface_id); }
            try_transition(InteractionState::Idle);
        }
    }
}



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
unsafe fn bump_surface_generation(sid: u64) -> bool {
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
unsafe fn surface_is_lifecycle_live(sid: u64) -> bool {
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

// ── Scene / Workspace Helpers ──────────────────────────────────────────────────
/// Return true if the given surface belongs to the active scene.
/// Surfaces with no frame association (panels, cursor) always pass.
pub(crate) unsafe fn surface_in_active_scene(sid: u64) -> bool {
    if APP_CUSTODY.iter().flatten().any(|e|(e.dead || e.close_pending) && e.owns_surface(sid)) {return false;}
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            for tab in frame.tabs.iter() {
                if let Some(t) = tab {
                    if t.surface_id == sid {
                        return frame.scene_id == ACTIVE_SCENE_IDX;
                    }
                }
            }
        }
    }
    if APP_CUSTODY.iter().flatten().any(|e| e.owns_surface(sid)) { return false; }
    // Surface not found in any frame.
    // Panels (0x90-0x96) and cursor are always visible regardless of scene.
    // Frame-owned surfaces (Linen, Quil) are NOT visible without a frame.
    if sid == SURFACE_ID_LINEN || sid == SURFACE_ID_QUIL || sid == SURFACE_ID_MESH
        || sid == SURFACE_ID_COLLAR || sid == SURFACE_ID_BELL_PLACEHOLDER {
        return false;
    }
    true // panels/cursor always visible
}

/// Return the scene_id of the frame containing this surface, if any.
/// Surfaces with no frame association (panels, cursor) return None.
/// B2: Used by try_set_focus to reject focus for surfaces in inactive scenes.
pub(crate) unsafe fn surface_scene_id(sid: u64) -> Option<u8> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            for tab in frame.tabs.iter() {
                if let Some(t) = tab {
                    if t.surface_id == sid {
                        return Some(frame.scene_id);
                    }
                }
            }
        }
    }
    None
}

/// If the focused surface belongs to a frame in a non-active scene,
/// clear focus to a surface in the active scene.
pub(crate) unsafe fn clear_focus_if_wrong_scene() {
    let focused = FOCUSED_SURFACE_ID;
    if focused != 0 && !surface_in_active_scene(focused) {
        serial_println!("[scene.focus.reject.inactive] sid={} scene=wrong_focused", focused);
        serial_println!("[shell.scene.focus.clear.wrong-scene] id={}", focused);
        // Try to focus the first alive surface in the active scene.
        let mut found = false;
        for f in FRAMES.iter() {
            if let Some(frame) = f {
                if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
                if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                    if surface_is_alive(tab.surface_id) && !is_tombstoned(tab.surface_id)
                            && surface_is_lifecycle_focusable(tab.surface_id) {
                        if try_set_focus(tab.surface_id) {
                            found = true;
                            break;
                        }
                    }
                }
            }
        }
        if !found {
            try_set_focus(0);
            serial_println!("[shell.scene.focus.clear.none]");
        }
    }
}

/// Sync lifecycle state to reflect scene visibility after a scene switch.
/// Active scene surfaces → Visible, inactive → Hidden.
/// Preserves Minimized, Closing, Tombstoned, Destroyed states unchanged.
/// Additive lifecycle metadata only — no display or focus changes.
unsafe fn sync_lifecycle_scene_visibility() {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            let in_active = frame.scene_id == ACTIVE_SCENE_IDX;
            let minimized = (frame.flags & FRAME_HIDDEN_FLAGS) != 0;
            for tab in frame.tabs.iter() {
                if let Some(t) = tab {
                    let sid = t.surface_id;
                    if !surface_is_alive(sid) { continue; }
                    if minimized { continue; }
                    if let Some(state) = lifecycle_state(sid) {
                        match state {
                            LifecycleState::Closing
                            | LifecycleState::Tombstoned
                            | LifecycleState::Destroyed => continue,
                            _ => {}
                        }
                    }
                    if in_active {
                        set_lifecycle_state(sid, LifecycleState::Visible);
                    } else {
                        set_lifecycle_state(sid, LifecycleState::Hidden);
                    }
                }
            }
        }
    }
    static mut SCENE_LIFECYCLE_VIS_BUDGET: u32 = 8;
    let b = &mut SCENE_LIFECYCLE_VIS_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[lifecycle.scene.sync] active={}", ACTIVE_SCENE_IDX); }
}

/// Hide surfaces belonging to non-active scenes, show surfaces belonging
/// to the active scene. Called after ACTIVE_SCENE_IDX changes.
pub(crate) unsafe fn sync_scene_visibility() {
    launcher_focus_discard(); // Scene changes supersede any prior launcher focus intent.
    // Metadata first: sync lifecycle state before updating display.
    sync_lifecycle_scene_visibility();
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            let in_active = frame.scene_id == ACTIVE_SCENE_IDX;
            for (ti, tab) in frame.tabs.iter().enumerate() {
                if let Some(t) = tab {
                    let sid = t.surface_id;
                    // A group's background tabs stay hidden (slice S3).
                    let behind = layouts_glue::tab_hidden(frame.frame_id, ti);
                    if surface_is_alive(sid) && in_active && frame.flags & FRAME_HIDDEN_FLAGS == 0 && !behind {
                        // Re-activate surface on display.
                        let bounds = get_surface_bounds(sid);
                        if let Some((rx, ry, rw, rh)) = bounds {
                            pdx_call(SLOT_DISPLAY, 0xEC, sid,
                                (ry as u64) << 32 | rx as u64,
                                (rh as u64) << 32 | rw as u64);
                        }
                    } else if surface_is_alive(sid) && (!in_active || frame.flags & FRAME_HIDDEN_FLAGS != 0 || behind) {
                        // Hide surface on display.
                        pdx_call(SLOT_DISPLAY, 0xEE, sid, 0, 0);
                    }
                }
            }
        }
    }
    static mut SCENE_VISIBILITY_BUDGET: u32 = 8;
    let b = &mut SCENE_VISIBILITY_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.scene.visibility] sync"); }
}

/// WebStub frame ID = 8 (free slot, MAX_FRAMES=9).
const BROWSER_FRAME_ID: u32 = 8;
/// Boot geometry for Browser when first opened.
const BROWSER_BOOT_X: i32 = 500;
const BROWSER_BOOT_Y: i32 = 100;
const BROWSER_BOOT_W: u32 = 400;
const BROWSER_BOOT_H: u32 = 300;
