// SPDX-License-Identifier: GPL-3.0-only
//! Linen, Quil, Mesh, Collar, and Bell surface control helpers.

#[allow(unused_imports)]
use crate::*;

// ── Linen Surface Control Helpers (LINEN_SURFACE_CONTROL_V1) ──────────────
// Make Linen a first-class shell-managed surface under Scene/Frame/Tab/Tiling.
// Linen frame is created lazily (not at boot) to preserve boot visual.

/// Frame ID reserved for Linen's ShellFrame.
pub(crate) const LINEN_FRAME_ID: u32 = 2;
/// Boot geometry for Linen when first opened (matches Linen's hardcoded 0xEC args).
pub(crate) const LINEN_BOOT_X: i32 = 900;
pub(crate) const LINEN_BOOT_Y: i32 = 500;
pub(crate) const LINEN_BOOT_W: u32 = 300;
pub(crate) const LINEN_BOOT_H: u32 = 150;

/// Ensure a ShellFrame exists for Linen in an empty FRAMES slot, assigned to
/// the active scene. Returns the frame_id if created/found, or 0 if no slot.
/// Does NOT change visibility or tiling — caller decides that.
pub(crate) unsafe fn ensure_linen_frame() -> Option<u32> {
    // Check if Linen frame already exists.
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == LINEN_FRAME_ID {
                return Some(LINEN_FRAME_ID);
            }
        }
    }
    // Find an empty slot.
    for (slot_idx, slot) in FRAMES.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(ShellFrame {
                frame_id: LINEN_FRAME_ID,
                active_tab: 0,
                tab_count: 1,
                tabs: {
                    let mut t: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                        [None; MAX_TABS_PER_FRAME as usize];
                    t[0] = Some(ShellTab {
                        surface_id: SURFACE_ID_LINEN,
                        title_id: 0,
                        flags: 0,
                    });
                    t
                },
                scene_id: ACTIVE_SCENE_IDX,
                flags: FRAME_FLAG_TOP_BAR, // top bar ON by default
                normal_x: LINEN_BOOT_X,
                normal_y: LINEN_BOOT_Y,
                normal_w: LINEN_BOOT_W,
                normal_h: LINEN_BOOT_H,
            });
            serial_println!("[linen.placeholder.attach.frame] frame={} scene={} slot={}", LINEN_FRAME_ID, ACTIVE_SCENE_IDX, slot_idx);
            serial_println!("[linen.placeholder.attach.tab] frame={} tab=0 surface={}", LINEN_FRAME_ID, SURFACE_ID_LINEN);
            send_frame_tab_info(LINEN_FRAME_ID);
            static mut LINEN_CREATE_BUDGET: u32 = 4;
            let b = &mut LINEN_CREATE_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.linen.frame.create] frame={} slot={}", LINEN_FRAME_ID, slot_idx); }
            return Some(LINEN_FRAME_ID);
        }
    }
    // No empty slot — log and fail.
    static mut LINEN_NOSLOT_BUDGET: u32 = 4;
    let b = &mut LINEN_NOSLOT_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.linen.frame.reject] reason=no_slot"); }
    None
}

/// Open Linen in the active scene: ensure frame exists, un-minimize, position,
/// focus, and tile. If Linen is already visible in the active scene, focuses it.
/// Returns true if Linen became visible/focused.
pub(crate) unsafe fn open_linen_in_active_scene() -> bool {
    // Coalesce refreshes and consume the rescan acknowledgment before metadata.
    // Input and lifecycle traffic continue through the ordinary dispatcher.
    LINEN_ASYNC.refresh(true);
    LINEN_REMOTE_FETCHED = true;
    serial_println!("[shell.linen.rescan.sent] ok=1");
    // Paint the previous complete table immediately; completion repaints once.
    linen_paint_surface();
    // D1: duplicate guard — if Linen already visible in active scene, reject open.
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == LINEN_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                serial_println!("[linen.placeholder.reject.duplicate] frame={} scene={}", LINEN_FRAME_ID, ACTIVE_SCENE_IDX);
                // Focus existing Linen instead.
                if let Some(sid) = active_surface_for_frame(LINEN_FRAME_ID) {
                    if try_set_focus(sid) {
                        serial_println!("[linen.placeholder.focus] frame={} sid={}", LINEN_FRAME_ID, sid);
                    }
                }
                linen_paint_surface_fast();
                serial_println!("[linen.open.nonblocking] path=duplicate_focus ok=1 reason=fast_paint");
                return true;
            }
        }
    }

    let fid = match ensure_linen_frame() {
        Some(f) => f,
        None => return false,
    };

    // Update frame scene to current active scene.
    for f in FRAMES.iter_mut() {
        if let Some(frame) = f {
            if frame.frame_id == fid {
                frame.scene_id = ACTIVE_SCENE_IDX;
                break;
            }
        }
    }

    if frame_is_minimized(fid) {
        // Restore (un-minimize) to make visible.
        if !restore_minimized_frame(fid) {
            return false;
        }
    } else if frame_is_zoomed(fid) {
        // Already visible and zoomed — just ensure focus.
    } else {
        // Already visible in tiling — ensure focus and re-tile.
        let sid = match active_surface_for_frame(fid) {
            Some(s) => s,
            None => return false,
        };
        // Ensure surface is shown on display (0xEC upsert).
        if surface_is_alive(sid) {
            pdx_call(SLOT_DISPLAY, 0xEC, sid,
                (LINEN_BOOT_Y as u64) << 32 | LINEN_BOOT_X as u64,
                (LINEN_BOOT_H as u64) << 32 | LINEN_BOOT_W as u64);
        }
        tile_active_scene_frames();
        try_set_focus(sid);
    }

    // Focus Linen's surface.
    if let Some(sid) = active_surface_for_frame(fid) {
        try_set_focus(sid);
        serial_println!("[linen.placeholder.focus] frame={} sid={}", fid, sid);
    }

    serial_println!("[linen.placeholder.open] frame={}", fid);
    serial_println!("[linen.object_table.ready] count={}", linen_object_count());
    linen_paint_surface_fast();
    serial_println!("[linen.open.nonblocking] path=open_scene ok=1 reason=fast_paint");
    snap_capture_layout();
    static mut LINEN_OPEN_BUDGET: u32 = 4;
    let b = &mut LINEN_OPEN_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.linen.open] frame={}", fid); }
    true
}

/// Focus Linen if it is already open (frame exists and not minimized in active
/// scene). If Linen is not open, call open_linen_in_active_scene().
/// Returns true if focus was set.
pub(crate) unsafe fn focus_or_open_linen() -> bool {
    // Check if Linen frame exists and is visible in active scene.
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == LINEN_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                if let Some(sid) = active_surface_for_frame(LINEN_FRAME_ID) {
                    if try_set_focus(sid) {
                        static mut LINEN_FOCUS_BUDGET: u32 = 4;
                        let b = &mut LINEN_FOCUS_BUDGET;
                        if *b > 0 { *b -= 1; serial_println!("[shell.linen.focus] frame={}", LINEN_FRAME_ID); }
                        return true;
                    }
                }
            }
        }
    }
    // Not visible — open it.
    open_linen_in_active_scene()
}

/// Toggle Linen visibility in the active scene. If Linen frame exists and is
/// not minimized, minimize it. Otherwise open/un-minimize it.
/// Returns true if state changed.
pub(crate) unsafe fn toggle_linen() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == LINEN_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                // Linen visible — minimize it.
                if minimize_frame(LINEN_FRAME_ID) {
                    static mut LINEN_TOGGLE_BUDGET: u32 = 4;
                    let b = &mut LINEN_TOGGLE_BUDGET;
                    if *b > 0 { *b -= 1; serial_println!("[shell.linen.toggle.minimize] frame={}", LINEN_FRAME_ID); }
                    return true;
                }
                return false;
            }
        }
    }
    // Linen not visible — open it.
    open_linen_in_active_scene()
}

/// Return Linen's frame_id, if its frame exists.
pub(crate) unsafe fn linen_frame_id() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == LINEN_FRAME_ID {
                return Some(LINEN_FRAME_ID);
            }
        }
    }
    None
}

// ── Quil Surface Control Helpers ──────────────────────────────────────────
// Quil is a first-class shell-managed app surface matching Linen control pattern.
// Frame is created lazily (not at boot) to preserve boot visual.

/// Frame ID reserved for Quil's ShellFrame.
pub(crate) const QUIL_FRAME_ID: u32 = 3;
/// Boot geometry for Quil when first opened.
pub(crate) const QUIL_BOOT_X: i32 = 100;
pub(crate) const QUIL_BOOT_Y: i32 = 100;
pub(crate) const QUIL_BOOT_W: u32 = 640;
pub(crate) const QUIL_BOOT_H: u32 = 480;

/// Fill color for the Quil visual placeholder surface (dark slate blue-gray).
/// Used via 0xEF opcode to sexdisplay when no real Quil server exists.
pub(crate) const QUIL_PLACEHOLDER_COLOR: u32 = 0x0018202E;

/// Ensure a ShellFrame exists for Quil in an empty FRAMES slot, assigned to
/// the active scene. Returns the frame_id if created/found, or 0 if no slot.
/// Does NOT change visibility or tiling — caller decides that.
pub(crate) unsafe fn ensure_quil_frame() -> Option<u32> {
    if APP_CUSTODY.iter().flatten().any(|e| (e.dead || e.close_pending) && e.owns_surface(201)) { return None; }
    // Check if Quil frame already exists.
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == QUIL_FRAME_ID {
                return Some(QUIL_FRAME_ID);
            }
        }
    }
    // Find an empty slot.
    for (slot_idx, slot) in FRAMES.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(ShellFrame {
                frame_id: QUIL_FRAME_ID,
                active_tab: 0,
                tab_count: 1,
                tabs: {
                    let mut t: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                        [None; MAX_TABS_PER_FRAME as usize];
                    t[0] = Some(ShellTab {
                        surface_id: SURFACE_ID_QUIL,
                        title_id: 0,
                        flags: 0,
                    });
                    t
                },
                scene_id: ACTIVE_SCENE_IDX,
                flags: FRAME_FLAG_TOP_BAR, // top bar ON by default
                normal_x: QUIL_BOOT_X,
                normal_y: QUIL_BOOT_Y,
                normal_w: QUIL_BOOT_W,
                normal_h: QUIL_BOOT_H,
            });
            serial_println!("[quil.placeholder.attach.frame] frame={} scene={} slot={}", QUIL_FRAME_ID, ACTIVE_SCENE_IDX, slot_idx);
            serial_println!("[quil.placeholder.attach.tab] frame={} tab=0 surface={}", QUIL_FRAME_ID, SURFACE_ID_QUIL);
            send_frame_tab_info(QUIL_FRAME_ID);
            static mut QUIL_CREATE_BUDGET: u32 = 4;
            let b = &mut QUIL_CREATE_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.quil.frame.create] frame={} slot={}", QUIL_FRAME_ID, slot_idx); }
            return Some(QUIL_FRAME_ID);
        }
    }
    // No empty slot — log and fail.
    static mut QUIL_NOSLOT_BUDGET: u32 = 4;
    let b = &mut QUIL_NOSLOT_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.quil.frame.reject] reason=no_slot"); }
    None
}

/// Open Quil in the active scene: ensure frame exists, un-minimize, position,
/// focus, and tile. If Quil is already visible in the active scene, focuses it.
/// Returns true if Quil became visible/focused.
/// Dispatch app open by surface ID. Used by OP_SHELL_LAUNCH_REQUEST handler.
pub(crate) unsafe fn open_app_in_active_scene_by_sid(sid: u64) {
    match sid {
        200 => { open_linen_in_active_scene(); }
        201 => { open_quil_in_active_scene();   }
        202 => {
            // WebStub placeholder — no surface exists yet
            serial_println!("[browser.placeholder.open] app=WebStub sid=205 network=0 engine=0 fetched=0 parsed=0 ok=0 reason=no_surface_placeholder_only");
            serial_println!("[browser.placeholder.truth] focusable=0 launch_exec=1 lifecycle=placeholder_requested network=0 engine=0 ok=1 reason=honest_no_surface");
        }
        _ => {}
    }
}

pub(crate) unsafe fn open_quil_in_active_scene() -> bool {
    let Ok(instance)=quil_activation_info(false) else{return false};
    if instance.state==1 {
        launcher_focus_discard();
        let Ok(active)=quil_activation_info(true) else{return false};
        // Query replay through the same immutable grant. It must never enqueue
        // another task or remap private pages, even if UI execution repeats.
        if quil_activation_info(true)!=Ok(active){return false}
        let row=app_catalog::by_surface(active.successor,active.surface).expect("ACTIVATED_CATALOG_SUBJECT");
        let previous=app_catalog::predecessor(row).expect("ACTIVATED_CATALOG_PREDECESSOR");
        let predecessor=previous.target;let stale_slot=previous.route_slot;
        assert_eq!(raw_pdx_call(stale_slot,OP_QUIL_PING,0,0,0).0,sex_pdx::ERR_SERVICE_NOT_READY);
        sex_pdx::serial_record!("[app.activation.negative] stale_predecessor_route=denied duplicate_activation=receipt ok=1");
        sex_pdx::serial_record!("[shell.app.relaunch] predecessor={} successor={} task={} surface={} receipt_replayed=1",predecessor,active.successor,active.task,active.surface);
        launcher_action_record(active.successor,active.surface,launcher::LiveAction::Open,ACTIVE_SCENE_IDX,true,true);
        return true; // app registration event completes focus asynchronously
    }
    if instance.state==2 {
        if let Some(result)=launcher_focus_existing(instance.successor,instance.surface,None){return result}
        return true; // activation accepted; registration still in flight
    }
    if instance.state==3 || !native_launcher_status(9).0{return false}
    if let Some(result)=launcher_focus_existing(9,SURFACE_ID_QUIL,None){return result}

    let fid = match ensure_quil_frame() {
        Some(f) => f,
        None => return false,
    };

    // Update frame scene to current active scene.
    for f in FRAMES.iter_mut() {
        if let Some(frame) = f {
            if frame.frame_id == fid {
                frame.scene_id = ACTIVE_SCENE_IDX;
                break;
            }
        }
    }

    if frame_is_minimized(fid) {
        if !restore_minimized_frame(fid) {
            return false;
        }
        static mut QUIL_RESTORE_BUDGET: u32 = 8;
        let b = &mut QUIL_RESTORE_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.quil.lifecycle.restore] frame={}", fid); }
    } else if frame_is_zoomed(fid) {
        // Already visible and zoomed — ensure focus.
    } else {
        // Already visible in tiling — ensure focus and re-tile.
        let sid = match active_surface_for_frame(fid) {
            Some(s) => s,
            None => return false,
        };
        if surface_is_alive(sid) {
            pdx_call(SLOT_DISPLAY, 0xEC, sid,
                (QUIL_BOOT_Y as u64) << 32 | QUIL_BOOT_X as u64,
                (QUIL_BOOT_H as u64) << 32 | QUIL_BOOT_W as u64);
        }
        tile_active_scene_frames();
    }


    // Ensure Quil placeholder fill rect is set on every open (covers the
    // restore-from-minimized path where tile_visible_frames() is not called).
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_QUIL, 0,
        (QUIL_PLACEHOLDER_COLOR as u64) << 32 | ((SURFACE_201_H as u64) << 16) | SURFACE_201_W as u64);

    // V1D: Route proof — ping Quil PD to confirm shell→Quil PDX path.
    pdx_call(SLOT_QUIL, OP_QUIL_PING, 0, 0, 0);
    static mut QUIL_ROUTE_BUDGET: u32 = 8;
    let b = &mut QUIL_ROUTE_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.quil.route.ping] fid={}", fid); }

    serial_println!("[quil.placeholder.open] frame={}", fid);
    serial_println!("[quil.buffer_table.ready] count={}", quil_buffer_count());
    // K3: Render buffer list header + proof-marker rows on every open.
    quil_render_buffer_list();
    snap_capture_layout();
    static mut QUIL_OPEN_BUDGET: u32 = 4;
    let b = &mut QUIL_OPEN_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.quil.open] frame={}", fid); }
    launcher_focus_existing(9,SURFACE_ID_QUIL,Some(launcher::LiveAction::Open)).unwrap_or(false)
}

/// Focus Quil if it is already open (frame exists and not minimized in active
/// scene). If Quil is not open, call open_quil_in_active_scene().
/// Returns true if focus was set.
pub(crate) unsafe fn focus_or_open_quil() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == QUIL_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                if let Some(sid) = active_surface_for_frame(QUIL_FRAME_ID) {
                    if try_set_focus(sid) {
                        static mut QUIL_FOCUS_BUDGET: u32 = 4;
                        let b = &mut QUIL_FOCUS_BUDGET;
                        if *b > 0 { *b -= 1; serial_println!("[shell.quil.focus] frame={}", QUIL_FRAME_ID); }
                        return true;
                    }
                }
            }
        }
    }
    open_quil_in_active_scene()
}

/// Toggle Quil visibility in the active scene. If Quil frame exists and is
/// not minimized, minimize it. Otherwise open/un-minimize it.
/// Returns true if state changed.
pub(crate) unsafe fn toggle_quil() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == QUIL_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                if minimize_frame(QUIL_FRAME_ID) {
                    static mut QUIL_TOGGLE_BUDGET: u32 = 4;
                    let b = &mut QUIL_TOGGLE_BUDGET;
                    if *b > 0 { *b -= 1; serial_println!("[shell.quil.lifecycle.minimize] frame={}", QUIL_FRAME_ID); }
                    return true;
                }
                return false;
            }
        }
    }
    open_quil_in_active_scene()
}

/// Return Quil's frame_id, if its frame exists.
pub(crate) unsafe fn quil_frame_id() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == QUIL_FRAME_ID {
                return Some(QUIL_FRAME_ID);
            }
        }
    }
    None
}

// ── Mesh Surface Control Helpers ──────────────────────────────────────────
// Mesh = diagnostic capability graph placeholder.
// Mirrors Linen/Quil placeholder pattern. No live graph yet.

/// Frame ID reserved for Mesh's ShellFrame.
pub(crate) const MESH_FRAME_ID: u32 = 4;
/// Boot geometry for Mesh when first opened.
pub(crate) const MESH_BOOT_X: i32 = 200;
pub(crate) const MESH_BOOT_Y: i32 = 100;
pub(crate) const MESH_BOOT_W: u32 = 640;
pub(crate) const MESH_BOOT_H: u32 = 480;

/// Fill color for the Mesh visual placeholder surface (amber/diagnostic).
pub(crate) const MESH_PLACEHOLDER_COLOR: u32 = 0x00383010;
/// Header bar height for the Mesh fact list, in pixels.
pub(crate) const MESH_LIST_HEADER_H: u32 = 28;
/// Height of each fact row in the Mesh list, in pixels.
pub(crate) const MESH_LIST_ROW_H: u32 = 26;
/// Gap between row fill rects in the Mesh list, in pixels.
pub(crate) const MESH_LIST_ROW_GAP: u32 = 2;
/// Max rows with visual fill rects. Header takes rect_index=0; rows get 1-7.
pub(crate) const MESH_LIST_ROW_RECTS: u8 = 7;

/// Currently selected visible row index in the Mesh fact list.
/// 0 = newest fact row. Repaired during render if ring shrinks.
pub(crate) static mut MESH_SELECTED_ROW: u8 = 0;

/// Ensure a ShellFrame exists for Mesh in an empty FRAMES slot, assigned to
/// the active scene. Returns the frame_id if created/found, or 0 if no slot.
pub(crate) unsafe fn ensure_mesh_frame() -> Option<u32> {
    // Check if Mesh frame already exists.
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == MESH_FRAME_ID {
                return Some(MESH_FRAME_ID);
            }
        }
    }
    for (slot_idx, slot) in FRAMES.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(ShellFrame {
                frame_id: MESH_FRAME_ID,
                active_tab: 0,
                tab_count: 1,
                tabs: {
                    let mut t: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                        [None; MAX_TABS_PER_FRAME as usize];
                    t[0] = Some(ShellTab {
                        surface_id: SURFACE_ID_MESH,
                        title_id: 0,
                        flags: 0,
                    });
                    t
                },
                scene_id: ACTIVE_SCENE_IDX,
                flags: FRAME_FLAG_TOP_BAR, // top bar ON by default
                normal_x: MESH_BOOT_X,
                normal_y: MESH_BOOT_Y,
                normal_w: MESH_BOOT_W,
                normal_h: MESH_BOOT_H,
            });
            serial_println!("[mesh.placeholder.attach.frame] frame={} scene={} slot={}", MESH_FRAME_ID, ACTIVE_SCENE_IDX, slot_idx);
            serial_println!("[mesh.placeholder.attach.tab] frame={} tab=0 surface={}", MESH_FRAME_ID, SURFACE_ID_MESH);
            static mut MESH_CREATE_BUDGET: u32 = 4;
            let b = &mut MESH_CREATE_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.mesh.frame.create] frame={} slot={}", MESH_FRAME_ID, slot_idx); }
            return Some(MESH_FRAME_ID);
        }
    }
    // No empty slot — log and fail.
    static mut MESH_NOSLOT_BUDGET: u32 = 4;
    let b = &mut MESH_NOSLOT_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.mesh.frame.reject] reason=no_slot"); }
    None
}

/// Open Mesh in the active scene: ensure frame exists, un-minimize, position,
/// focus, and tile. If Mesh is already visible in the active scene, focuses it.
/// Returns true if Mesh became visible/focused.
pub(crate) unsafe fn open_mesh_in_active_scene() -> bool {
    // I1: duplicate guard — if Mesh already visible in active scene, reject open.
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == MESH_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_HIDDEN_FLAGS) == 0
            {
                serial_println!("[mesh.placeholder.reject.duplicate] frame={} scene={}", MESH_FRAME_ID, ACTIVE_SCENE_IDX);
                // Focus existing Mesh instead.
                if let Some(sid) = active_surface_for_frame(MESH_FRAME_ID) {
                    if try_set_focus(sid) {
                        serial_println!("[mesh.placeholder.focus] frame={} sid={}", MESH_FRAME_ID, sid);
                    }
                }
                return true;
            }
        }
    }

    let fid = match ensure_mesh_frame() {
        Some(f) => f,
        None => return false,
    };

    // Update frame scene to current active scene.
    for f in FRAMES.iter_mut() {
        if let Some(frame) = f {
            if frame.frame_id == fid {
                frame.scene_id = ACTIVE_SCENE_IDX;
                break;
            }
        }
    }

    if frame_is_minimized(fid) {
        if !restore_minimized_frame(fid) {
            return false;
        }
        static mut MESH_RESTORE_BUDGET: u32 = 8;
        let b = &mut MESH_RESTORE_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.mesh.lifecycle.restore] frame={}", fid); }
    } else if frame_is_zoomed(fid) {
        // Already visible and zoomed — ensure focus.
    } else {
        // Already visible in tiling — ensure focus and re-tile.
        let sid = match active_surface_for_frame(fid) {
            Some(s) => s,
            None => return false,
        };
        if surface_is_alive(sid) {
            pdx_call(SLOT_DISPLAY, 0xEC, sid,
                (MESH_BOOT_Y as u64) << 32 | MESH_BOOT_X as u64,
                (MESH_BOOT_H as u64) << 32 | MESH_BOOT_W as u64);
        }
        tile_active_scene_frames();
        try_set_focus(sid);
    }

    if let Some(sid) = active_surface_for_frame(fid) {
        try_set_focus(sid);
        serial_println!("[mesh.placeholder.focus] frame={} sid={}", fid, sid);
    }

    // N4: Render Mesh fact list (replaces old single-fill placeholder).
    mesh_render_fact_list();

    serial_println!("[mesh.placeholder.open] frame={}", fid);
    // J6: Emit diagnostic link facts every time Mesh opens.
    mesh_emit_linen_quil_links();
    snap_capture_layout();
    static mut MESH_OPEN_BUDGET: u32 = 4;
    let b = &mut MESH_OPEN_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.mesh.open] frame={}", fid); }
    true
}

/// Focus Mesh if it is already open (frame exists and not minimized in active
/// scene). If Mesh is not open, call open_mesh_in_active_scene().
pub(crate) unsafe fn focus_or_open_mesh() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == MESH_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_HIDDEN_FLAGS) == 0
            {
                if let Some(sid) = active_surface_for_frame(MESH_FRAME_ID) {
                    if try_set_focus(sid) {
                        static mut MESH_FOCUS_BUDGET: u32 = 4;
                        let b = &mut MESH_FOCUS_BUDGET;
                        if *b > 0 { *b -= 1; serial_println!("[shell.mesh.focus] frame={}", MESH_FRAME_ID); }
                        return true;
                    }
                }
            }
        }
    }
    open_mesh_in_active_scene()
}

/// Toggle Mesh visibility in the active scene. If Mesh frame exists and is
/// not minimized, minimize it. Otherwise open/un-minimize it.
pub(crate) unsafe fn toggle_mesh() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == MESH_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_HIDDEN_FLAGS) == 0
            {
                if minimize_frame(MESH_FRAME_ID) {
                    static mut MESH_TOGGLE_BUDGET: u32 = 4;
                    let b = &mut MESH_TOGGLE_BUDGET;
                    if *b > 0 { *b -= 1; serial_println!("[shell.mesh.lifecycle.minimize] frame={}", MESH_FRAME_ID); }
                    return true;
                }
                return false;
            }
        }
    }
    open_mesh_in_active_scene()
}

// ── Collar Surface Control Helpers ─────────────────────────────────────────
// Collar = authority wallet placeholder.
// Mirrors Linen/Quil/Mesh placeholder pattern. No real grants yet.

/// Frame ID reserved for Collar's ShellFrame.
pub(crate) const COLLAR_FRAME_ID: u32 = 5;
/// Boot geometry for Collar when first opened.
pub(crate) const COLLAR_BOOT_X: i32 = 300;
pub(crate) const COLLAR_BOOT_Y: i32 = 100;
pub(crate) const COLLAR_BOOT_W: u32 = 640;
pub(crate) const COLLAR_BOOT_H: u32 = 480;

/// Fill color for the Collar visual placeholder surface (muted teal/authority).
pub(crate) const COLLAR_PLACEHOLDER_COLOR: u32 = 0x00204038;

/// Ensure a ShellFrame exists for Collar in an empty FRAMES slot, assigned to
/// the active scene. Returns the frame_id if created/found, or 0 if no slot.
pub(crate) unsafe fn ensure_collar_frame() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == COLLAR_FRAME_ID {
                return Some(COLLAR_FRAME_ID);
            }
        }
    }
    for (slot_idx, slot) in FRAMES.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(ShellFrame {
                frame_id: COLLAR_FRAME_ID,
                active_tab: 0,
                tab_count: 1,
                tabs: {
                    let mut t: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                        [None; MAX_TABS_PER_FRAME as usize];
                    t[0] = Some(ShellTab {
                        surface_id: SURFACE_ID_COLLAR,
                        title_id: 0,
                        flags: 0,
                    });
                    t
                },
                scene_id: ACTIVE_SCENE_IDX,
                flags: FRAME_FLAG_TOP_BAR,
                normal_x: COLLAR_BOOT_X,
                normal_y: COLLAR_BOOT_Y,
                normal_w: COLLAR_BOOT_W,
                normal_h: COLLAR_BOOT_H,
            });
            serial_println!("[collar.placeholder.attach.frame] frame={} scene={} slot={}", COLLAR_FRAME_ID, ACTIVE_SCENE_IDX, slot_idx);
            serial_println!("[collar.placeholder.attach.tab] frame={} tab=0 surface={}", COLLAR_FRAME_ID, SURFACE_ID_COLLAR);
            static mut COLLAR_CREATE_BUDGET: u32 = 4;
            let b = &mut COLLAR_CREATE_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.collar.frame.create] frame={} slot={}", COLLAR_FRAME_ID, slot_idx); }
            return Some(COLLAR_FRAME_ID);
        }
    }
    static mut COLLAR_NOSLOT_BUDGET: u32 = 4;
    let b = &mut COLLAR_NOSLOT_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.collar.frame.reject] reason=no_slot"); }
    None
}

/// Open Collar in the active scene: ensure frame exists, un-minimize, position,
/// focus, and tile. If Collar is already visible in the active scene, focuses it.
pub(crate) unsafe fn open_collar_in_active_scene() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == COLLAR_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                serial_println!("[collar.placeholder.reject.duplicate] frame={} scene={}", COLLAR_FRAME_ID, ACTIVE_SCENE_IDX);
                if let Some(sid) = active_surface_for_frame(COLLAR_FRAME_ID) {
                    if try_set_focus(sid) {
                        serial_println!("[collar.placeholder.focus] frame={} sid={}", COLLAR_FRAME_ID, sid);
                    }
                }
                return true;
            }
        }
    }

    let fid = match ensure_collar_frame() {
        Some(f) => f,
        None => return false,
    };

    for f in FRAMES.iter_mut() {
        if let Some(frame) = f {
            if frame.frame_id == fid {
                frame.scene_id = ACTIVE_SCENE_IDX;
                break;
            }
        }
    }

    if frame_is_minimized(fid) {
        if !restore_minimized_frame(fid) {
            return false;
        }
        static mut COLLAR_RESTORE_BUDGET: u32 = 8;
        let b = &mut COLLAR_RESTORE_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.collar.lifecycle.restore] frame={}", fid); }
    } else if frame_is_zoomed(fid) {
    } else {
        let sid = match active_surface_for_frame(fid) {
            Some(s) => s,
            None => return false,
        };
        if surface_is_alive(sid) {
            pdx_call(SLOT_DISPLAY, 0xEC, sid,
                (COLLAR_BOOT_Y as u64) << 32 | COLLAR_BOOT_X as u64,
                (COLLAR_BOOT_H as u64) << 32 | COLLAR_BOOT_W as u64);
        }
        tile_active_scene_frames();
        try_set_focus(sid);
    }

    if let Some(sid) = active_surface_for_frame(fid) {
        try_set_focus(sid);
        serial_println!("[collar.placeholder.focus] frame={} sid={}", fid, sid);
    }

    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_COLLAR, 0,
        (COLLAR_PLACEHOLDER_COLOR as u64) << 32 | ((SURFACE_203_H as u64) << 16) | SURFACE_203_W as u64);
    // BIG_APP_SPRINT_V2: live grants list text over the fill.
    collar_render_grants_text();

    serial_println!("[collar.placeholder.open] frame={}", fid);
    snap_capture_layout();
    static mut COLLAR_OPEN_BUDGET: u32 = 4;
    let b = &mut COLLAR_OPEN_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.collar.open] frame={}", fid); }
    true
}

/// Focus Collar if it is already open. If not, open it.
pub(crate) unsafe fn focus_or_open_collar() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == COLLAR_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                if let Some(sid) = active_surface_for_frame(COLLAR_FRAME_ID) {
                    if try_set_focus(sid) {
                        static mut COLLAR_FOCUS_BUDGET: u32 = 4;
                        let b = &mut COLLAR_FOCUS_BUDGET;
                        if *b > 0 { *b -= 1; serial_println!("[shell.collar.focus] frame={}", COLLAR_FRAME_ID); }
                        return true;
                    }
                }
            }
        }
    }
    open_collar_in_active_scene()
}

/// Toggle Collar visibility. Minimize if visible, open if not.
pub(crate) unsafe fn toggle_collar() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == COLLAR_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                if minimize_frame(COLLAR_FRAME_ID) {
                    COLLAR_OVERLAY_ENABLED = false;
                    serial_println!("[collar.overlay.toggle] enabled=0 ok=1 reason=minimized");
                    static mut COLLAR_TOGGLE_BUDGET: u32 = 4;
                    let b = &mut COLLAR_TOGGLE_BUDGET;
                    if *b > 0 { *b -= 1; serial_println!("[shell.collar.lifecycle.minimize] frame={}", COLLAR_FRAME_ID); }
                    return true;
                }
                return false;
            }
        }
    }
    let ok = open_collar_in_active_scene();
    if ok {
        COLLAR_OVERLAY_ENABLED = true;
        serial_println!("[collar.overlay.toggle] enabled=1 ok=1 reason=opened");
    } else {
        serial_println!("[collar.overlay.toggle] enabled=0 ok=0 reason=open_reject");
    }
    ok
}

/// Return Collar's frame_id, if its frame exists.
pub(crate) unsafe fn collar_frame_id() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == COLLAR_FRAME_ID {
                return Some(COLLAR_FRAME_ID);
            }
        }
    }
    None
}

/// Return Mesh's frame_id, if its frame exists.
pub(crate) unsafe fn mesh_frame_id() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == MESH_FRAME_ID {
                return Some(MESH_FRAME_ID);
            }
        }
    }
    None
}

// ── Bell Placeholder Surface Control Helpers ──────────────────────────────
// Bell = attention firewall placeholder.
// Mirrors Linen/Quil/Mesh/Collar placeholder pattern. No real notifications yet.

/// Frame ID reserved for Bell's ShellFrame.
pub(crate) const BELL_FRAME_ID: u32 = 6;
/// Boot geometry for Bell when first opened.
pub(crate) const BELL_BOOT_X: i32 = 400;
pub(crate) const BELL_BOOT_Y: i32 = 100;
pub(crate) const BELL_BOOT_W: u32 = 640;
pub(crate) const BELL_BOOT_H: u32 = 480;

/// WebStub frame ID = 8 (free slot, MAX_FRAMES=9).
pub(crate) const BROWSER_FRAME_ID: u32 = 8;
/// Boot geometry for Browser when first opened.
pub(crate) const BROWSER_BOOT_X: i32 = 500;
pub(crate) const BROWSER_BOOT_Y: i32 = 100;
pub(crate) const BROWSER_BOOT_W: u32 = 400;
pub(crate) const BROWSER_BOOT_H: u32 = 300;

/// Fill color for the Bell visual placeholder surface (attention red-orange).
pub(crate) const BELL_PLACEHOLDER_COLOR: u32 = 0x00402020;
/// Header bar height for the Bell event list, in pixels.
pub(crate) const BELL_LIST_HEADER_H: u32 = 28;
/// Height of each event row in the Bell list, in pixels.
pub(crate) const BELL_LIST_ROW_H: u32 = 26;
/// Gap between row fill rects in the Bell list, in pixels.
pub(crate) const BELL_LIST_ROW_GAP: u32 = 2;
/// Max rows with visual fill rects. Header takes rect_index=0; rows get 1-7.
pub(crate) const BELL_LIST_ROW_RECTS: u8 = 7;

/// Currently selected visible row index in the Bell event list.
/// 0 = newest event row. Repaired during render if ring shrinks.
pub(crate) static mut BELL_SELECTED_ROW: u8 = 0;
pub(crate) static mut BELL_DETAIL_OPEN: bool = false;
pub(crate) static mut BELL_SELECTED_LANE: u8 = 0;


// ── Bell Surface Control Helpers ─────────────────────────────────────────────
// Bell = attention/event placeholder surface. No real Bell PD yet.

/// Ensure a ShellFrame exists for Bell in an empty FRAMES slot, assigned to
/// the active scene. Returns the frame_id if created/found, or 0 if no slot.
pub(crate) unsafe fn ensure_bell_frame() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == BELL_FRAME_ID {
                return Some(BELL_FRAME_ID);
            }
        }
    }
    for (slot_idx, slot) in FRAMES.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(ShellFrame {
                frame_id: BELL_FRAME_ID,
                active_tab: 0,
                tab_count: 1,
                tabs: {
                    let mut t: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                        [None; MAX_TABS_PER_FRAME as usize];
                    t[0] = Some(ShellTab {
                        surface_id: SURFACE_ID_BELL_PLACEHOLDER,
                        title_id: 0,
                        flags: 0,
                    });
                    t
                },
                scene_id: ACTIVE_SCENE_IDX,
                flags: FRAME_FLAG_TOP_BAR,
                normal_x: BELL_BOOT_X,
                normal_y: BELL_BOOT_Y,
                normal_w: BELL_BOOT_W,
                normal_h: BELL_BOOT_H,
            });
            serial_println!("[bell.placeholder.attach.frame] frame={} scene={} slot={}", BELL_FRAME_ID, ACTIVE_SCENE_IDX, slot_idx);
            serial_println!("[bell.placeholder.attach.tab] frame={} tab=0 surface={}", BELL_FRAME_ID, SURFACE_ID_BELL_PLACEHOLDER);
            static mut BELL_CREATE_BUDGET: u32 = 4;
            let b = &mut BELL_CREATE_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.bell.frame.create] frame={} slot={}", BELL_FRAME_ID, slot_idx); }
            return Some(BELL_FRAME_ID);
        }
    }
    static mut BELL_NOSLOT_BUDGET: u32 = 4;
    let b = &mut BELL_NOSLOT_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.bell.frame.reject] reason=no_slot"); }
    None
}

/// Open Bell in the active scene: ensure frame exists, un-minimize, position,
/// focus, and tile. If Bell is already visible in the active scene, focuses it.
pub(crate) unsafe fn open_bell_in_active_scene() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == BELL_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                serial_println!("[bell.placeholder.reject.duplicate] frame={} scene={}", BELL_FRAME_ID, ACTIVE_SCENE_IDX);
                if let Some(sid) = active_surface_for_frame(BELL_FRAME_ID) {
                    if try_set_focus(sid) {
                        serial_println!("[bell.placeholder.focus] frame={} sid={}", BELL_FRAME_ID, sid);
                    }
                }
                return true;
            }
        }
    }

    let fid = match ensure_bell_frame() {
        Some(f) => f,
        None => return false,
    };

    for f in FRAMES.iter_mut() {
        if let Some(frame) = f {
            if frame.frame_id == fid {
                frame.scene_id = ACTIVE_SCENE_IDX;
                break;
            }
        }
    }

    if frame_is_minimized(fid) {
        if !restore_minimized_frame(fid) {
            return false;
        }
        static mut BELL_RESTORE_BUDGET: u32 = 8;
        let b = &mut BELL_RESTORE_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.bell.lifecycle.restore] frame={}", fid); }
    } else if frame_is_zoomed(fid) {
    } else {
        let sid = match active_surface_for_frame(fid) {
            Some(s) => s,
            None => return false,
        };
        if surface_is_alive(sid) {
            pdx_call(SLOT_DISPLAY, 0xEC, sid,
                (BELL_BOOT_Y as u64) << 32 | BELL_BOOT_X as u64,
                (BELL_BOOT_H as u64) << 32 | BELL_BOOT_W as u64);
        }
        tile_active_scene_frames();
        try_set_focus(sid);
    }

    if let Some(sid) = active_surface_for_frame(fid) {
        try_set_focus(sid);
        serial_println!("[bell.placeholder.focus] frame={} sid={}", fid, sid);
    }

    bell_render_event_list();

    serial_println!("[bell.placeholder.open] frame={}", fid);
    snap_capture_layout();
    static mut BELL_OPEN_BUDGET: u32 = 4;
    let b = &mut BELL_OPEN_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.bell.open] frame={}", fid); }
    true
}

/// Focus Bell if it is already open. If not, open it.
pub(crate) unsafe fn focus_or_open_bell() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == BELL_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                if let Some(sid) = active_surface_for_frame(BELL_FRAME_ID) {
                    if try_set_focus(sid) {
                        static mut BELL_FOCUS_BUDGET: u32 = 4;
                        let b = &mut BELL_FOCUS_BUDGET;
                        if *b > 0 { *b -= 1; serial_println!("[shell.bell.focus] frame={}", BELL_FRAME_ID); }
                        return true;
                    }
                }
            }
        }
    }
    let opened = open_bell_in_active_scene();
    if opened { sound_panel_refresh(); }
    opened
}

/// Toggle Bell visibility. Minimize if visible, open if not.
pub(crate) unsafe fn toggle_bell() -> bool {
    let access = collar_check_operation(CollarOperation::AccessBell, FOCUSED_SURFACE_ID, 0);
    if access != CollarDecision::Allow {
        serial_println!("[shell.bell.access.reject] decision={} caller={}", access as u8, FOCUSED_SURFACE_ID);
        return false;
    }
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == BELL_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                if minimize_frame(BELL_FRAME_ID) {
                    static mut BELL_TOGGLE_BUDGET: u32 = 4;
                    let b = &mut BELL_TOGGLE_BUDGET;
                    if *b > 0 { *b -= 1; serial_println!("[shell.bell.lifecycle.minimize] frame={}", BELL_FRAME_ID); }
                    return true;
                }
                return false;
            }
        }
    }
    let opened = open_bell_in_active_scene();
    if opened { sound_panel_refresh(); }
    opened
}

/// Return Bell's frame_id, if its frame exists.
pub(crate) unsafe fn bell_frame_id() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == BELL_FRAME_ID {
                return Some(BELL_FRAME_ID);
            }
        }
    }
    None
}

/// Return a deterministic accent color for a Bell event row based on event kind.
/// V1 only supports ObjectLinkedToBuffer. Color derived from linked object kind.
pub(crate) unsafe fn bell_row_color(ev: &BellEvent) -> u32 {
    match ev.kind {
        BellEventKind::ObjectLinkedToBuffer => {
            // Derive color from the linked object's kind if available.
            if let Some(obj) = linen_object_by_id(ev.object_id) {
                linen_kind_color(obj.kind)
            } else {
                0x00404060 // fallback muted blue-grey
            }
        }
        _ => 0x00404060, // fallback for unimplemented event kinds
    }
}

/// Count events visible in the Bell list (capped at BELL_LIST_ROW_RECTS).
pub(crate) unsafe fn bell_visible_event_count() -> u8 {
    let count = bell_ring_count();
    if count == 0 { return 0; }
    core::cmp::min(count as u8, BELL_LIST_ROW_RECTS)
}

/// Brighten a 0x00RRGGBB color for selected row highlighting.
/// Adds 0x40 (~25%) to each RGB component with per-channel clamping.
pub(crate) fn bell_selected_row_highlight(color: u32) -> u32 {
    let r = core::cmp::min(((color >> 16) & 0xFF).wrapping_add(0x40), 0xFF);
    let g = core::cmp::min(((color >> 8) & 0xFF).wrapping_add(0x40), 0xFF);
    let b = core::cmp::min((color & 0xFF).wrapping_add(0x40), 0xFF);
    (r << 16) | (g << 8) | b
}

/// Advance Bell selection to the next visible event row. Wraps around.
pub(crate) unsafe fn bell_select_next_row() {
    let count = bell_visible_event_count();
    if count <= 1 {
        serial_println!("[bell.selection.reject] reason=single_or_empty count={}", count);
        serial_println!("[bell.nav.move] old={} new={} total={}", BELL_SELECTED_ROW, BELL_SELECTED_ROW, count);
        return;
    }
    let current = BELL_SELECTED_ROW;
    let next = if current + 1 >= count { 0 } else { current + 1 };
    BELL_SELECTED_ROW = next;
    serial_println!("[bell.selection.next] prev={} next={}", current, next);
    serial_println!("[bell.nav.move] old={} new={} total={}", current, next, count);
    bell_render_event_list();
}

/// Move Bell selection to the previous visible event row. Wraps around.
pub(crate) unsafe fn bell_select_prev_row() {
    let count = bell_visible_event_count();
    if count <= 1 {
        serial_println!("[bell.selection.reject] reason=single_or_empty count={}", count);
        serial_println!("[bell.nav.move] old={} new={} total={}", BELL_SELECTED_ROW, BELL_SELECTED_ROW, count);
        return;
    }
    let current = BELL_SELECTED_ROW;
    let prev = if current == 0 { count - 1 } else { current - 1 };
    BELL_SELECTED_ROW = prev;
    serial_println!("[bell.selection.prev] prev={} next={}", current, prev);
    serial_println!("[bell.nav.move] old={} new={} total={}", current, prev, count);
    bell_render_event_list();
}

/// Return a copy of the Bell event at the currently selected visible row.
/// Iterates the ring newest-first (same order as bell_for_each_event)
/// to map BELL_SELECTED_ROW to the corresponding event. Returns None if
/// the ring is empty or the selected index has no event.
pub(crate) unsafe fn bell_selected_event_snapshot() -> Option<BellEvent> {
    let total = BELL_RING_WRITE_INDEX;
    let count = bell_ring_count();
    if count == 0 { return None; }
    let start = (total as usize).wrapping_sub(1) % BELL_RING_CAP;
    for i in 0..count {
        let idx = (start + BELL_RING_CAP - i) % BELL_RING_CAP;
        if let Some(ev) = BELL_EVENTS[idx] {
            if (i as u8) == BELL_SELECTED_ROW {
                return Some(ev);
            }
        }
    }
    None
}

/// Emit proof markers for the currently selected Bell event.
/// No action, no ack, no delete, no Bell PD. Proof-marker-only stub.
pub(crate) unsafe fn bell_emit_selected_event_detail_proof() {
    if FOCUSED_SURFACE_ID != SURFACE_ID_BELL_PLACEHOLDER {
        serial_println!("[bell.detail.reject] reason=not_focused");
        serial_println!("[bell.detail.open] event_id=0 ok=0 reason=not_focused");
        return;
    }
    let ev = match bell_selected_event_snapshot() {
        Some(e) => e,
        None => {
            serial_println!("[bell.detail.reject] reason=no_event");
            serial_println!("[bell.detail.open] event_id=0 ok=0 reason=no_event");
            return;
        }
    };
    serial_println!("[bell.detail.open] event_id={} kind={:?}", ev.event_id, ev.kind);
    BELL_DETAIL_OPEN = true;
    match ev.kind {
        BellEventKind::ObjectLinkedToBuffer => {
            serial_println!("[bell.detail.event] event_id={} kind=ObjectLinkedToBuffer object_id={} buffer_id={}",
                ev.event_id, ev.object_id, ev.buffer_id);
            serial_println!("[bell.detail.object_link] object_id={} buffer_id={}", ev.object_id, ev.buffer_id);
            serial_println!("[bell.detail.open] event_id={} ok=1 reason=ok", ev.event_id);
        }
        _ => {
            serial_println!("[bell.detail.reject] reason=unsupported_kind kind={:?}", ev.kind);
            serial_println!("[bell.detail.open] event_id={} ok=0 reason=unsupported_kind", ev.event_id);
        }
    }
    serial_println!("[bell.detail.done] event_id={}", ev.event_id);
}

pub(crate) unsafe fn bell_close_detail() {
    if BELL_DETAIL_OPEN {
        BELL_DETAIL_OPEN = false;
        serial_println!("[bell.detail.close] ok=1 reason=ok");
    } else {
        serial_println!("[bell.detail.close] ok=0 reason=not_open");
    }
}

pub(crate) unsafe fn bell_cycle_lane() -> bool {
    let old = BELL_SELECTED_LANE;
    BELL_SELECTED_LANE = if old >= 5 { 0 } else { old + 1 };
    serial_println!("[bell.lane.cycle] old={} new={} ok=1", old, BELL_SELECTED_LANE);
    true
}

/// Check whether the Bell surface is currently visible in the active scene.
/// Returns true only when the Bell frame exists in the active scene,
/// is not minimized, and the surface is alive/focusable.
pub(crate) unsafe fn bell_is_visible_in_active_scene() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == BELL_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                if let Some(sid) = active_surface_for_frame(BELL_FRAME_ID) {
                    if surface_is_alive(sid) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Render the Bell event list as row fill rects inside the Bell placeholder surface.
/// Uses existing multi-rect pattern (header + event rows). Read-only over ring.
pub(crate) unsafe fn bell_render_event_list() {
    let w = SURFACE_204_W;
    let h = SURFACE_204_H;
    if w == 0 || h == 0 { return; }

    // Clamp selected row to valid range after ring changes.
    let visible = bell_visible_event_count();
    if visible == 0 {
        BELL_SELECTED_ROW = 0;
    } else if BELL_SELECTED_ROW >= visible {
        let old = BELL_SELECTED_ROW;
        BELL_SELECTED_ROW = visible.wrapping_sub(1);
        serial_println!("[bell.selection.repair] old={} new={} count={}", old, BELL_SELECTED_ROW, visible);
    }
    serial_println!("[bell.selection.current] row={} visible={}", BELL_SELECTED_ROW, visible);

    serial_println!("[bell.event_list.render] w={} h={} count={}", w, h, bell_ring_count());

    // Draw header bar at top of surface (rect_index=0).
    // arg2 format: (rect_index<<56)|(color_rgb<<32)|(sh<<16)|sw
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_BELL_PLACEHOLDER,
        (0u64 << 32) | 0u64,  // position (0,0)
        ((BELL_PLACEHOLDER_COLOR as u64) << 32)
            | ((BELL_LIST_HEADER_H as u64) << 16)
            | w as u64);

    // Emit row markers and visual fill rects, newest-first.
    let mut rows_emitted: u8 = 0;
    let mut rects_sent: u8 = 0;
    bell_for_each_event(|ev| {
        if rows_emitted >= BELL_LIST_ROW_RECTS {
            serial_println!("[bell.event_list.skip] event_id={} reason=max_rows", ev.event_id);
            return;
        }
        let kind_name = match ev.kind {
            BellEventKind::ObjectLinkedToBuffer => "ObjectLinkedToBuffer",
            _ => "Unknown",
        };
        serial_println!("[bell.event_list.row] event_id={} kind={} object_id={} buffer_id={}",
            ev.event_id, kind_name, ev.object_id, ev.buffer_id);

        // Send visual row rect if within fill-rect slot budget (slots 1-7; slot 0 = header).
        if rows_emitted < BELL_LIST_ROW_RECTS {
            let rect_index = (rows_emitted as u64 + 1) & 0xF;
            let row_y = BELL_LIST_HEADER_H
                + rows_emitted as u32 * (BELL_LIST_ROW_H + BELL_LIST_ROW_GAP);
            let base_color = bell_row_color(ev);
            let row_color = if rows_emitted == BELL_SELECTED_ROW {
                let highlighted = bell_selected_row_highlight(base_color);
                serial_println!("[bell.selection_visual.row] event_id={} index={} base={:#010x} highlight={:#010x}",
                    ev.event_id, rows_emitted, base_color, highlighted);
                highlighted
            } else {
                base_color
            };
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_BELL_PLACEHOLDER,
                (row_y as u64) << 32 | 0u64,
                (rect_index << 56)
                    | ((row_color as u64) << 32)
                    | ((BELL_LIST_ROW_H as u64) << 16)
                    | w as u64);
            serial_println!("[bell.row_visual.rect] index={} event_id={} kind={} color={:#010x}",
                rect_index, ev.event_id, kind_name, row_color);
            rects_sent += 1;
        } else {
            serial_println!("[bell.row_visual.skip] event_id={} reason=rect_budget", ev.event_id);
        }
        rows_emitted += 1;
    });
    serial_println!("[bell.event_list.done] count={} rows={} rects={}", bell_ring_count(), rows_emitted, rects_sent);
    bell_render_lane_text();
}

/// BIG_APP_SPRINT_V2: event count + latest entry as real text on the
/// shell-owned Bell surface (sid 204). 3 lines x 20 chars = 60 bytes,
/// uppercase only. Data from the live BELL_EVENTS ring.
// ── Notifications: Bell hands accepted ones over; the panel shows each for a
// few seconds and the Bell window (Super+N) keeps the history. ──────────────
/// Bell's domain, the only sender the Shell takes notifications from.
pub(crate) const NOTIFY_BELL_PD: u32 = 10;
pub(crate) const NOTIFY_HISTORY: usize = 32;
/// How long the panel shows a new notification, in ticks (ms).
pub(crate) const NOTIFY_SHOW_TICKS: u64 = 5_000;
pub(crate) static mut NOTIFY_ASSEMBLER: sex_pdx::notify::Assembler = sex_pdx::notify::Assembler::new();
pub(crate) static mut NOTIFY_RING: [sex_pdx::notify::Text; NOTIFY_HISTORY] = [sex_pdx::notify::Text::EMPTY; NOTIFY_HISTORY];
pub(crate) static mut NOTIFY_TOTAL: usize = 0;
/// Tick at which the panel notice ends; 0 when none is showing.
pub(crate) static mut NOTIFY_NOTICE_UNTIL: u64 = 0;
pub(crate) fn notify_sender_name(pd: u16) -> &'static str {
    match sex_pdx::app_catalog::by_target(pd as u32).map(|r| r.app) {
        Some(sex_pdx::app_catalog::App::Spindle) => "Spindle",
        Some(sex_pdx::app_catalog::App::Quil) => "Quil",
        Some(sex_pdx::app_catalog::App::Browser) => "Browser",
        Some(sex_pdx::app_catalog::App::Program) => "Program",
        None => "System",
    }
}
/// Forgets every kept notification (the Notification Center's Clear all).
pub(crate) unsafe fn notify_clear_history() {
    NOTIFY_TOTAL = 0;
    NOTIFY_RING = [sex_pdx::notify::Text::EMPTY; NOTIFY_HISTORY];
}
/// Newest first.
pub(crate) unsafe fn notify_history() -> impl Iterator<Item = &'static sex_pdx::notify::Text> {
    let ring = &*core::ptr::addr_of!(NOTIFY_RING);
    let total = NOTIFY_TOTAL;
    (0..total.min(NOTIFY_HISTORY)).map(move |i| &ring[(total - 1 - i) % NOTIFY_HISTORY])
}
/// True when Display took every chunk.
pub(crate) unsafe fn notify_panel(text: &[u8]) -> bool {
    sex_pdx::notify::chunks(text, 0, 0, 0)
        .all(|(w, a, b)| pdx_call(SLOT_DISPLAY, sex_pdx::notify::OP_PANEL_NOTICE, w, a, b).0 == 0)
}
/// While composing with an input method, the panel shows the letters and the
/// candidates for them (`nihao  1 你好 ...`).
pub(crate) unsafe fn keyboard_preedit_notice() -> bool {
    let mut text = [0u8; 160];
    let n = keyboard_layout::preedit_line(&mut text);
    n != 0 && notify_panel(&text[..n])
}
/// The panel names the keyboard layout just chosen, e.g. "Keyboard: DE  German".
pub(crate) unsafe fn keyboard_layout_notice(label: &str, title: &str) -> bool {
    let mut text = [0u8; 64];
    let mut n = 0;
    for part in [b"Keyboard: ".as_slice(), label.as_bytes(), b"  ", title.as_bytes()] {
        let take = part.len().min(text.len() - n);
        text[n..n + take].copy_from_slice(&part[..take]);
        n += take;
    }
    sex_pdx::serial_record!("[shell.keyboard.layout] label={} title={}", label, title);
    notify_panel(&text[..n])
}

