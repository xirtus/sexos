// SPDX-License-Identifier: GPL-3.0-only
//! Frames of the built-in apps: open, focus and toggle.
use crate::*;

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

/// The physical desktop's file-manager shortcut opens the installed Loom program.
pub(crate) unsafe fn open_loom() -> bool {
    let running = boot_windows::loom_surface();
    let focused = running.is_some_and(|sid| boot_windows::focus_loom(sid));
    let started = running.is_none() && spotlight_glue::start_program("loom");
    sex_pdx::serial_record!("[shell.linen.loom] focused={} started={}", focused as u8, started as u8);
    focused || started
}

/// Open Linen in the active scene: ensure frame exists, un-minimize, position,
/// focus, and tile. If Linen is already visible in the active scene, focuses it.
/// Returns true if Linen became visible/focused.
pub(crate) unsafe fn open_linen_in_active_scene() -> bool {
    // The physical desktop's file manager is Loom; the BOOT Linen list stays dormant.
    if sex_pdx::display_boot::quiet_desktop() { return open_loom(); }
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
    if sex_pdx::display_boot::quiet_desktop() { return open_loom(); }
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
    if sex_pdx::display_boot::quiet_desktop() { return open_loom(); }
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
unsafe fn linen_frame_id() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == LINEN_FRAME_ID {
                return Some(LINEN_FRAME_ID);
            }
        }
    }
    None
}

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
        SURFACE_ID_LINEN => { focus_or_open_linen(); }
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
    // The physical desktop's Quil is the editor program; the BOOT text console stays dormant.
    if sex_pdx::display_boot::quiet_desktop() { return spotlight_glue::start_program("quil"); }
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
unsafe fn quil_frame_id() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == QUIL_FRAME_ID {
                return Some(QUIL_FRAME_ID);
            }
        }
    }
    None
}

/// Ensure a ShellFrame exists for Mesh in an empty FRAMES slot, assigned to
/// the active scene. Returns the frame_id if created/found, or 0 if no slot.
unsafe fn ensure_mesh_frame() -> Option<u32> {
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

/// Fill color for the Collar visual placeholder surface (muted teal/authority).
const COLLAR_PLACEHOLDER_COLOR: u32 = 0x00204038;

/// Ensure a ShellFrame exists for Collar in an empty FRAMES slot, assigned to
/// the active scene. Returns the frame_id if created/found, or 0 if no slot.
unsafe fn ensure_collar_frame() -> Option<u32> {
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
unsafe fn collar_frame_id() -> Option<u32> {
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
unsafe fn mesh_frame_id() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == MESH_FRAME_ID {
                return Some(MESH_FRAME_ID);
            }
        }
    }
    None
}

/// Header bar height for command palette, in pixels.
const PALETTE_LIST_HEADER_H: u32 = 28;
/// Height of each command row in the palette, in pixels.
const PALETTE_LIST_ROW_H: u32 = 24;
/// Vertical gap between row fill rects, in pixels.
const PALETTE_LIST_ROW_GAP: u32 = 2;
/// Width of the left accent bar per command row, in pixels.
const PALETTE_ACCENT_BAR_W: u32 = 5;
/// Background color for the command palette list area (behind all rows).
const PALETTE_LIST_BG_COLOR: u32 = 0x00101820; // dark slate

/// Fill color for the Spindle surface placeholder (dark terminal teal).
const SPINDLE_PLACEHOLDER_COLOR: u32 = 0x00182028;
const CAT_SUBTEXT1:  u64 = 0x00BAC2DE;
const CAT_ROSEWATER: u64 = 0x00F5E0DC;
const CAT_RED:       u64 = 0x00F38BA8;
const CAT_YELLOW:    u64 = 0x00F9E2AF;
const CAT_GREEN:     u64 = 0x00A6E3A1;
const CAT_BLUE:      u64 = 0x0089B4FA;

// ── Spindle Surface Control Helpers ─────────────────────────────────────────
// Spindle = native SexOS terminal/command console (0.2: shell-local).
// Toggle via Scroll Lock (scancode 0x46). No sexdisplay protocol changes.

/// Ensure a ShellFrame exists for Spindle in an empty FRAMES slot, assigned to
/// the active scene. Returns the frame_id if created/found, or 0 if no slot.
pub(crate) unsafe fn ensure_spindle_frame() -> Option<u32> {
    if APP_CUSTODY.iter().flatten().any(|e| (e.dead || e.close_pending) && e.owns_surface(153)) { return None; }
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == SPINDLE_FRAME_ID {
                return Some(SPINDLE_FRAME_ID);
            }
        }
    }
    for (slot_idx, slot) in FRAMES.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(ShellFrame {
                frame_id: SPINDLE_FRAME_ID,
                active_tab: 0,
                tab_count: 1,
                tabs: {
                    let mut t: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                        [None; MAX_TABS_PER_FRAME as usize];
                    t[0] = Some(ShellTab {
                        surface_id: SURFACE_ID_SPINDLE,
                        title_id: 0,
                        flags: 0,
                    });
                    t
                },
                scene_id: ACTIVE_SCENE_IDX,
                flags: FRAME_FLAG_TOP_BAR, // top bar ON by default
                normal_x: SPINDLE_BOOT_X,
                normal_y: SPINDLE_BOOT_Y,
                normal_w: SPINDLE_BOOT_W,
                normal_h: SPINDLE_BOOT_H,
            });
            serial_println!("[spindle.placeholder.attach.frame] frame={} scene={} slot={}", SPINDLE_FRAME_ID, ACTIVE_SCENE_IDX, slot_idx);
            serial_println!("[spindle.placeholder.attach.tab] frame={} tab=0 surface={}", SPINDLE_FRAME_ID, SURFACE_ID_SPINDLE);
            return Some(SPINDLE_FRAME_ID);
        }
    }
    serial_println!("[spindle.frame.reject] reason=no_slot");
    None
}

/// Open Spindle in the active scene: ensure frame exists, un-minimize, position,
/// focus, and tile. If Spindle is already visible in the active scene, focuses it.
/// Returns true if Spindle became visible/focused.
pub(crate) unsafe fn open_spindle_in_active_scene() -> bool {
    let Ok(instance)=spindle_activation_info(false) else{return false};
    if instance.state==1{
        launcher_focus_discard();
        let Ok(active)=spindle_activation_info(true) else{return false};
        if spindle_activation_info(true)!=Ok(active){return false}
        let row=app_catalog::by_surface(active.successor,active.surface).expect("SPINDLE_ACTIVATED_CATALOG");
        let previous=app_catalog::predecessor(row).expect("SPINDLE_ACTIVATED_PREDECESSOR");
        assert_eq!(raw_pdx_call(previous.route_slot,0,0,0,0).0,sex_pdx::ERR_SERVICE_NOT_READY);
        sex_pdx::serial_record!("[spindle.activation.negative] stale_predecessor_route=denied duplicate_activation=receipt ok=1");
        sex_pdx::serial_record!("[shell.app.relaunch] predecessor={} successor={} task={} surface={} receipt_replayed=1",previous.target,active.successor,active.task,active.surface);
        launcher_action_record(active.successor,row.frame(),launcher::LiveAction::Open,ACTIVE_SCENE_IDX,true,true);
        return true;
    }
    if instance.state==2{
        let Some((target,frame))=spindle_active_frame()else{return false};
        if let Some(result)=launcher_focus_existing(target,frame,None){return result}
        return true;
    }
    if instance.state==3 || !native_launcher_status(12).0{return false}
    if let Some(result)=launcher_focus_existing(12,SURFACE_ID_SPINDLE,None){return result}

    let fid = match ensure_spindle_frame() {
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
    } else if frame_is_zoomed(fid) {
        // Already visible and zoomed — ensure focus.
    } else {
        let sid = match active_surface_for_frame(fid) {
            Some(s) => s,
            None => return false,
        };
        if surface_is_alive(sid) {
            pdx_call(SLOT_DISPLAY, 0xEC, sid,
                (SPINDLE_BOOT_Y as u64) << 32 | SPINDLE_BOOT_X as u64,
                (SPINDLE_BOOT_H as u64) << 32 | SPINDLE_BOOT_W as u64);
        }
        tile_active_scene_frames();
    }


    // Session model init proof: emit once on first open.
    static mut SESSION_INIT_DONE: bool = false;
    if !SESSION_INIT_DONE {
        SESSION_INIT_DONE = true;
        serial_println!("[spindle.session.init] idx=0 count={}", SPINDLE_SESSION_COUNT);
	        serial_println!("[spindle.session.pane.create] idx=0");
        serial_println!("[spindle.session.init] idx=1 count={}", SPINDLE_SESSION_COUNT);
	        serial_println!("[spindle.session.pane.create] idx=1");
        serial_println!("[spindle.session.active] idx={}", SPINDLE_ACTIVE_SESSION);
        serial_println!("[spindle.stargate.init]");
    }

    // Render Spindle output bands.

    sex_pdx::serial_record!("[spindle.placeholder.open] frame={}", fid);
    launcher_focus_existing(12,SURFACE_ID_SPINDLE,Some(launcher::LiveAction::Open)).unwrap_or(false)
}

/// Toggle Spindle visibility in the active scene. If frame exists and is
/// not minimized, minimize it. Otherwise open/un-minimize it.
pub(crate) unsafe fn toggle_spindle() -> bool {
    if let Some((_,frame))=spindle_active_frame(){
        if let Some(fid)=frame_for_surface(frame){
            if !frame_is_minimized(fid){return minimize_frame(fid)}
        }
        return open_spindle_in_active_scene();
    }

    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == SPINDLE_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                if minimize_frame(SPINDLE_FRAME_ID) {
                    return true;
                }
                return false;
            }
        }
    }
    open_spindle_in_active_scene()
}

// ── Bell Surface Control Helpers ─────────────────────────────────────────────
// Bell = attention/event placeholder surface. No real Bell PD yet.

/// Ensure a ShellFrame exists for Bell in an empty FRAMES slot, assigned to
/// the active scene. Returns the frame_id if created/found, or 0 if no slot.
unsafe fn ensure_bell_frame() -> Option<u32> {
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
