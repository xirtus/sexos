// SPDX-License-Identifier: GPL-3.0-only
//! Pointer clicks: desktop, panels and SilkBar.
use crate::*;

// Scene Settings panel geometry (static position, no text labels in V1)
const SCENE_SETTINGS_PANEL_X: u32 = SILK_CHROME_TEMPLATE_DEFAULT.settings_panel_x;
const SCENE_SETTINGS_PANEL_Y: u32 = SILK_CHROME_TEMPLATE_DEFAULT.settings_panel_y;
const SCENE_SETTINGS_PANEL_W: u32 = SILK_CHROME_TEMPLATE_DEFAULT.settings_panel_w;
const SCENE_SETTINGS_PANEL_H: u32 = SILK_CHROME_TEMPLATE_DEFAULT.settings_panel_h;

/// Perform hit-test at (px, py) and update focus if a different surface is hit.
/// Priority order: focused surface → z-order fallback → None.
/// FrameChrome rim hits start a frame-resolved surface drag without focus change.
/// FrameChrome non-rim hits (tab strip, reserved) are captured as no-op.
/// Returns the typed HitTarget and whether SilkBar handled the click.
/// SilkBar intercept runs after hit-test but before drag starts.
/// Emits [shell.click_focus.down/hit/miss] markers.
/// Emits [shell.frame.rim.drag.start] for rim drag, [shell.frame.chrome.capture] for other chrome.
pub(crate) unsafe fn click_hit_test_and_focus(px: i32, py: i32, buttons_val: u8) -> (HitTarget, bool) {
    if buttons_val&1!=0&&recording_stop_hit(px,py){return(HitTarget::None,true);}
    if buttons_val&1!=0&&share_stop_hit(px,py){return(HitTarget::None,true);}
    // The screen-share picker (shown on the overview) takes every click while it is open.
    if SHARE.picking.is_some() { share_click(px, py); return (HitTarget::None, true); }
    // The overview / Mission Control takes every click while it is open.
    if space_slide_glue::overview_press(px, py) { return (HitTarget::None, true); }
    if SCREENSHOT.is_open() { return (HitTarget::None, true); }
    if TRAY_VIEW.menu != sex_pdx::tray::Menu::None && py >= desktop_bar_height() { tray_click(px, py); return (HitTarget::None, true); }
    if buttons_val & 1 != 0 && meta_hub_glue::press(px, py) { return (HitTarget::None, true); }
    if spotlight_glue::press(px, py) { return (HitTarget::None, true); }
    if notify_center_glue::press(px, py) { return (HitTarget::None, true); }
    if silkbar_menus_glue::press(px, py) { return (HitTarget::None, true); }
    if bg_apps_glue::press(px, py) { return (HitTarget::None, true); }
    if bt_panel::click(px, py, desktop_width(), desktop_bar_height()) { return (HitTarget::None, true); }
    // Program tray items, their menus and notification cards (slice S2).
    if tray_items_glue::press(px, py) { return (HitTarget::None, true); }
    // Title bar buttons, double-click maximise and the window menu (slice S1).
    if decorations_glue::press(px, py) { return (HitTarget::None, true); }
    let old_focus = FOCUSED_SURFACE_ID;
    serial_println!("[shell.click_focus.down] x={} y={} buttons={:#x}", px, py, buttons_val);
    // ── Atlas intercept: if Atlas mode is enabled, hit-test scene cards ──
    // Consumes all clicks while Atlas is open — hits switch scene and exit,
    // misses keep Atlas open. No SilkBar or frame chrome interaction in Atlas mode.
    if ATLAS_MODE_ENABLED {
        if let Some(scene_idx) = atlas_scene_at_point(px, py) {
            // Hit a scene card: destroy overlay, switch to scene, exit Atlas.
            pdx_call(SLOT_DISPLAY, 0xEE, SURFACE_ID_ATLAS_OVERLAY, 0, 0);
            // A3: Track Atlas overlay lifecycle exit.
            set_lifecycle_state(SURFACE_ID_ATLAS_OVERLAY, LifecycleState::Allocated);
            let already_active = scene_idx == ACTIVE_SCENE_IDX;
            if !already_active {
                switch_scene(scene_idx);
            } else {
                // Clicked active scene card: restore normal rendering without switching.
                sync_scene_visibility();
                clear_focus_if_dead();
                clear_drag_if_dead();
                clear_hover_if_dead();
                clear_hover_if_wrong_scene();
                tile_active_scene_frames();
                snap_capture_layout();
            }
            ATLAS_MODE_ENABLED = false;
            static mut ATLAS_SELECT_BUDGET: u32 = 4;
            let b = &mut ATLAS_SELECT_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.atlas.select] id={}", scene_idx); }
            serial_println!("[shell.interact.atlas.select] scene={}", scene_idx);
            return (HitTarget::None, true);
        } else {
            // Click missed all cards — keep Atlas open, consume click.
            static mut ATLAS_MISS_BUDGET: u32 = 4;
            let b = &mut ATLAS_MISS_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.atlas.miss]"); }
            return (HitTarget::None, true);
        }
    }
    let target = hit_test_at(px, py);
    if buttons_val&1!=0{if let HitTarget::Surface(frame)=target{
        if let Some((_,row))=app_catalog::document_view_frame(frame).filter(|(_,row)|row.app==app_catalog::App::Quil){
            if let Some((x,y,w,h))=get_surface_bounds(frame){
                let(cx,cy,vw,vh)=if row.shell_surface.is_some(){{let b=chrome_metrics().body(w,h);(x+b.x as i32,y+b.y as i32,b.w,b.h)}}else{(x,y,w,h)};
                if let Some(action)=sex_pdx::document_view::Layout::new(row.target,vw,vh).hit(px.saturating_sub(cx)as u32,py.saturating_sub(cy)as u32){
                    if let Some(sequence)=DOCUMENT_POINTER_SEQUENCE.checked_add(1){DOCUMENT_POINTER_SEQUENCE=sequence;if DOCUMENT_POINTER.is_none(){DOCUMENT_POINTER=Some((row.route_slot,row.target,action,sequence));}let _=try_set_focus(frame);return(HitTarget::Surface(frame),true);}
                }
            }
        }
    }}

    if CLICK_DRAG_PROOF_ENABLED {
        let (target_id, hit) = match target {
            HitTarget::Surface(sid) => (sid, 1u8),
            HitTarget::FrameChrome { frame_id, .. } => (frame_id as u64, 1u8),
            HitTarget::None => (0u64, 0u8),
        };
        serial_println!(
            "[click.focus.hit_test] target={} hit={} x={} y={} ok=1",
            target_id, hit, px, py
        );
    }
    unsafe {
        static mut DRAG_HIT_TEST_BUDGET: u32 = 32;
        let b = &mut DRAG_HIT_TEST_BUDGET;
        if *b > 0 {
            *b -= 1;
            let (label, draggable): (&str, u8) = match target {
                HitTarget::None => ("none", 0),
                HitTarget::Surface(_) => ("app", 1),
                HitTarget::FrameChrome { frame_id, kind } => {
                    if kind == FRAME_CHROME_RIM {
                        ("rim", 1)
                    } else if kind == FRAME_CHROME_RESIZE {
                        ("resize", 0)
                    } else {
                        let light = frame_light_at(frame_id, px, py);
                        if light == FRAME_LIGHT_CLOSE {
                            ("light_close", 0)
                        } else if light == FRAME_LIGHT_MINIMIZE {
                            ("light_min", 0)
                        } else if light == FRAME_LIGHT_ZOOM {
                            ("light_zoom", 0)
                        } else if kind == FRAME_CHROME_TAB_STRIP {
                            ("tab", 0)
                        } else {
                            ("chrome", 0)
                        }
                    }
                }
            };
            serial_println!(
                "[shell.drag.hit_test] x={} y={} result={} draggable={}",
                px, py, label, draggable
            );
        }
    }
    let left_held = (buttons_val & 0x01) != 0;
    if left_held {
        DRAG_PENDING_ACTIVE = true;
        DRAG_PENDING_START_X = px;
        DRAG_PENDING_START_Y = py;
        match target {
            HitTarget::Surface(sid) => {
                DRAG_PENDING_TARGET = sid;
                DRAG_PENDING_KIND = 1;
                serial_println!(
                    "[shell.drag.pending] target={} kind=app start_x={} start_y={} buttons={:#x}",
                    sid, px, py, buttons_val
                );
            }
            HitTarget::FrameChrome { frame_id, kind } => {
                DRAG_PENDING_TARGET = frame_id as u64;
                if kind == FRAME_CHROME_RIM {
                    DRAG_PENDING_KIND = 2;
                    serial_println!(
                        "[shell.drag.pending] target={} kind=rim start_x={} start_y={} buttons={:#x}",
                        frame_id, px, py, buttons_val
                    );
                } else if kind == FRAME_CHROME_RESIZE {
                    DRAG_PENDING_KIND = 3;
                    serial_println!(
                        "[shell.drag.pending] target={} kind=resize start_x={} start_y={} buttons={:#x}",
                        frame_id, px, py, buttons_val
                    );
                } else if kind == FRAME_CHROME_TAB_STRIP {
                    DRAG_PENDING_KIND = 5;
                    serial_println!(
                        "[shell.drag.pending] target={} kind=tab_strip start_x={} start_y={} buttons={:#x}",
                        frame_id, px, py, buttons_val
                    );
                } else {
                    DRAG_PENDING_KIND = 4;
                    serial_println!(
                        "[shell.drag.pending] target={} kind=chrome start_x={} start_y={} buttons={:#x}",
                        frame_id, px, py, buttons_val
                    );
                }
            }
            HitTarget::None => {
                DRAG_PENDING_TARGET = 0;
                DRAG_PENDING_KIND = 0;
                serial_println!(
                    "[shell.drag.pending] target=0 kind=none start_x={} start_y={} buttons={:#x}",
                    px, py, buttons_val
                );
            }
        }
        if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
            let drag_target = DRAG_PENDING_TARGET;
            let live = if DRAG_PENDING_KIND == 0 {
                1u8
            } else {
                surface_is_alive(drag_target) as u8
            };
            serial_println!(
                "[shell.interact.stage.drag_capture] phase=begin target={} live={} capture=1 release=0 ok=1",
                drag_target, live
            );
            shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_DRAG);
            shell_interaction_contract_try_done();
        }
        if CLICK_DRAG_PROOF_ENABLED {
            click_drag_proof_begin_drag_once();
            DRAG_CAPTURE_MOVE_SEEN = false;
            let drag_target = DRAG_PENDING_TARGET;
            let live = if DRAG_PENDING_KIND == 0 {
                1u8
            } else {
                surface_is_alive(drag_target) as u8
            };
            serial_println!(
                "[drag.capture.begin] target={} live={} x={} y={} ok=1",
                drag_target, live, px, py
            );
        }
        // AP9: drag target liveness guard on begin
        {
            let drag_target = DRAG_PENDING_TARGET;
            let live = if DRAG_PENDING_KIND == 0 {
                1u8
            } else {
                surface_is_alive(drag_target) as u8
            };
            surface_input_lifetime_mark_drag_target(drag_target, live, "begin", live);
            surface_input_lifetime_try_done();
        }
    } else {
        DRAG_PENDING_ACTIVE = false;
    }
    match target {
        HitTarget::Surface(sid) => {
            if sid != FOCUSED_SURFACE_ID {
                serial_println!("[shell.click_focus.hit] id={}", sid);
                serial_println!("[shell.click_focus.send.start] id={}", sid);
                try_set_focus(sid);
                serial_println!("[shell.click_focus.send.ok] id={}", sid);
            } else {
                serial_println!("[shell.click_focus.hit] id={}", sid);
            }
            // AP9: click-target liveness guard — target must be live
            {
                let live = surface_is_alive(sid) as u8;
                let committed = if sid == FOCUSED_SURFACE_ID { 0u8 } else { 1u8 };
                surface_input_lifetime_mark_click_target(sid, live, committed, live);
                surface_input_lifetime_try_done();
                static mut CLICK_HIT_LIVE_OK_BUDGET: u32 = 8;
                if live == 1 && CLICK_HIT_LIVE_OK_BUDGET > 0 {
                    CLICK_HIT_LIVE_OK_BUDGET -= 1;
                    serial_println!("[silk.click.hit.live.ok] target={} x={} y={}", sid, px, py);
                }
                static mut FOCUS_SET_OK_BUDGET: u32 = 8;
                if sid == FOCUSED_SURFACE_ID && FOCUS_SET_OK_BUDGET > 0 {
                    FOCUS_SET_OK_BUDGET -= 1;
                    serial_println!("[silk.focus.set.ok] id={} source=click", sid);
                }
                static mut SILK_FOCUS_CLICK_BUDGET: u32 = 16;
                if sid == FOCUSED_SURFACE_ID && SILK_FOCUS_CLICK_BUDGET > 0 {
                    SILK_FOCUS_CLICK_BUDGET -= 1;
                    serial_println!("[silk.focus.click] surface={} ok=1", sid);
                }
            }
        }
        HitTarget::None => {
            serial_println!("[shell.click_focus.miss]");
        }
        HitTarget::FrameChrome { frame_id, kind } => {
            if kind == FRAME_CHROME_RIM {
                // B4: Reject Frame Light actions on inactive/dead/minimized/tombstoned frames.
                {
                    let mut reject = false;
                    let mut reason = "";
                    for f in FRAMES.iter() {
                        if let Some(frame) = f {
                            if frame.frame_id == frame_id {
                                if frame.scene_id != ACTIVE_SCENE_IDX { reject = true; reason = "inactive_scene"; break; }
                                if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 { reject = true; reason = "minimized"; break; }
                                if let Some(sid) = active_surface_for_frame(frame_id) {
                                    if !surface_is_alive(sid) { reject = true; reason = "dead"; break; }
                                    if is_tombstoned(sid) { reject = true; reason = "tombstoned"; break; }
                                }
                                break;
                            }
                        }
                    }
                    if reject {
                        serial_println!("[frame.light.reject.inactive] frame={} reason={}", frame_id, reason);
                        // Still handle rim drag for valid frames below.
                        // If the frame is inactive/minimized but not dead/tombstoned, allow rim drag.
                        if reason == "inactive_scene" || reason == "minimized" {
                            // Fall through to rim drag logic.
                        } else {
                            return (HitTarget::None, true);
                        }
                    }
                }
                // Check if pointer is over a Frame Light before proceeding.
                let light = frame_light_at(frame_id, px, py);
                if light == FRAME_LIGHT_CLOSE {
                    // ── CLOSE action: destroy active surface ──
                    if let Some(surface_id) = active_surface_for_frame(frame_id) {
                        if is_closeable_surface(surface_id) {
                            if bg_apps_glue::close_window(surface_id) {
                                unsafe {
                                    static mut FRAME_LIGHT_CLOSE_BUDGET: u32 = 8;
                                    let b = &mut FRAME_LIGHT_CLOSE_BUDGET;
                                    if *b > 0 {
                                        *b -= 1;
                                        serial_println!("[shell.frame.light.close] frame={} surface={}",
                                            frame_id, surface_id);
                                    }
                                }
                            } else {
                                serial_println!("[shell.frame.light.close.reject] frame={} surface={} reason=failed",
                                    frame_id, surface_id);
                            }
                        } else {
                            serial_println!("[shell.frame.light.close.reject] frame={} surface={} reason=not_closeable",
                                frame_id, surface_id);
                        }
                    } else {
                        serial_println!("[shell.frame.light.close.reject] frame={} reason=no_active_surface",
                            frame_id);
                    }
                } else if light == FRAME_LIGHT_MINIMIZE {
                    // ── MINIMIZE action: hide active surface ──
                    if !minimize_frame(frame_id) {
                        unsafe {
                            static mut FRAME_MINIMIZE_REJECT_BUDGET: u32 = 4;
                            let b = &mut FRAME_MINIMIZE_REJECT_BUDGET;
                            if *b > 0 {
                                *b -= 1;
                                serial_println!("[shell.frame.minimize.reject] frame={} reason=not_minimizable",
                                    frame_id);
                            }
                        }
                    }
                } else if light == FRAME_LIGHT_ZOOM {
                    // ── ZOOM action: toggle zoom/unzoom ──
                    if !toggle_zoom_frame(frame_id) {
                        unsafe {
                            static mut FRAME_ZOOM_REJECT_BUDGET: u32 = 4;
                            let b = &mut FRAME_ZOOM_REJECT_BUDGET;
                            if *b > 0 {
                                *b -= 1;
                                serial_println!("[shell.frame.zoom.reject] frame={} reason=not_zoomable",
                                    frame_id);
                            }
                        }
                    }
                } else {
                    // ── Rim drag (no light hovered) ──
                    if let Some(surface_id) = active_surface_for_frame(frame_id) {
                        if surface_is_alive(surface_id) {
                            let _ = tile_drag::drag_begin(frame_id);
                            try_transition(InteractionState::Dragging { surface_id, current_x: px, current_y: py });
                            silk_drag_begin_mark(surface_id, px, py);
                            unsafe {
                                static mut RIM_DRAG_START_BUDGET: u32 = 8;
                                let b = &mut RIM_DRAG_START_BUDGET;
                                if *b > 0 {
                                    *b -= 1;
                                    serial_println!("[shell.frame.rim.drag.start] frame={} surface={} x={} y={}",
                                        frame_id, surface_id, px, py);
                                    serial_println!(
                                        "[shell.drag.begin] sid={} frame={} x={} y={}",
                                        surface_id, frame_id, px, py
                                    );
                                }
                                static mut RIM_DRAG_BEGIN_OK_BUDGET: u32 = 8;
                                if RIM_DRAG_BEGIN_OK_BUDGET > 0 {
                                    RIM_DRAG_BEGIN_OK_BUDGET -= 1;
                                    serial_println!("[silk.drag.begin.ok] sid={} zone=chrome frame={} x={} y={}",
                                        surface_id, frame_id, px, py);
                                }
                            }
                        } else {
                            serial_println!("[shell.frame.rim.drag.reject] frame={} reason=dead", frame_id);
                        }
                    } else {
                        serial_println!("[shell.frame.rim.drag.reject] frame={} reason=no_active_surface", frame_id);
                    }
                }
            } else if kind == FRAME_CHROME_RESIZE {
                // Resize zone click: begin Resizing state.
                if let Some(surface_id) = active_surface_for_frame(frame_id) {
                    if surface_is_alive(surface_id) {
                        if let Some((bx, by, bw, bh)) = get_surface_bounds(surface_id) {
                            let edge = compute_resize_edge(px, py, bx, by, bw, bh);
                            serial_println!("[silk.resize.hit] frame={} surface={} edge={:?} x={} y={}", frame_id, surface_id, edge, px, py);
                            // A window sized by hand stays that size: the tiling leaves it be.
                            if !frame_is_zoomed(frame_id) && !tile_drag::resize_begin(frame_id) { set_frame_floating(frame_id, true); }
                            try_transition(InteractionState::Resizing {
                                surface_id,
                                edge,
                                start_x: px,
                                start_y: py,
                                start_w: bw,
                                start_h: bh,
                                pending_dx: 0,
                                pending_dy: 0,
                            });
                            unsafe {
                                static mut RESIZE_BEGIN_BUDGET: u32 = 8;
                                let b = &mut RESIZE_BEGIN_BUDGET;
                                if *b > 0 {
                                    *b -= 1;
                                    serial_println!("[silk.resize.begin] sid={} frame={} edge={:?} x={} y={} w={} h={}", surface_id, frame_id, edge, bx, by, bw, bh);
                                }
                            }
                        }
                    } else {
                        serial_println!("[shell.frame.resize.reject] frame={} reason=dead", frame_id);
                    }
                } else {
                    serial_println!("[shell.frame.resize.reject] frame={} reason=no_active_surface", frame_id);
                }
            } else if kind == FRAME_CHROME_TAB_STRIP {
                // Tab strip click: switch to tab at pointer position.
                if let Some(tab_index) = frame_tab_at(frame_id, px, py) {
                    serial_println!("[silk.tab.hit] frame={} tab={} x={} y={}", frame_id, tab_index, px, py);
                    TAB_DRAG_PENDING_FRAME_ID = frame_id;
                    TAB_DRAG_PENDING_START_TAB = tab_index as u8;
                    if switch_to_tab(frame_id, tab_index) {
                        serial_println!("[silk.tab.select] frame={} tab={}", frame_id, tab_index);
                    } else {
                        unsafe {
                            static mut TAB_SWITCH_REJECT_BUDGET: u32 = 4;
                            let b = &mut TAB_SWITCH_REJECT_BUDGET;
                            if *b > 0 {
                                *b -= 1;
                                serial_println!("[shell.frame.tab.switch.reject] frame={} tab={} reason=switch_failed",
                                    frame_id, tab_index);
                            }
                        }
                    }
                }
            } else {
                // Other non-rim chrome (reserved): capture/no-op.
                unsafe {
                    static mut CHROME_CAPTURE_BUDGET: u32 = 4;
                    let b = &mut CHROME_CAPTURE_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!("[shell.frame.chrome.capture] frame={} kind={} x={} y={}",
                            frame_id, kind, px, py);
                    }
                }
            }
        }
    }
    // SilkBar intercept: if pointer is in top strip, handle and skip drag
    let silkbar_handled = handle_silkbar_click(px, py);
    let mut chrome_owned_drag = false;
    let mut chrome_owned_reason: &str = "none";
    if let HitTarget::Surface(sid) = target {
        if let Some(frame_id) = frame_for_surface(sid) {
            if frame_accepts_input(frame_id) {
                if let Some((sx, sy, sw, sh)) = get_surface_bounds(sid) {
                    let top_bar = frame_has_top_bar(frame_id);
                    let band_height = if top_bar { frame_height() } else { frame_rim() };
                    let tab_exclusion = if top_bar { frame_controls_end() } else { FRAME_TAB_LIGHT_EXCLUSION_PX };
                    let right = sx + sw as i32 - 1;
                    let bottom = sy + sh as i32 - 1;
                    let in_rim =
                        (px >= sx && px < sx + frame_rim())
                        || (px > right - frame_rim() && px <= right)
                        || (py >= sy && py < sy + band_height)
                        || (py > bottom - frame_rim() && py <= bottom);
                    let in_tab_strip = if FRAME_TAB_STRIP_PX > 0 || top_bar {
                        let strip_bot = sy + if top_bar { frame_height() } else { FRAME_TAB_STRIP_PX };
                        let tab_strip_start = sx + tab_exclusion;
                        let right_rim_start = sx + sw as i32 - frame_rim();
                        py >= sy && py < strip_bot && px >= tab_strip_start && px < right_rim_start
                            && frame_tab_at(frame_id, px, py).is_some()
                    } else {
                        false
                    };
                    let light = frame_light_at(frame_id, px, py);
                    let in_light = light == FRAME_LIGHT_CLOSE || light == FRAME_LIGHT_MINIMIZE || light == FRAME_LIGHT_ZOOM;
                    if in_rim && !in_tab_strip && !in_light {
                        chrome_owned_drag = true;
                        chrome_owned_reason = "surface_rim_topbar_zone";
                    } else if in_tab_strip {
                        chrome_owned_reason = "tab_strip";
                    } else if in_light {
                        chrome_owned_reason = "frame_light";
                    }
                }
            }
        }
    }
    let app_owned = matches!(target, HitTarget::Surface(_)) && !is_shell_surface(FOCUSED_SURFACE_ID);
    let allow_content_drag = is_shell_surface(FOCUSED_SURFACE_ID);
    let allow_drag_begin = allow_content_drag || chrome_owned_drag;
    serial_println!(
        "[shell.drag.policy] target={} kind={} app_owned={} chrome_owned={} allow={} reason={}",
        DRAG_PENDING_TARGET,
        DRAG_PENDING_KIND,
        app_owned as u8,
        chrome_owned_drag as u8,
        allow_drag_begin as u8,
        chrome_owned_reason
    );
    // Drag-start only on content area (not chrome rim/tab strip).
    // Rim drag is already started in the match arm above — skip content drag and skip the
    // "drag skipped" diagnostic for rim. Non-rim chrome remains a no-op with diagnostic.
    let is_content_hit = matches!(target, HitTarget::Surface(..) | HitTarget::None);
    if !silkbar_handled && is_content_hit && allow_drag_begin
        && point_in_surface(px, py, FOCUSED_SURFACE_ID)
    {
        if let Some(fid) = frame_for_surface(FOCUSED_SURFACE_ID) { let _ = tile_drag::drag_begin(fid); }
        try_transition(InteractionState::Dragging { surface_id: FOCUSED_SURFACE_ID, current_x: px, current_y: py });
        silk_drag_begin_mark(FOCUSED_SURFACE_ID, px, py);
        serial_println!("[shell.interact.drag.begin] sid={} x={} y={}", FOCUSED_SURFACE_ID, px, py);
        serial_println!(
            "[shell.drag.begin] sid={} frame=0 x={} y={}",
            FOCUSED_SURFACE_ID, px, py
        );
        static mut DRAG_BEGIN_OK_BUDGET: u32 = 8;
        if DRAG_BEGIN_OK_BUDGET > 0 {
            DRAG_BEGIN_OK_BUDGET -= 1;
            serial_println!("[silk.drag.begin.ok] sid={} zone=content x={} y={}", FOCUSED_SURFACE_ID, px, py);
        }
        DRAG_PENDING_ACTIVE = false;
    } else if !silkbar_handled && matches!(target, HitTarget::FrameChrome { kind: FRAME_CHROME_TAB_STRIP, .. }) {
        serial_println!("[shell.drag.skip.chrome] kind=tab_strip x={} y={}", px, py);
    } else if left_held {
        let reason = if silkbar_handled {
            "silkbar_handled"
        } else if !is_content_hit {
            "non_content_target"
        } else if !allow_drag_begin {
            "focused_not_shell_surface"
        } else if !point_in_surface(px, py, FOCUSED_SURFACE_ID) {
            "outside_focused_surface"
        } else {
            "unknown"
        };
        serial_println!(
            "[shell.drag.begin.reject] reason={} target={} kind={} buttons={:#x} dx=0 dy=0",
            reason, DRAG_PENDING_TARGET, DRAG_PENDING_KIND, buttons_val
        );
        // No shell-draggable surface at this click (background, app-owned
        // content, or outside the focused surface): drag must not begin and
        // no window may move. Detailed cause is in shell.drag.begin.reject.
        {
            static mut SILK_DRAG_REJECT_BUDGET: u32 = 8;
            if SILK_DRAG_REJECT_BUDGET > 0 {
                SILK_DRAG_REJECT_BUDGET -= 1;
                serial_println!("[silk.drag.reject] reason=no_surface ok=1");
            }
        }
    }
    if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
        let new_focus = FOCUSED_SURFACE_ID;
        let (kind, target_id) = hit_target_label(target, silkbar_handled);
        let ok = if matches!(target, HitTarget::None) {
            1u8
        } else {
            (new_focus != 0) as u8
        };
        serial_println!(
            "[shell.interact.stage.click_focus] target={} kind={} old_focus={} new_focus={} ok={}",
            target_id, kind, old_focus, new_focus, ok
        );
        shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_CLICK);
        shell_interaction_contract_try_done();
    }
    if CLICK_DRAG_PROOF_ENABLED {
        let new_focus = FOCUSED_SURFACE_ID;
        let (target_id, changed) = match target {
            HitTarget::Surface(sid) => (sid, (new_focus != old_focus) as u8),
            HitTarget::FrameChrome { frame_id, .. } => (frame_id as u64, (new_focus != old_focus) as u8),
            HitTarget::None => (0u64, (new_focus != old_focus) as u8),
        };
        serial_println!(
            "[click.focus.commit] old_focus={} new_focus={} target={} changed={} ok=1",
            old_focus, new_focus, target_id, changed
        );
    }
    (target, silkbar_handled)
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
