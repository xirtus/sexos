// SPDX-License-Identifier: GPL-3.0-only
//! Main PDX message opcode dispatcher extracted from `main.rs`.

#[allow(unused_imports)]
use crate::*;

pub(crate) enum DispatchOutcome {
    Done { mutated: bool },
    Continue,
}

pub(crate) fn dispatch_pdx_message(msg: &mut sex_pdx::PdxMessage) -> DispatchOutcome {
    let mut mutated = false;
        match msg.type_id {
                OP_AUTODEMO_TICK => {
                    unsafe { maybe_run_cursor_autodemo(); }
                    pdx_reply(msg.caller_pd, 0);
                }
                OP_SHELL_BIND_BUFFER => {
                    if !app_custody::buffer_sender(msg.caller_pd) { return DispatchOutcome::Continue; }
                    let buffer_handle = msg.arg0;
                    serial_println!("[silk-shell] Binding buffer {:#x} to sexdrive window", buffer_handle);

                    unsafe {
                        let mut found = false;
                        for w in WINDOWS.iter_mut() {
                            if w.desc.window_id == 2 {
                                w.desc.buffer_handle = buffer_handle;
                                found = true;
                                break;
                            }
                        }
                        if !found {
                            WINDOWS.push(WindowState {
                                desc: WindowDescriptor {
                                    window_id: 2,
                                    buffer_handle,
                                    x: 100, y: 100, width: 1024, height: 768,
                                    z_index: 1, focus_state: 1,
                                }
                            });
                            FOCUS_ID = 2;
                        }
                    }
                    mutated = true;
                }
                OP_SHELL_LAUNCH_REQUEST => {
                    // Fire-and-forget launch request from Spindle via SLOT_SHELL
                    let app_id = msg.arg0 as u8;
                    let app_name = match app_id {
                        0 => "Spindle", 1 => "Quil", 2 => "Linen",
                        3 => "Bell", 4 => "Atlas", 5 => "Collar", 6 => "Mesh",
                        7 => "WebStub",
                        _ => "Unknown",
                    };
                    serial_println!("[shell.launch.request.recv] app={} ok=1 reason=received_via_slot_shell", app_name);
                    // Call existing launcher/focus path for known apps
                    let sid: u64 = match app_id {
                        1 => 201, // Quil
                        2 => 200, // Linen
                        7 => 205, // WebStub placeholder (SID 205, collision-free)
                        _ => 0,
                    };
                    let executed = sid != 0;
                    if executed {
                        unsafe { open_app_in_active_scene_by_sid(sid); }
                        serial_println!("[shell.launch.request.exec] app={} sid={} ok=1 reason=focused_via_existing_path", app_name, sid);
                    } else if app_id == 0 {
                        serial_println!("[shell.launch.request.exec] app={} sid=0 ok=1 reason=already_active_self", app_name);
                    } else {
                        serial_println!("[shell.launch.request.exec] app={} sid=0 ok=0 reason=no_focus_path_nonfocusable_or_deferred", app_name);
                    }
                }
                OP_USB_MOUSE_REPORT => {
                    if msg.caller_pd!=sex_pdx::shell_ready::INPUT_PD_ID||msg.caller_task!=sex_pdx::shell_ready::INPUT_PD_ID {return DispatchOutcome::Continue;}
                    if unsafe{DISPLAY_SCALE.pending()}{return DispatchOutcome::Continue;}
                    // Locked: its buttons must not click the windows under the lock surface
                    // (the pointer itself moves through EV_REL/EV_ABS, `lock::input`).
                    if lock::locked() {return DispatchOutcome::Continue;}
                    // AP14: pointer producer shell marker
                    unsafe {
                        static mut PTR_PRODUCER_SHELL_EMITTED: bool = false;
                        if !PTR_PRODUCER_SHELL_EMITTED {
                            PTR_PRODUCER_SHELL_EMITTED = true;
                            serial_println!("[usb.pointer.producer.shell] pointer=1 ok=1");
                        }
                    }
                    let buttons = msg.arg1 as u8;
                    let packed = msg.arg2;
                    let dx = (packed as u8) as i8;
                    let dy = ((packed >> 8) as u8) as i8;
                    let wheel = ((packed >> 16) as u8) as i8;
                    serial_println!("[shell.recv.usb_mouse]");
                    serial_println!(
                        "[shell.recv.usb_mouse.decode.ok] buttons={:#x} dx={} dy={} wheel={}",
                        buttons,
                        dx,
                        dy,
                        wheel
                    );
                    serial_println!("[shell.pointer.usb_state.start]");
                    unsafe {
                        // Surface-lifetime safety guards before any focus/drag operation
                        clear_focus_if_dead();
                        clear_drag_if_dead();
                        clear_resize_if_dead();
                        clear_hover_if_dead();
                        clear_hover_if_wrong_scene();
                        if !POINTER_USB_STATE_INIT {
                            POINTER_X = desktop_width() / 2;
                            POINTER_Y = desktop_height() / 2;
                            POINTER_USB_STATE_INIT = true;
                        }
                        // POINTER_X/Y is NOT updated from dx/dy here.
                        // Real USB cursor movement comes from HID EV_REL (forwarded by sexinput's
                        // normalizer). This eliminates the dx/dy double-apply bug where both the USB
                        // handler and the HID EV_REL handler applied the same delta.
                        // The synthetic click-focus proof uses EV_ABS before button down to set
                        // the click position explicitly, so it is unaffected by this change.
                        POINTER_BUTTONS = buttons & 0x07;
                        if buttons&1!=0&&recording_stop_hit(POINTER_X,POINTER_Y){return DispatchOutcome::Continue;}
                        POINTER_WHEEL_ACCUM = POINTER_WHEEL_ACCUM.saturating_add(wheel as i32);
                        serial_println!(
                            "[shell.pointer.usb_state.ok] x={} y={} buttons={:#x} wheel={}",
                            POINTER_X,
                            POINTER_Y,
                            POINTER_BUTTONS,
                            POINTER_WHEEL_ACCUM
                        );
                        if dx != 0 || dy != 0 || buttons != 0 || wheel != 0 {
                            serial_println!(
                                "[shell.pointer.usb_state.nonzero.ok] x={} y={} buttons={:#x} wheel={} dx={} dy={}",
                                POINTER_X,
                                POINTER_Y,
                                POINTER_BUTTONS,
                                POINTER_WHEEL_ACCUM,
                                dx,
                                dy
                            );
                        }
                        // AP14: pointer producer click_drag marker
                        unsafe {
                            static mut PTR_PRODUCER_CLICK_DRAG_EMITTED: bool = false;
                            if !PTR_PRODUCER_CLICK_DRAG_EMITTED && (dx != 0 || dy != 0 || buttons != 0) {
                                PTR_PRODUCER_CLICK_DRAG_EMITTED = true;
                                let has_click: u8 = if (buttons & 0x01) != 0 { 1 } else { 0 };
                                let has_drag: u8 = if matches!(INTERACTION, InteractionState::Dragging { .. }) { 1 } else { 0 };
                                serial_println!("[usb.pointer.producer.click_drag] click={} drag={} ok=1",
                                    has_click, has_drag);
                            }
                        }
                        // Left-button down edge → click-to-focus hit-test.
                        let left_held = (buttons & 0x01) != 0;
                        if left_held && (INTERACTION == InteractionState::Idle || matches!(INTERACTION, InteractionState::PanelActive { .. })) {
                            try_transition(InteractionState::ClickPending);
                            let (target, silkbar_handled) = click_hit_test_and_focus(POINTER_X, POINTER_Y, buttons);
                            // Budgeted real-click target marker.
                            // Fires for OP_USB_MOUSE_REPORT path (real USB + synthetic click-focus proof).
                            // Budget 16: synthetic proof consumes ~1 slot, real clicks use the rest.
                            unsafe {
                                static mut CLICK_REAL_TARGET_BUDGET: u32 = 16;
                                let rem = &mut CLICK_REAL_TARGET_BUDGET;
                                if *rem > 0 {
                                    *rem -= 1;
                                    let (kind, target_id) = hit_target_label(target, silkbar_handled);
                                    serial_println!("[shell.click.real.target] x={} y={} target={} kind={}",
                                        POINTER_X, POINTER_Y, target_id, kind);
                                }
                            }
                        } else if !left_held {
                            let _ = meta_hub_glue::release(POINTER_X, POINTER_Y);
                            match INTERACTION {
                                InteractionState::ClickPending => {
                                    let _ = space_slide_glue::overview_release(POINTER_X, POINTER_Y);
                                    try_transition(InteractionState::Idle);
                                }
                                InteractionState::Dragging { surface_id, .. } => {
                                    serial_println!("[shell.interact.drag.end] sid={} x={} y={}", surface_id, POINTER_X, POINTER_Y);
                                    silk_drag_end_mark(surface_id);
                                    if try_snap_on_drag_release(surface_id, POINTER_X, POINTER_Y) {
                                        mutated = true;
                                    }
                                    retile_around_floating(surface_id);
                                    try_transition(InteractionState::Idle);
                                }
                                InteractionState::Resizing { surface_id, edge, pending_dx, pending_dy, .. } => {
                                    serial_println!("[silk.resize.end] sid={} edge={:?} x={} y={} dx={} dy={}",
                                        surface_id, edge, POINTER_X, POINTER_Y, pending_dx, pending_dy);
                                    retile_around_floating(surface_id);
                                    try_transition(InteractionState::Idle);
                                }
                                _ => {}
                            }
                        }
                        // Move cursor surface to updated pointer position.
                        serial_println!("[shell.cursor_surface.move.start] id={:#x} x={} y={}", SURFACE_ID_CURSOR, POINTER_X, POINTER_Y);
                        send_cursor_checked(POINTER_X, POINTER_Y, "usb");
                        serial_println!("[shell.cursor_surface.move.ok]");
                        // Budgeted diagnostic for cursor position after USB mouse report.
                        unsafe {
                            static mut CURSOR_MOVE_BUDGET: u32 = 16;
                            let remaining = &mut CURSOR_MOVE_BUDGET;
                            if *remaining > 0 {
                                *remaining -= 1;
                                serial_println!("[shell.cursor.move] x={} y={}", POINTER_X, POINTER_Y);
                            }
                        }
                        // ── USB drag movement: move drag target surface by delta while button held ──
                        // clear_drag_if_dead() transitions to Idle if the drag target died,
                        // so the next call will naturally skip movement.
                        // Uses the Drag state's recorded surface_id (not FOCUSED_SURFACE_ID)
                        // so focus changes during drag do not corrupt the target.
                        clear_drag_if_dead();
                        if drag_move_focused(dx as i32, dy as i32) {
                            mutated = true;
                        }
                        space_slide_glue::on_pointer_move(POINTER_X, POINTER_Y);
        meta_hub_glue::on_pointer_move(POINTER_X, POINTER_Y);
                        if resize_accumulate_delta(dx as i32, dy as i32) {
                            mutated = true;
                        }
                        if apply_resize_geometry(dx as i32, dy as i32) {
                            mutated = true;
                        }
                    }
                    // AP14: pointer producer done marker
                    unsafe {
                        static mut PTR_PRODUCER_DONE_EMITTED: bool = false;
                        if !PTR_PRODUCER_DONE_EMITTED {
                            PTR_PRODUCER_DONE_EMITTED = true;
                            serial_println!("[usb.pointer.producer.done] ok=1");
                        }
                    }
                }
                OP_HID_EVENT => {
                    // Fixed BOOT sexinput main task, authenticated by IPC metadata.
                    if msg.caller_pd!=sex_pdx::shell_ready::INPUT_PD_ID || msg.caller_task!=sex_pdx::shell_ready::INPUT_PD_ID {return DispatchOutcome::Continue;}
                    if lock::input(msg.arg2, msg.arg0, msg.arg1) { return DispatchOutcome::Continue; }
                    let scancode = msg.arg0 as u8;
                    let value = msg.arg1; // 1=pressed, 0=released
                    let event_class = msg.arg2; // EV_KEY, EV_REL, EV_ABS, EV_BTN
                    if unsafe{DISPLAY_SCALE.pending()}&&matches!(event_class,EV_ABS|EV_REL|EV_BTN|EV_WHEEL){return DispatchOutcome::Continue;}

                    if event_class==EV_WHEEL {unsafe{browser_wheel_input(msg.arg0,msg.arg1);}return DispatchOutcome::Continue;}

                    // Raw HID receive proof: log raw args before any EV dispatch.
                    // Budget 64 covers boot + first ~30 seconds of cursor movement.
                    unsafe {
                        static mut HID_RAW_BUDGET: u32 = 64;
                        let r = &mut HID_RAW_BUDGET;
                        if *r > 0 {
                            *r -= 1;
                            sex_pdx::serial_input_record!(("[silk-shell.hid.raw] payload=redacted"); ("[silk-shell.hid.raw] class={} a0={:#x} a1={:#x} a2={:#x} caller={}",
                                event_class, msg.arg0, msg.arg1, msg.arg2, msg.caller_pd));
                            sex_pdx::serial_input_record!(("[silk-shell.hid.recv] payload=redacted"); ("[silk-shell.hid.recv] class={} code={} value={} a0={} a1={} a2={}",
                                event_class, scancode, value, msg.arg0, msg.arg1, msg.arg2));
                        }
                    }

                    unsafe {
                        if event_class == EV_KEY && scancode == 0x43 && value == 0 {
                            F9_TOGGLE_DOWN = false;
                        }
                        // Track Ctrl modifier for Spiderweb chords (Ctrl+R / Ctrl+P).
                        if event_class == EV_KEY && scancode == 0x1D {
                            SPINDLE_CTRL_DOWN = value == 1;
                        }

                        // KEYBOARD_EDGE_PROOF_V1: budgeted receive marker for any EV_KEY.
                        if event_class == EV_KEY {
                            static mut KEY_RECV_BUDGET: u32 = 4;
                            if KEY_RECV_BUDGET > 0 {
                                KEY_RECV_BUDGET -= 1;
                                sex_pdx::serial_input_record!(("[shell.key.ev_key.received] payload=redacted"); ("[shell.key.ev_key.received code={:#x} value={}]", scancode, value));
                                sex_pdx::serial_input_record!(("[silk-shell.key.recv] payload=redacted"); ("[silk-shell.key.recv] code={} down={} mod={} focused={}",
                                    scancode,
                                    value,
                                    SPINDLE_CTRL_DOWN as u8,
                                    FOCUSED_SURFACE_ID));
                            }
                            // [usb.keyboard.shell.recv] — one-shot proof marker
                            static mut USB_KBD_SHELL_RECV_EMITTED: bool = false;
                            if !USB_KBD_SHELL_RECV_EMITTED {
                                USB_KBD_SHELL_RECV_EMITTED = true;
                                sex_pdx::serial_input_record!(("[usb.keyboard.shell.recv] payload=redacted"); ("[usb.keyboard.shell.recv] key={} ok=1", scancode));
                            }
                        }

                        // ── Event-class dispatch ──
                        if event_class==EV_KEY {KEY_KEYPAD=msg.arg0>>8&1==1;}
                        if event_class==EV_KEY && desktop_shortcut(scancode,value) {
                            mutated=true;
                        } else if event_class == EV_KEY && value == 1 {
                            // ── Debug keyboard cursor fallback (main dispatch path) ──────────
                            // SEXOS_KEYBOARD_CURSOR=1 only. Fires keytrace for every key-down.
                            // WASD/arrow keys also move the cursor directly from this path.
                            // Runs BEFORE focus routing so cursor moves regardless of focused surface.
                            // Does NOT consume the key — normal routing continues after.
                            // This mirrors the handle_hid_event cursor debug for live PS/2 input.
                            unsafe {
                                if KEYBOARD_CURSOR_DEBUG_ENABLED {
                                    static mut MAIN_KEYTRACE_BUDGET: u32 = 64;
                                    if MAIN_KEYTRACE_BUDGET > 0 {
                                        MAIN_KEYTRACE_BUDGET -= 1;
                                        sex_pdx::serial_input_record!(("[keyboard.cursor.debug.keytrace] payload=redacted"); ("[keyboard.cursor.debug.keytrace] key={:#04x} pressed=1 ok=1",
                                            scancode));
                                    }
                                    const KBD_CURSOR_STEP: i32 = 32;
                                    match scancode {
                                        0x4B | 0x4D | 0x48 | 0x50 | 0x11 | 0x1E | 0x1F | 0x20 => {
                                            if !KEYBOARD_CURSOR_DEBUG_BEGUN {
                                                serial_println!("[keyboard.cursor.debug.begin] ok=1");
                                                KEYBOARD_CURSOR_DEBUG_BEGUN = true;
                                            }
                                            let old_x = POINTER_X;
                                            let old_y = POINTER_Y;
                                            let (kdx, kdy): (i32, i32) = match scancode {
                                                0x4B | 0x1E => (-KBD_CURSOR_STEP, 0),
                                                0x4D | 0x20 => (KBD_CURSOR_STEP, 0),
                                                0x48 | 0x11 => (0, -KBD_CURSOR_STEP),
                                                0x50 | 0x1F => (0, KBD_CURSOR_STEP),
                                                _ => (0, 0),
                                            };
                                            send_cursor_checked(old_x + kdx, old_y + kdy, "keyboard_cursor_debug");
                                            if KEYBOARD_CURSOR_MOVE_BUDGET > 0 {
                                                KEYBOARD_CURSOR_MOVE_BUDGET -= 1;
                                                sex_pdx::serial_input_record!(("[keyboard.cursor.debug.move] payload=redacted"); ("[keyboard.cursor.debug.move] key={:#04x} dx={} dy={} old_x={} old_y={} new_x={} new_y={} ok=1",
                                                    scancode, kdx, kdy, old_x, old_y, POINTER_X, POINTER_Y));
                                            }
                                            if !KEYBOARD_CURSOR_DEBUG_DONE {
                                                serial_println!("[keyboard.cursor.debug.done] ok=1");
                                                KEYBOARD_CURSOR_DEBUG_DONE = true;
                                            }
                                            mutated = true;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            // Focused text sink (main dispatch path): same policy
                            // as the handle_hid_event drain path.
                            let sink_consumed = silk_text_sink_key(scancode, value);
                            let reserved_ui_action = if sink_consumed { None } else { scancode_to_action(scancode) };
                            let reserved_ui_key = reserved_ui_action.is_some() || sink_consumed;
                            // Track C2: key routing proof
                            if !reserved_ui_key && quil_has_focus() {
                                unsafe {
                                    static mut KEY_ROUTE_BUDGET: u32 = 16;
                                    let b = &mut KEY_ROUTE_BUDGET;
                                    if *b > 0 {
                                        *b -= 1;
                                        sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] owner=quil sid={} scancode={:#x}", FOCUSED_SURFACE_ID, scancode));
                                    }
                                }
                                // AP9: key route liveness guard
                                {
                                    let live = surface_is_alive(FOCUSED_SURFACE_ID) as u8;
                                    surface_input_lifetime_mark_key_route(FOCUSED_SURFACE_ID, live, 1, live);
                                }
                                pdx_call(SLOT_QUIL, OP_HID_EVENT, scancode as u64, value, EV_KEY);
                                mutated = true;
                            } else if !reserved_ui_key && FOCUSED_SURFACE_ID == SURFACE_ID_LINEN {
                                unsafe {
                                    static mut KEY_ROUTE_BUDGET_LINEN: u32 = 16;
                                    let b = &mut KEY_ROUTE_BUDGET_LINEN;
                                    if *b > 0 {
                                        *b -= 1;
                                        sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] owner=linen sid={} scancode={:#x}", SURFACE_ID_LINEN, scancode));
                                    }
                                }
                                // AP9: key route liveness guard
                                {
                                    let live = surface_is_alive(SURFACE_ID_LINEN) as u8;
                                    surface_input_lifetime_mark_key_route(SURFACE_ID_LINEN, live, 1, live);
                                }
                                pdx_call(sex_pdx::SLOT_LINEN, OP_HID_EVENT, scancode as u64, value, EV_KEY);
                                mutated = true;
                            }

                            // ── Scene Settings panel key intercept ──────────────
                            // When panel visible, route 1/2/3/Esc to panel commands.
                            // [shell.scene.settings.panel.key] budget 16.
                            // F7 (0x41) falls through to normal dispatch unchanged.
                            let mut panel_consumed = false;
                            if SCENE_SETTINGS_ACTIVE && !reserved_ui_key {
                                static mut PANEL_KEY_BUDGET: u32 = 16;
                                let b = &mut PANEL_KEY_BUDGET;
                                match scancode {
                                    0x01 => { // Esc → close panel; consumed to prevent AccessZoomToggle
                                        pdx_call(SLOT_DISPLAY, 0xEE, SURFACE_ID_SCENE_SETTINGS, 0, 0);
                                        SCENE_SETTINGS_ACTIVE = false;
                                        try_transition(InteractionState::Idle);
                                        mutated = true;
                                        panel_consumed = true;
                                        if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.panel.key] cmd=close"); }
                                    }
                                    0x02 => { // Key 1 → cycle preset (like F5)
                                        cycle_scene_render_token_preset();
                                        mutated = true;
                                        panel_consumed = true;
                                        if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.panel.key] cmd=preset"); }
                                    }
                                    0x03 => { // Key 2 → cycle tint (like F6)
                                        cycle_custom_tint();
                                        mutated = true;
                                        panel_consumed = true;
                                        if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.panel.key] cmd=tint"); }
                                    }
                                    0x04 => { // Key 3 → toggle top bar (like F4)
                                        if toggle_top_bar_for_active_frame() {
                                            mutated = true;
                                        }
                                        panel_consumed = true;
                                        if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.panel.key] cmd=topbar"); }
                                    }
                                    // All other scancodes (including F7=0x41) fall through to normal dispatch
                                    _ => {}
                                }
                            }
                            // ── Command palette keyboard intercept: consume keys when palette open ──
                            if !panel_consumed && COMMAND_PALETTE_OPEN && palette_search_intercept(scancode) {
                                mutated = true; panel_consumed = true;
                            }
                            if !panel_consumed && COMMAND_PALETTE_OPEN {
                                match scancode {
                                    0x24 => { palette_select_next(); mutated = true; } // J - next
                                    0x25 => { palette_select_prev(); mutated = true; } // K - prev
                                    0x1C => { // Enter - execute
                                        if palette_execute_from_key() { toggle_command_palette(); }
                                        mutated = true;
                                    }
                                    0x01 => { // Escape - close
                                        toggle_command_palette();
                                        mutated = true;
                                    }
                                    0x29 => { // backtick - close
                                        toggle_command_palette();
                                        mutated = true;
                                    }
                                    _ => {} // pass through to normal dispatch
                                }
                                if mutated { panel_consumed = true; }
                            }
                            // ── Atlas keyboard intercept: consume non-F10 keys when Atlas active ──
                            if panel_consumed {
                                // panel or palette handled key; skip Atlas and action dispatch
                            // FOCUS_NAV_LIVE_V1: dropped !reserved_ui_key guard — Atlas is a
                            // modal overlay; its digit-select (0x02-0x06) and arrow keys are
                            // reserved shell scancodes, so the guard made live keyboard nav
                            // unreachable (proofs called handle_atlas_keyboard directly).
                            } else if ATLAS_MODE_ENABLED && scancode != 0x44 /* F10 falls through to ToggleAtlas */ {
                                handle_atlas_keyboard(scancode);
                                mutated = true;
                            // ── Bell focused-surface navigation: J/K nav + Enter detail proof ──
                            // FOCUS_NAV_LIVE_V1: dropped !reserved_ui_key guard — every key in
                            // this whitelist is a reserved scancode, so the branch was dead live
                            // (same wall Quil had; matches the Mesh/Spindle pattern).
                            } else if FOCUSED_SURFACE_ID == SURFACE_ID_BELL_PLACEHOLDER
                                && (scancode == 0x24 || scancode == 0x25 || scancode == 0x1C
                                    || scancode == 0x01 || scancode == 0x0E
                                    || scancode == 0x1A || scancode == 0x1B)
                            {
                                sex_pdx::serial_input_record!(("[bell.key.recv] payload=redacted"); ("[bell.key.recv] code={} down={} mod=0", scancode, value));
                                match scancode {
                                    0x24 => {
                                        serial_println!("[bell.keyboard.next] sid={}", FOCUSED_SURFACE_ID);
                                        bell_select_next_row();
                                    }
                                    0x25 => {
                                        serial_println!("[bell.keyboard.prev] sid={}", FOCUSED_SURFACE_ID);
                                        bell_select_prev_row();
                                    }
                                    0x1C => {
                                        serial_println!("[bell.keyboard.enter] sid={}", FOCUSED_SURFACE_ID);
                                        bell_emit_selected_event_detail_proof();
                                    }
                                    0x01 | 0x0E => {
                                        bell_close_detail();
                                    }
                                    0x1A | 0x1B => {
                                        let _ = bell_cycle_lane();
                                    }
                                    _ => {}
                                }
                                mutated = true;
                            // ── Collar focused-surface: J/K grant nav + Enter detail + Esc/Bksp close ──
                            // FOCUS_NAV_LIVE_V1: Collar's grant nav existed only behind a
                            // synthetic proof; this wires the live path, mirroring Bell.
                            } else if FOCUSED_SURFACE_ID == SURFACE_ID_COLLAR
                                && (scancode == 0x24 || scancode == 0x25 || scancode == 0x1C
                                    || scancode == 0x01 || scancode == 0x0E)
                            {
                                sex_pdx::serial_input_record!(("[collar.key.recv] payload=redacted"); ("[collar.key.recv] code={} down={} mod=0", scancode, value));
                                match scancode {
                                    0x24 => {
                                        collar_select_next_grant();
                                    }
                                    0x25 => {
                                        collar_select_prev_grant();
                                    }
                                    0x1C => {
                                        let _ = collar_emit_selected_grant_detail();
                                    }
                                    0x01 | 0x0E => {
                                        let _ = toggle_collar();
                                    }
                                    _ => {}
                                }
                                mutated = true;
                            // ── Mesh focused-surface: keyboard map navigation + detail + close/back ──
                            // Consumes: J=0x24, K=0x25, Enter=0x1C, PrintScreen=0x59,
                            //           Escape=0x01, F11=0x57 (close/back), Backspace=0x0E
                            // Removed !reserved_ui_key guard so reserved keys (Esc, Enter, Backspace,
                            // F11) reach Mesh when focused, matching Spindle pattern.
                            } else if FOCUSED_SURFACE_ID == SURFACE_ID_MESH
                                && (scancode == 0x24 || scancode == 0x25 || scancode == 0x1C
                                    || scancode == 0x59 || scancode == 0x01 || scancode == 0x57
                                    || scancode == 0x0E)
                            {
                                sex_pdx::serial_input_record!(("[mesh.key.recv] payload=redacted"); ("[mesh.key.recv] code={} down={} mod={}", scancode, value, SPINDLE_CTRL_DOWN as u8));
                                match scancode {
                                    // ── J: next node ──
                                    0x24 => {
                                        let old_row = MESH_SELECTED_ROW;
                                        mesh_select_next_row();
                                        let new_row = MESH_SELECTED_ROW;
                                        let vis = mesh_visible_fact_count();
                                        serial_println!("[mesh.node.nav] old={} new={} count={}", old_row, new_row, vis);
                                    }
                                    // ── K: previous node ──
                                    0x25 => {
                                        let old_row = MESH_SELECTED_ROW;
                                        mesh_select_prev_row();
                                        let new_row = MESH_SELECTED_ROW;
                                        let vis = mesh_visible_fact_count();
                                        serial_println!("[mesh.node.nav] old={} new={} count={}", old_row, new_row, vis);
                                    }
                                    // ── Enter: detail selected node ──
                                    0x1C => {
                                        let idx = MESH_SELECTED_ROW;
                                        let (node_id, ok, reason) = match mesh_selected_fact_snapshot() {
                                            Some(ref f) => (f.fact_id, 1u8, "selected" as &str),
                                            None => (0u64, 0u8, "no_fact"),
                                        };
                                        serial_println!("[mesh.node.detail] idx={} node_id={} ok={} reason={}", idx, node_id, ok, reason);
                                        // N8: Emit detail proof markers.
                                        if mesh_emit_selected_fact_detail_proof() {
                                            // N11: Focus Linen at selected fact after successful proof.
                                            if let Some(fact) = mesh_selected_fact_snapshot() {
                                                mesh_focus_linen_at_selected_fact(&fact);
                                            }
                                        }
                                    }
                                    // N14: Open selected fact's linked object in Quil via PrintScreen.
                                    // Reuses existing open_linen_object_in_quil() which contains the
                                    // Collar gate (LinkObjectToBuffer → grant table lookup). Mesh cannot bypass
                                    // Collar because the gate is inside the callee, not at the call site.
                                    0x59 => {
                                        serial_println!("[mesh.node.detail] idx={} node_id={} ok={} reason={}",
                                            MESH_SELECTED_ROW,
                                            mesh_selected_fact_snapshot().map(|f| f.fact_id).unwrap_or(0),
                                            1, "open_in_quil");
                                        if let Some(fact) = mesh_selected_fact_snapshot() {
                                            open_linen_object_in_quil(fact.subject_id);
                                        }
                                    }
                                    // ── Escape / F11 / Backspace: close/back ──
                                    // Minimize/close the Mesh surface.
                                    0x01 | 0x57 | 0x0E => {
                                        let was_visible = mesh_is_visible_in_active_scene();
                                        toggle_mesh();
                                        let still_visible = mesh_is_visible_in_active_scene();
                                        let ok = if was_visible && !still_visible { 1u8 } else { 0u8 };
                                        serial_println!("[mesh.overlay.toggle] enabled={} ok={} reason=close_back",
                                            still_visible as u8, ok);
                                    }
                                    _ => {}
                                }
                                mutated = true;
                            // ── Spindle focused-surface: capture printable input + dispatch commands ──
                            // Consumes: Enter, Backspace, Escape, Space, alphanumeric.
                            // All other keys fall through to scancode_to_action unchanged.
                            } else if FOCUSED_SURFACE_ID!=SURFACE_ID_SPINDLE && spindle_has_focus() && is_spindle_text_key(scancode) {
                                // Fresh subject gets only native dispatch, never predecessor YARN state.
                                pdx_call(SLOT_SPINDLE,OP_HID_EVENT,spindle_key_word(scancode),value,EV_KEY);
                                mutated=true;
                            } else if FOCUSED_SURFACE_ID == SURFACE_ID_SPINDLE
                                && is_spindle_text_key(scancode)
                            {
                                static mut MAIN_DISPATCH_SPINDLE_REACH_BUDGET: u32 = 32;
                                if MAIN_DISPATCH_SPINDLE_REACH_BUDGET > 0 {
                                    MAIN_DISPATCH_SPINDLE_REACH_BUDGET -= 1;
                                    serial_println!("[silk-shell.main_dispatch.spindle.reach] scancode={:#x}", scancode);
                                }
                                // Forward key event to Spindle PD 12 via SLOT_SPINDLE
                                pdx_call(SLOT_SPINDLE, OP_HID_EVENT, spindle_key_word(scancode), 1, EV_KEY);
                                sex_pdx::serial_input_record!(("[spindle.input.recv] payload=redacted"); ("[spindle.input.recv] scancode={:#x}", scancode));
                                unsafe {
                                    static mut SPINDLE_ROUTE_BUDGET: u32 = 32;
                                    let b = &mut SPINDLE_ROUTE_BUDGET;
                                    if *b > 0 {
                                        *b -= 1;
                                        sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] target=spindle sid={} code={} down={}",
                                            SURFACE_ID_SPINDLE,
                                            scancode,
                                            value));
                                    }
                                }
                                // Priority: Ctrl chords → Spiderweb → vi-normal → insert.
                                if SPINDLE_CTRL_DOWN && scancode == 0x11 { // Ctrl+W — session switch
                                    spindle_session_switch();
                                } else if SPINDLE_CTRL_DOWN && scancode == 0x13 { // Ctrl+R
                                    spiderweb_open(SpiderwebMode::History);
                                } else if SPINDLE_CTRL_DOWN && scancode == 0x19 { // Ctrl+P
                                    spiderweb_open(SpiderwebMode::Command);
                                } else if SPIDERWEB_OPEN {
                                    spiderweb_handle_key(scancode);
                                } else if SPINDLE_VI_NORMAL && scancode != 0x1C {
                                    spindle_vi_normal_key(scancode);
                                } else { match scancode {
                                    0x1C => { // Enter — dispatch command
                                        serial_println!("[spindle.enter] len={}", YARN.cmd_len);
                                        spindle_dispatch();
                                    }
                                    0x0E => { // Backspace — delete before cursor
                                        if SPINDLE_VI_CUR > 0 {
                                            YARN.history_pos = -1;
                                            spindle_vi_delete_at(SPINDLE_VI_CUR - 1);
                                            serial_println!("[spindle.key.backspace] len={}", YARN.cmd_len);
                                            serial_println!("[spindle.line.edit] op=backspace len={}", YARN.cmd_len);
                                            serial_println!("[spindle.line.cursor] pos={} len={}", SPINDLE_VI_CUR, YARN.cmd_len);
                                        }
                                    }
                                    0x01 => { // Escape — enter normal vi mode
                                        if !SPINDLE_VI_NORMAL {
                                            SPINDLE_VI_NORMAL = true;
                                            SPINDLE_VI_PENDING_D = false;
                                            if SPINDLE_VI_CUR > 0 && SPINDLE_VI_CUR == YARN.cmd_len {
                                                SPINDLE_VI_CUR -= 1;
                                            }
                                            serial_println!("[spindle.vi.mode] mode=normal");
                                            serial_println!("[spindle.line.cursor] pos={} len={}", SPINDLE_VI_CUR, YARN.cmd_len);
                                        }
                                    }
                                    0x0F => { // Tab — accept ghost autosuggest if present
                                        if !spindle_ghost_accept() {
                                            serial_println!("[spindle.key.tab] no_ghost");
                                        }
                                    }
                                    0x48 => { // Up — history recall previous
                                        spindle_history_up();
                                    }
                                    0x50 => { // Down — history recall next
                                        spindle_history_down();
                                    }
                                    0x4D => { // Right — accept ghost autosuggest if present
                                        if !spindle_ghost_accept() {
                                            serial_println!("[spindle.key.right] no_ghost");
                                        }
                                    }
                                    _ => {
                                        if let Some(ch) = spindle_scan_to_char(scancode) {
                                            if ch != b' ' || scancode == 0x39 {
                                                YARN.history_pos = -1;
                                                spindle_vi_insert_at(SPINDLE_VI_CUR, ch);
                                                serial_println!("[spindle.key.char] ch={}", ch as char);
                                                serial_println!("[spindle.line.edit] op=push ch={} len={}", ch as char, YARN.cmd_len);
                                                serial_println!("[spindle.line.cursor] pos={} len={}", SPINDLE_VI_CUR, YARN.cmd_len);
                                            }
                                        }
                                    }
                                }}
                                mutated = true;
                            // ── Quil focused-surface: reserved text-key passthrough ──
                            // QUIL_TEXT_BUFFER_STUB_V1: reserved UI keys (Enter/
                            // Backspace/Esc/letters/digits) reach Quil's palette +
                            // text buffer when Quil is focused, matching the Mesh/
                            // Spindle pattern above. Non-reserved keys are already
                            // routed by the early owner=quil branch, hence the
                            // reserved_ui_key guard here (avoids double-send).
                            } else if quil_has_focus()
                                && reserved_ui_key && is_quil_text_key(scancode)
                            {
                                static mut MAIN_DISPATCH_QUIL_TEXT_BUDGET: u32 = 32;
                                if MAIN_DISPATCH_QUIL_TEXT_BUDGET > 0 {
                                    MAIN_DISPATCH_QUIL_TEXT_BUDGET -= 1;
                                    sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] target=quil sid={} code={} down={}",
                                        FOCUSED_SURFACE_ID, scancode, value));
                                }
                                // AP9: key route liveness guard
                                {
                                    let live = surface_is_alive(FOCUSED_SURFACE_ID) as u8;
                                    surface_input_lifetime_mark_key_route(FOCUSED_SURFACE_ID, live, 1, live);
                                }
                                pdx_call(SLOT_QUIL, OP_HID_EVENT, scancode as u64, value, EV_KEY);
                                mutated = true;
                            // ── Linen focused-surface: Enter/Space → OpenIntent → Quil ──
                            // FOCUS_NAV_LIVE_V1: dropped !reserved_ui_key guard — Enter (0x1C)
                            // is reserved (AccessActivate), so the Enter path was dead live and
                            // only Space worked. Linen-focused Enter now opens the selected
                            // object instead of AccessActivate.
                            } else if FOCUSED_SURFACE_ID == SURFACE_ID_LINEN
                                && (scancode == 0x1C || scancode == 0x39)
                            {
                                let obj_id = linen_selected_object_id();
                                if obj_id != 0 {
                                    let mut idx: usize = 0;
                                    for (i, slot) in LINEN_OBJECTS.iter().enumerate() {
                                        if let Some(obj) = slot {
                                            if obj.object_id == obj_id {
                                                idx = i;
                                                break;
                                            }
                                        }
                                    }
                                    linen_queue_open(obj_id, idx as u64);
                                    serial_println!("[linen.open_intent.send] id={} idx={}", obj_id, idx);
                                    serial_println!("[linen.sync_reply.skip] path=OP_LINEN_OPEN_INTENT reason=fire_and_forget");

                                    // Fire-and-forget: Linen always replies 0 (accepted).
                                    // Route accepted intent to Quil directly without blocking.
                                    open_linen_object_in_quil(obj_id);
                                    serial_println!("[linen.open_intent.quil.open] id={} idx={} ok=1 path=fire_and_forget", obj_id, idx);
                                    serial_println!("[linen.open.nonblocking] path=intent ok=1 reason=fire_and_forget");
                                } else {
                                    serial_println!("[linen.open_intent.skip] reason=no_object");
                                }
                                mutated = true;
                            } else if let Some(action) = reserved_ui_action {
                                let kbd_ui_focus_old = FOCUSED_SURFACE_ID;
                                let kbd_ui_frame = frame_for_surface(kbd_ui_focus_old).unwrap_or(0);
                                let kbd_ui_sid = kbd_ui_focus_old;
                                sex_pdx::serial_input_record!(("[shell.kbd.ui.consume] payload=redacted"); ("[shell.kbd.ui.consume] scancode={} action={} down={} consumed={}",
                                    scancode, action_name(action), value, 1));
                                sex_pdx::serial_input_record!(("[shell.key.action] payload=redacted"); ("[shell.key.action] scancode={} action={} focused={}",
                                    scancode, action_name(action), FOCUSED_SURFACE_ID));
                                sex_pdx::serial_input_record!(("[shell.kbd.ui.action] payload=redacted"); ("[shell.kbd.ui.action] scancode={} action={} focused={} frame={} sid={}",
                                    scancode, action_name(action), kbd_ui_focus_old, kbd_ui_frame, kbd_ui_sid));
                                match action {
                                    SurfaceAction::FocusToggle => {
                                        let current = FOCUSED_SURFACE_ID;
                                        if current == SURFACE_ID_APP && try_set_focus(SURFACE_ID_STATIC) {
                                            mutated = true;
                                            serial_println!("[silk-shell] Focus switched to surface {}", FOCUSED_SURFACE_ID);
                                        } else if current == SURFACE_ID_STATIC && try_set_focus(SURFACE_ID_TEST3) {
                                            mutated = true;
                                            serial_println!("[silk-shell] Focus switched to surface {}", FOCUSED_SURFACE_ID);
                                        } else if current == SURFACE_ID_TEST3 && try_set_focus(SURFACE_ID_TEST4) {
                                            mutated = true;
                                            serial_println!("[silk-shell] Focus switched to surface {}", FOCUSED_SURFACE_ID);
                                        } else if current == SURFACE_ID_TEST4 && try_set_focus(SURFACE_ID_LINEN) {
                                            mutated = true;
                                            serial_println!("[silk-shell] Focus switched to surface {}", FOCUSED_SURFACE_ID);
                                        } else if current == SURFACE_ID_LINEN && try_set_focus(SURFACE_ID_APP) {
                                            mutated = true;
                                            serial_println!("[silk-shell] Focus switched to surface {}", FOCUSED_SURFACE_ID);
                                        }
                                    }

                                    // D3: Accessibility keyboard actions via semantic node tree.
                                    // These dispatch through access_handle_keyboard_action() which uses the
                                    // D2 semantic node tree for focus traversal and activate (minimize/restore).
                                    // All paths are lifecycle-safe: try_set_focus, minimize_frame,
                                    // restore_minimized_frame. No direct state mutation.
                                    SurfaceAction::AccessFocusNext |
                                    SurfaceAction::AccessFocusPrev |
                                    SurfaceAction::AccessActivate => {
                                        if access_handle_keyboard_action(action) {
                                            mutated = true;
                                        }
                                    }

                                    // D3B: Additional keyboard accessibility actions.
                                    // Close (F11) → close_surface_from_frame_light()
                                    // Zoom toggle (Esc) → toggle_zoom_frame()
                                    // Scene next/prev → next_scene()/prev_scene() (bindings deferred)
                                    SurfaceAction::AccessClose |
                                    SurfaceAction::AccessZoomToggle |
                                    SurfaceAction::AccessSceneNext |
                                    SurfaceAction::AccessScenePrev => {
                                        if access_handle_keyboard_action(action) {
                                            mutated = true;
                                        }
                                    }

                                    SurfaceAction::DestroyFocused => {
                                        let target = FOCUSED_SURFACE_ID;
                                        let mut destroyed = false;
                                        if APP_CUSTODY.iter().flatten().any(|e|e.owns_surface(target)) {
                                            destroyed = close_surface_from_frame_light(target);
                                        } else if target == SURFACE_ID_APP && SURFACE_100_ALIVE {
                                            SURFACE_100_ALIVE = false;
                                            pdx_call(SLOT_DISPLAY, 0xEE, target, 0, 0);
                                            destroyed = true;
                                            serial_println!("[silk-shell] Destroyed surface 100");
                                            // A6: lifecycle transitions + tombstone for keyboard destroy.
                                            let os_100 = lifecycle_state(target).unwrap_or(LifecycleState::Visible);
                                            set_lifecycle_state(target, LifecycleState::Closing);
                                            record_tombstone_event(target, os_100, LifecycleState::Closing, TombstoneReason::DestroyCommand);
                                            set_lifecycle_state(target, LifecycleState::Tombstoned);
                                            record_tombstone_event(target, LifecycleState::Closing, LifecycleState::Tombstoned, TombstoneReason::DestroyCommand);
                                            set_lifecycle_state(target, LifecycleState::Destroyed);
                                            record_tombstone_event(target, LifecycleState::Tombstoned, LifecycleState::Destroyed, TombstoneReason::FinalDestroy);
                                            serial_println!("[lifecycle.destroy.record] sid={}", target);
                                        } else if target == SURFACE_ID_STATIC && SURFACE_101_ALIVE {
                                            SURFACE_101_ALIVE = false;
                                            pdx_call(SLOT_DISPLAY, 0xEE, target, 0, 0);
                                            destroyed = true;
                                            serial_println!("[silk-shell] Destroyed surface 101");
                                            // A6: lifecycle transitions + tombstone for keyboard destroy.
                                            let os_101 = lifecycle_state(target).unwrap_or(LifecycleState::Visible);
                                            set_lifecycle_state(target, LifecycleState::Closing);
                                            record_tombstone_event(target, os_101, LifecycleState::Closing, TombstoneReason::DestroyCommand);
                                            set_lifecycle_state(target, LifecycleState::Tombstoned);
                                            record_tombstone_event(target, LifecycleState::Closing, LifecycleState::Tombstoned, TombstoneReason::DestroyCommand);
                                            set_lifecycle_state(target, LifecycleState::Destroyed);
                                            record_tombstone_event(target, LifecycleState::Tombstoned, LifecycleState::Destroyed, TombstoneReason::FinalDestroy);
                                            serial_println!("[lifecycle.destroy.record] sid={}", target);
                                        } else if target == SURFACE_ID_TEST3 && SURFACE_102_ALIVE {
                                            SURFACE_102_ALIVE = false;
                                            pdx_call(SLOT_DISPLAY, 0xEE, target, 0, 0);
                                            destroyed = true;
                                            serial_println!("[silk-shell] Destroyed surface 102");
                                            // A6: lifecycle transitions + tombstone for keyboard destroy.
                                            let os_102 = lifecycle_state(target).unwrap_or(LifecycleState::Visible);
                                            set_lifecycle_state(target, LifecycleState::Closing);
                                            record_tombstone_event(target, os_102, LifecycleState::Closing, TombstoneReason::DestroyCommand);
                                            set_lifecycle_state(target, LifecycleState::Tombstoned);
                                            record_tombstone_event(target, LifecycleState::Closing, LifecycleState::Tombstoned, TombstoneReason::DestroyCommand);
                                            set_lifecycle_state(target, LifecycleState::Destroyed);
                                            record_tombstone_event(target, LifecycleState::Tombstoned, LifecycleState::Destroyed, TombstoneReason::FinalDestroy);
                                            serial_println!("[lifecycle.destroy.record] sid={}", target);
                                        } else if target == SURFACE_ID_TEST4 && SURFACE_103_ALIVE {
                                            SURFACE_103_ALIVE = false;
                                            pdx_call(SLOT_DISPLAY, 0xEE, target, 0, 0);
                                            destroyed = true;
                                            serial_println!("[silk-shell] Destroyed surface 103");
                                            // A6: lifecycle transitions + tombstone for keyboard destroy.
                                            let os_103 = lifecycle_state(target).unwrap_or(LifecycleState::Visible);
                                            set_lifecycle_state(target, LifecycleState::Closing);
                                            record_tombstone_event(target, os_103, LifecycleState::Closing, TombstoneReason::DestroyCommand);
                                            set_lifecycle_state(target, LifecycleState::Tombstoned);
                                            record_tombstone_event(target, LifecycleState::Closing, LifecycleState::Tombstoned, TombstoneReason::DestroyCommand);
                                            set_lifecycle_state(target, LifecycleState::Destroyed);
                                            record_tombstone_event(target, LifecycleState::Tombstoned, LifecycleState::Destroyed, TombstoneReason::FinalDestroy);
                                            serial_println!("[lifecycle.destroy.record] sid={}", target);
                                        }
                                        if destroyed {
                                            if target == SURFACE_ID_APP {
                                                if SURFACE_101_ALIVE && try_set_focus(SURFACE_ID_STATIC) { serial_println!("[silk-shell] Auto-switched focus to surface 101"); }
                                                else if SURFACE_102_ALIVE && try_set_focus(SURFACE_ID_TEST3) { serial_println!("[silk-shell] Auto-switched focus to surface 102"); }
                                                else if SURFACE_103_ALIVE && try_set_focus(SURFACE_ID_TEST4) { serial_println!("[silk-shell] Auto-switched focus to surface 103"); }
                                            } else if target == SURFACE_ID_STATIC {
                                                if SURFACE_100_ALIVE && try_set_focus(SURFACE_ID_APP) { serial_println!("[silk-shell] Auto-switched focus to surface 100"); }
                                                else if SURFACE_102_ALIVE && try_set_focus(SURFACE_ID_TEST3) { serial_println!("[silk-shell] Auto-switched focus to surface 102"); }
                                                else if SURFACE_103_ALIVE && try_set_focus(SURFACE_ID_TEST4) { serial_println!("[silk-shell] Auto-switched focus to surface 103"); }
                                            } else if target == SURFACE_ID_TEST3 {
                                                if SURFACE_100_ALIVE && try_set_focus(SURFACE_ID_APP) { serial_println!("[silk-shell] Auto-switched focus to surface 100"); }
                                                else if SURFACE_101_ALIVE && try_set_focus(SURFACE_ID_STATIC) { serial_println!("[silk-shell] Auto-switched focus to surface 101"); }
                                                else if SURFACE_103_ALIVE && try_set_focus(SURFACE_ID_TEST4) { serial_println!("[silk-shell] Auto-switched focus to surface 103"); }
                                            } else if target == SURFACE_ID_TEST4 {
                                                if SURFACE_100_ALIVE && try_set_focus(SURFACE_ID_APP) { serial_println!("[silk-shell] Auto-switched focus to surface 100"); }
                                                else if SURFACE_101_ALIVE && try_set_focus(SURFACE_ID_STATIC) { serial_println!("[silk-shell] Auto-switched focus to surface 101"); }
                                                else if SURFACE_102_ALIVE && try_set_focus(SURFACE_ID_TEST3) { serial_println!("[silk-shell] Auto-switched focus to surface 102"); }
                                            }
                                            mutated = true;
                                            clear_drag_if_dead();
                                            clear_hover_if_wrong_scene();
                                            snap_capture_layout();
                                        }
                                    }

                                    SurfaceAction::Focus100 => {
                                        if try_set_focus(SURFACE_ID_APP) {
                                            mutated = true;
                                            serial_println!("[silk-shell] Focus switched to surface 100");
                                        }
                                    }

                                    SurfaceAction::Focus101 => {
                                        if try_set_focus(SURFACE_ID_STATIC) {
                                            mutated = true;
                                            serial_println!("[silk-shell] Focus switched to surface 101");
                                        }
                                    }

                                    SurfaceAction::Focus102 => {
                                        if try_set_focus(SURFACE_ID_TEST3) {
                                            mutated = true;
                                            serial_println!("[silk-shell] Focus switched to surface 102");
                                        }
                                    }

                                    SurfaceAction::Focus103 => {
                                        if try_set_focus(SURFACE_ID_TEST4) {
                                            mutated = true;
                                            serial_println!("[silk-shell] Focus switched to surface 103");
                                        }
                                    }

                                    SurfaceAction::Focus200 => {
                                        if try_set_focus(SURFACE_ID_LINEN) {
                                            mutated = true;
                                            serial_println!("[silk-shell] Focus switched to surface 200");
                                        }
                                    }

                                    SurfaceAction::RecreateFocused => {
                                        if FOCUSED_SURFACE_ID == SURFACE_ID_APP && !SURFACE_100_ALIVE {
                                            let (rx, ry, rw, rh) = P.boot_rect_100;
                                            pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_APP, (ry as u64) << 32 | rx as u64, (rh as u64) << 32 | rw as u64);
                                            SURFACE_100_ALIVE = true;
                                            if let Some(w) = WINDOWS.get_mut(1) {
                                                w.desc.x = rx; w.desc.y = ry;
                                                w.desc.width = rw; w.desc.height = rh;
                                            }
                                            SURFACE_100_W = rw; SURFACE_100_H = rh;
                                            mutated = true;
                                            serial_println!("[silk-shell] Recreated surface 100");
                                        } else if FOCUSED_SURFACE_ID == SURFACE_ID_STATIC && !SURFACE_101_ALIVE {
                                            let (rx, ry, rw, rh) = P.boot_rect_101;
                                            pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_STATIC, (ry as u64) << 32 | rx as u64, (rh as u64) << 32 | rw as u64);
                                            SURFACE_101_ALIVE = true;
                                            SURFACE_101_X = rx; SURFACE_101_Y = ry;
                                            SURFACE_101_W = rw; SURFACE_101_H = rh;
                                            mutated = true;
                                            serial_println!("[silk-shell] Recreated surface 101");
                                        } else if FOCUSED_SURFACE_ID == SURFACE_ID_TEST3 && !SURFACE_102_ALIVE {
                                            let (rx, ry, rw, rh) = P.boot_rect_102;
                                            pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST3, (ry as u64) << 32 | rx as u64, (rh as u64) << 32 | rw as u64);
                                            SURFACE_102_ALIVE = true;
                                            SURFACE_102_X = rx; SURFACE_102_Y = ry;
                                            SURFACE_102_W = rw; SURFACE_102_H = rh;
                                            mutated = true;
                                            serial_println!("[silk-shell] Recreated surface 102");
                                        } else if FOCUSED_SURFACE_ID == SURFACE_ID_TEST4 && !SURFACE_103_ALIVE {
                                            let (rx, ry, rw, rh) = P.boot_rect_103;
                                            pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST4, (ry as u64) << 32 | rx as u64, (rh as u64) << 32 | rw as u64);
                                            SURFACE_103_ALIVE = true;
                                            SURFACE_103_X = rx; SURFACE_103_Y = ry;
                                            SURFACE_103_W = rw; SURFACE_103_H = rh;
                                            mutated = true;
                                            serial_println!("[silk-shell] Recreated surface 103");
                                        }
                                        else if FOCUSED_SURFACE_ID == 0 && !SURFACE_100_ALIVE && !SURFACE_101_ALIVE && !SURFACE_102_ALIVE && !SURFACE_103_ALIVE {
                                            let (rx, ry, rw, rh) = P.boot_rect_100;
                                            pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_APP, (ry as u64) << 32 | rx as u64, (rh as u64) << 32 | rw as u64);
                                            SURFACE_100_ALIVE = true;
                                            if let Some(w) = WINDOWS.get_mut(1) {
                                                w.desc.x = rx; w.desc.y = ry;
                                                w.desc.width = rw; w.desc.height = rh;
                                            }
                                            SURFACE_100_W = rw; SURFACE_100_H = rh;
                                            try_set_focus(SURFACE_ID_APP);
                                            mutated = true;
                                            serial_println!("[silk-shell] Recreated surface 100 (fallback)");
                                        }
                                        snap_capture_layout();
                                    }

                                    SurfaceAction::RestoreMinimized => {
                                        if let Some(frame_id) = first_minimized_frame_id() {
                                            if restore_minimized_frame(frame_id) {
                                                mutated = true;
                                                serial_println!("[silk-shell] Restored minimized frame {}", frame_id);
                                            }
                                        } else {
                                            serial_println!("[silk-shell] No minimized frame to restore");
                                        }
                                    }

                                    SurfaceAction::ToggleTopBar => {
                                        if toggle_top_bar_for_active_frame() {
                                            mutated = true;
                                        }
                                    }

                                    SurfaceAction::ToggleLinen => {
                                        if toggle_linen() {
                                            mutated = true;
                                            serial_println!("[shell.action.linen] toggle");
                                        }
                                    }

                                    SurfaceAction::ToggleQuil => {
                                        if F9_TOGGLE_DOWN {
                                            serial_println!("[shell.key.repeat.suppressed] scancode=0x43 action=ToggleQuil");
                                        } else {
                                            F9_TOGGLE_DOWN = true;
                                            serial_println!("[shell.key.edge.accept] scancode=0x43 action=ToggleQuil");
                                            if toggle_quil() {
                                                mutated = true;
                                                serial_println!("[shell.action.quil] toggle");
                                            }
                                        }
                                    }

                                    SurfaceAction::ToggleMesh => {
                                        if toggle_mesh() {
                                            mutated = true;
                                            serial_println!("[shell.action.mesh] toggle");
                                        }
                                    }

                                    SurfaceAction::ToggleCollar => {
                                        if toggle_collar() {
                                            mutated = true;
                                            serial_println!("[shell.action.collar] toggle");
                                        }
                                    }

                                    SurfaceAction::ToggleBell => {
                                        if toggle_bell() {
                                            mutated = true;
                                            serial_println!("[shell.action.bell] toggle");
                                        }
                                    }

                                    SurfaceAction::ToggleSpindle => {
                                        if toggle_spindle() {
                                            mutated = true;
                                            serial_println!("[shell.action.spindle] toggle");
                                        }
                                    }

                                    // K9: Open selected Linen object into a Quil buffer — scoped to Linen focus.
                                    SurfaceAction::OpenObjectInQuil => {
                                        if FOCUSED_SURFACE_ID == SURFACE_ID_LINEN {
                                            let obj_id = linen_selected_object_id();
                                            if obj_id == 0 {
                                                serial_println!("[linen.quil.open.reject.no_selection]");
                                            } else if open_linen_object_in_quil(obj_id) {
                                                mutated = true;
                                                serial_println!("[shell.action.open_object_in_quil] object_id={}", obj_id);
                                            }
                                        } else {
                                            serial_println!("[linen.quil.open.reject] reason=not_focused");
                                        }
                                    }

                                    // K4: Cycle Linen selection forward — gated to Linen-focused state.
                                    SurfaceAction::SelectNextLinenObject => {
                                        if FOCUSED_SURFACE_ID == SURFACE_ID_LINEN {
                                            if linen_object_count() == 0 {
                                                if LINEN_UI_SELECTED + 1 < LINEN_UI_ROW_COUNT as u8 {
                                                    LINEN_UI_SELECTED += 1;
                                                } else {
                                                    LINEN_UI_SELECTED = 0;
                                                }
                                                serial_println!("[linen.ui.select] index={}", LINEN_UI_SELECTED);
                                                linen_render_static_ui();
                                            } else {
                                                linen_select_next_object();
                                                linen_render_object_list();
                                                sex_pdx::serial_record!("[shell.action.select_next_linen] id={}", SELECTED_LINEN_OBJECT_ID);
                                            }
                                            mutated = true;
                                        } else {
                                            serial_println!("[linen.object_select.reject] reason=not_focused");
                                        }
                                    }

                                    // K4: Cycle Linen selection backward — gated to Linen-focused state.
                                    SurfaceAction::SelectPrevLinenObject => {
                                        if FOCUSED_SURFACE_ID == SURFACE_ID_LINEN {
                                            if linen_object_count() == 0 {
                                                if LINEN_UI_SELECTED > 0 {
                                                    LINEN_UI_SELECTED -= 1;
                                                } else {
                                                    LINEN_UI_SELECTED = (LINEN_UI_ROW_COUNT - 1) as u8;
                                                }
                                                serial_println!("[linen.ui.select] index={}", LINEN_UI_SELECTED);
                                                linen_render_static_ui();
                                            } else {
                                                linen_select_prev_object();
                                                linen_render_object_list();
                                                serial_println!("[shell.action.select_prev_linen] id={}", SELECTED_LINEN_OBJECT_ID);
                                            }
                                            mutated = true;
                                        } else {
                                            serial_println!("[linen.object_select.reject] reason=not_focused");
                                        }
                                    }

                                    SurfaceAction::ToggleAtlas => {
                                        unsafe { atlas_toggle(); }
                                        mutated = true;
                                    }

                                    SurfaceAction::ToggleCommandPalette => {
                                        unsafe { toggle_command_palette(); }
                                        mutated = true;
                                    }

                                    SurfaceAction::ToggleSceneSettingsPanel => {
                                        mutated = true;
                                        unsafe { toggle_scene_settings_panel(); }
                                    }

                                    SurfaceAction::CycleRenderTokenPreset => {
                                        unsafe { cycle_scene_render_token_preset(); }
                                    }

                                    SurfaceAction::CycleCustomTint => {
                                        unsafe { cycle_custom_tint(); }
                                    }

                                    SurfaceAction::ResetAll => {
                                        let (rx, ry, rw, rh) = P.boot_rect_100;
                                        SURFACE_100_ALIVE = true;
                                        if let Some(w) = WINDOWS.get_mut(1) {
                                            w.desc.x = rx; w.desc.y = ry;
                                            w.desc.width = rw; w.desc.height = rh;
                                        }
                                        SURFACE_100_W = rw; SURFACE_100_H = rh;

                                        let (rx2, ry2, rw2, rh2) = P.boot_rect_101;
                                        SURFACE_101_ALIVE = true;
                                        SURFACE_101_X = rx2; SURFACE_101_Y = ry2;
                                        SURFACE_101_W = rw2; SURFACE_101_H = rh2;

                                        let (rx3, ry3, rw3, rh3) = P.boot_rect_102;
                                        SURFACE_102_ALIVE = true;
                                        SURFACE_102_X = rx3; SURFACE_102_Y = ry3;
                                        SURFACE_102_W = rw3; SURFACE_102_H = rh3;

                                        let (rx4, ry4, rw4, rh4) = P.boot_rect_103;
                                        SURFACE_103_ALIVE = true;
                                        SURFACE_103_X = rx4; SURFACE_103_Y = ry4;
                                        SURFACE_103_W = rw4; SURFACE_103_H = rh4;

                                        pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_APP, (ry as u64) << 32 | rx as u64, (rh as u64) << 32 | rw as u64);
                                        pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_STATIC, (ry2 as u64) << 32 | rx2 as u64, (rh2 as u64) << 32 | rw2 as u64);
                                        pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST3, (ry3 as u64) << 32 | rx3 as u64, (rh3 as u64) << 32 | rw3 as u64);
                                        pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST4, (ry4 as u64) << 32 | rx4 as u64, (rh4 as u64) << 32 | rw4 as u64);
                                        try_set_focus(SURFACE_ID_APP);
                                        snap_capture_layout();

                                        mutated = true;
                                        serial_println!("[silk-shell] Reset all surfaces to boot state");
                                    }

                                    SurfaceAction::SnapLeft |
                                    SurfaceAction::SnapRight |
                                    SurfaceAction::SnapHome |
                                    SurfaceAction::SnapEnd |
                                    SurfaceAction::Maximize |
                                    SurfaceAction::Center => {
                                        mutated = true;
                                        tile_active_scene_frames();
                                        snap_capture_layout();
                                    }

                                    SurfaceAction::ShrinkWidth => {
                                        let focused = FOCUSED_SURFACE_ID;
                                        if focused == SURFACE_ID_APP && SURFACE_100_ALIVE {
                                            let (wx, wy) = WINDOWS.get(1).map_or((0, 0), |w| (w.desc.x, w.desc.y));
                                            let new_w = SURFACE_100_W.saturating_sub(P.resize_step);
                                            let (new_w, _) = clamp_surface_size(wx, wy, new_w, SURFACE_100_H);
                                            if new_w != SURFACE_100_W {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_APP,
                                                    (wy as u64) << 32 | wx as u64,
                                                    (SURFACE_100_H as u64) << 32 | new_w as u64);
                                                SURFACE_100_W = new_w;
                                                if let Some(w) = WINDOWS.get_mut(1) {
                                                    w.desc.width = new_w;
                                                }
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 100 width shrunk to {}", new_w);
                                            }
                                        } else if focused == SURFACE_ID_STATIC && SURFACE_101_ALIVE {
                                            let new_w = SURFACE_101_W.saturating_sub(P.resize_step);
                                            let (new_w, _) = clamp_surface_size(SURFACE_101_X, SURFACE_101_Y, new_w, SURFACE_101_H);
                                            if new_w != SURFACE_101_W {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_STATIC,
                                                    (SURFACE_101_Y as u64) << 32 | SURFACE_101_X as u64,
                                                    (SURFACE_101_H as u64) << 32 | new_w as u64);
                                                SURFACE_101_W = new_w;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 101 width shrunk to {}", new_w);
                                            }
                                        } else if focused == SURFACE_ID_TEST3 && SURFACE_102_ALIVE {
                                            let new_w = SURFACE_102_W.saturating_sub(P.resize_step);
                                            let (new_w, _) = clamp_surface_size(SURFACE_102_X, SURFACE_102_Y, new_w, SURFACE_102_H);
                                            if new_w != SURFACE_102_W {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST3,
                                                    (SURFACE_102_Y as u64) << 32 | SURFACE_102_X as u64,
                                                    (SURFACE_102_H as u64) << 32 | new_w as u64);
                                                SURFACE_102_W = new_w;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 102 width shrunk to {}", new_w);
                                            }
                                        } else if focused == SURFACE_ID_TEST4 && SURFACE_103_ALIVE {
                                            let new_w = SURFACE_103_W.saturating_sub(P.resize_step);
                                            let (new_w, _) = clamp_surface_size(SURFACE_103_X, SURFACE_103_Y, new_w, SURFACE_103_H);
                                            if new_w != SURFACE_103_W {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST4,
                                                    (SURFACE_103_Y as u64) << 32 | SURFACE_103_X as u64,
                                                    (SURFACE_103_H as u64) << 32 | new_w as u64);
                                                SURFACE_103_W = new_w;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 103 width shrunk to {}", new_w);
                                            }
                                        }
                                    }

                                    SurfaceAction::GrowWidth => {
                                        let focused = FOCUSED_SURFACE_ID;
                                        if focused == SURFACE_ID_APP && SURFACE_100_ALIVE {
                                            let (wx, wy) = WINDOWS.get(1).map_or((0, 0), |w| (w.desc.x, w.desc.y));
                                            let new_w = SURFACE_100_W + P.resize_step;
                                            let (new_w, _) = clamp_surface_size(wx, wy, new_w, SURFACE_100_H);
                                            if new_w != SURFACE_100_W {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_APP,
                                                    (wy as u64) << 32 | wx as u64,
                                                    (SURFACE_100_H as u64) << 32 | new_w as u64);
                                                SURFACE_100_W = new_w;
                                                if let Some(w) = WINDOWS.get_mut(1) {
                                                    w.desc.width = new_w;
                                                }
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 100 width grown to {}", new_w);
                                            }
                                        } else if focused == SURFACE_ID_STATIC && SURFACE_101_ALIVE {
                                            let new_w = SURFACE_101_W + P.resize_step;
                                            let (new_w, _) = clamp_surface_size(SURFACE_101_X, SURFACE_101_Y, new_w, SURFACE_101_H);
                                            if new_w != SURFACE_101_W {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_STATIC,
                                                    (SURFACE_101_Y as u64) << 32 | SURFACE_101_X as u64,
                                                    (SURFACE_101_H as u64) << 32 | new_w as u64);
                                                SURFACE_101_W = new_w;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 101 width grown to {}", new_w);
                                            }
                                        } else if focused == SURFACE_ID_TEST3 && SURFACE_102_ALIVE {
                                            let new_w = SURFACE_102_W + P.resize_step;
                                            let (new_w, _) = clamp_surface_size(SURFACE_102_X, SURFACE_102_Y, new_w, SURFACE_102_H);
                                            if new_w != SURFACE_102_W {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST3,
                                                    (SURFACE_102_Y as u64) << 32 | SURFACE_102_X as u64,
                                                    (SURFACE_102_H as u64) << 32 | new_w as u64);
                                                SURFACE_102_W = new_w;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 102 width grown to {}", new_w);
                                            }
                                        } else if focused == SURFACE_ID_TEST4 && SURFACE_103_ALIVE {
                                            let new_w = SURFACE_103_W + P.resize_step;
                                            let (new_w, _) = clamp_surface_size(SURFACE_103_X, SURFACE_103_Y, new_w, SURFACE_103_H);
                                            if new_w != SURFACE_103_W {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST4,
                                                    (SURFACE_103_Y as u64) << 32 | SURFACE_103_X as u64,
                                                    (SURFACE_103_H as u64) << 32 | new_w as u64);
                                                SURFACE_103_W = new_w;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 103 width grown to {}", new_w);
                                            }
                                        }
                                    }

                                    SurfaceAction::ShrinkHeight => {
                                        let focused = FOCUSED_SURFACE_ID;
                                        if focused == SURFACE_ID_APP && SURFACE_100_ALIVE {
                                            let (wx, wy) = WINDOWS.get(1).map_or((0, 0), |w| (w.desc.x, w.desc.y));
                                            let new_h = SURFACE_100_H.saturating_sub(P.resize_step);
                                            let (_, new_h) = clamp_surface_size(wx, wy, SURFACE_100_W, new_h);
                                            if new_h != SURFACE_100_H {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_APP,
                                                    (wy as u64) << 32 | wx as u64,
                                                    (new_h as u64) << 32 | SURFACE_100_W as u64);
                                                SURFACE_100_H = new_h;
                                                if let Some(w) = WINDOWS.get_mut(1) {
                                                    w.desc.height = new_h;
                                                }
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 100 height shrunk to {}", new_h);
                                            }
                                        } else if focused == SURFACE_ID_STATIC && SURFACE_101_ALIVE {
                                            let new_h = SURFACE_101_H.saturating_sub(P.resize_step);
                                            let (_, new_h) = clamp_surface_size(SURFACE_101_X, SURFACE_101_Y, SURFACE_101_W, new_h);
                                            if new_h != SURFACE_101_H {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_STATIC,
                                                    (SURFACE_101_Y as u64) << 32 | SURFACE_101_X as u64,
                                                    (new_h as u64) << 32 | SURFACE_101_W as u64);
                                                SURFACE_101_H = new_h;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 101 height shrunk to {}", new_h);
                                            }
                                        } else if focused == SURFACE_ID_TEST3 && SURFACE_102_ALIVE {
                                            let new_h = SURFACE_102_H.saturating_sub(P.resize_step);
                                            let (_, new_h) = clamp_surface_size(SURFACE_102_X, SURFACE_102_Y, SURFACE_102_W, new_h);
                                            if new_h != SURFACE_102_H {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST3,
                                                    (SURFACE_102_Y as u64) << 32 | SURFACE_102_X as u64,
                                                    (new_h as u64) << 32 | SURFACE_102_W as u64);
                                                SURFACE_102_H = new_h;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 102 height shrunk to {}", new_h);
                                            }
                                        } else if focused == SURFACE_ID_TEST4 && SURFACE_103_ALIVE {
                                            let new_h = SURFACE_103_H.saturating_sub(P.resize_step);
                                            let (_, new_h) = clamp_surface_size(SURFACE_103_X, SURFACE_103_Y, SURFACE_103_W, new_h);
                                            if new_h != SURFACE_103_H {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST4,
                                                    (SURFACE_103_Y as u64) << 32 | SURFACE_103_X as u64,
                                                    (new_h as u64) << 32 | SURFACE_103_W as u64);
                                                SURFACE_103_H = new_h;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 103 height shrunk to {}", new_h);
                                            }
                                        }
                                    }

                                    SurfaceAction::GrowHeight => {
                                        let focused = FOCUSED_SURFACE_ID;
                                        if focused == SURFACE_ID_APP && SURFACE_100_ALIVE {
                                            let (wx, wy) = WINDOWS.get(1).map_or((0, 0), |w| (w.desc.x, w.desc.y));
                                            let new_h = SURFACE_100_H + P.resize_step;
                                            let (_, new_h) = clamp_surface_size(wx, wy, SURFACE_100_W, new_h);
                                            if new_h != SURFACE_100_H {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_APP,
                                                    (wy as u64) << 32 | wx as u64,
                                                    (new_h as u64) << 32 | SURFACE_100_W as u64);
                                                SURFACE_100_H = new_h;
                                                if let Some(w) = WINDOWS.get_mut(1) {
                                                    w.desc.height = new_h;
                                                }
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 100 height grown to {}", new_h);
                                            }
                                        } else if focused == SURFACE_ID_STATIC && SURFACE_101_ALIVE {
                                            let new_h = SURFACE_101_H + P.resize_step;
                                            let (_, new_h) = clamp_surface_size(SURFACE_101_X, SURFACE_101_Y, SURFACE_101_W, new_h);
                                            if new_h != SURFACE_101_H {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_STATIC,
                                                    (SURFACE_101_Y as u64) << 32 | SURFACE_101_X as u64,
                                                    (new_h as u64) << 32 | SURFACE_101_W as u64);
                                                SURFACE_101_H = new_h;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 101 height grown to {}", new_h);
                                            }
                                        } else if focused == SURFACE_ID_TEST3 && SURFACE_102_ALIVE {
                                            let new_h = SURFACE_102_H + P.resize_step;
                                            let (_, new_h) = clamp_surface_size(SURFACE_102_X, SURFACE_102_Y, SURFACE_102_W, new_h);
                                            if new_h != SURFACE_102_H {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST3,
                                                    (SURFACE_102_Y as u64) << 32 | SURFACE_102_X as u64,
                                                    (new_h as u64) << 32 | SURFACE_102_W as u64);
                                                SURFACE_102_H = new_h;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 102 height grown to {}", new_h);
                                            }
                                        } else if focused == SURFACE_ID_TEST4 && SURFACE_103_ALIVE {
                                            let new_h = SURFACE_103_H + P.resize_step;
                                            let (_, new_h) = clamp_surface_size(SURFACE_103_X, SURFACE_103_Y, SURFACE_103_W, new_h);
                                            if new_h != SURFACE_103_H {
                                                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST4,
                                                    (SURFACE_103_Y as u64) << 32 | SURFACE_103_X as u64,
                                                    (new_h as u64) << 32 | SURFACE_103_W as u64);
                                                SURFACE_103_H = new_h;
                                                mutated = true;
                                                serial_println!("[silk-shell] Surface 103 height grown to {}", new_h);
                                            }
                                        }
                                    }

                                    SurfaceAction::LegacyFocusToggle => {
                                        FOCUS_ID = if FOCUS_ID == 2 { 1 } else { 2 };
                                        mutated = true;
                                        serial_println!("[silk-shell] Legacy focus switched to window {}", FOCUS_ID);
                                    }

                                    // Arrow keys: dispatched via scancode block below
                                    // to preserve existing break-code movement behavior
                                    SurfaceAction::MoveLeft |
                                    SurfaceAction::MoveRight |
                                    SurfaceAction::MoveUp |
                                    SurfaceAction::MoveDown => {}
                                }
                                let kbd_ui_focus_new = FOCUSED_SURFACE_ID;
                                if kbd_ui_focus_new != kbd_ui_focus_old {
                                    let kbd_ui_new_frame = frame_for_surface(kbd_ui_focus_new).unwrap_or(0);
                                    serial_println!(
                                        "[shell.kbd.ui.focus] old={} new={} frame={} reason={}",
                                        kbd_ui_focus_old,
                                        kbd_ui_focus_new,
                                        kbd_ui_new_frame,
                                        action_name(action)
                                    );
                                }
                                serial_println!(
                                    "[shell.kbd.ui.result] action={} ok={} reason={} frame={} sid={}",
                                    action_name(action),
                                    mutated as u8,
                                    if mutated { "ok" } else { "noop_or_reject" },
                                    frame_for_surface(FOCUSED_SURFACE_ID).unwrap_or(0),
                                    FOCUSED_SURFACE_ID
                                );
                            }
                        }

                        // ── Arrow keys (make-code only, value == 1) ──
                        let step = P.move_step;
                        let focused = FOCUSED_SURFACE_ID;
                        if focused == SURFACE_ID_APP && SURFACE_100_ALIVE && value == 1 {
                            let focus_id = FOCUS_ID;
                            for w in WINDOWS.iter_mut() {
                                if w.desc.window_id == focus_id && focus_id != 1 {
                                    match scancode {
                                        0x4B => { w.desc.x -= step; mutated = true; }
                                        0x4D => { w.desc.x += step; mutated = true; }
                                        0x48 => { w.desc.y -= step; mutated = true; }
                                        0x50 => { w.desc.y += step; mutated = true; }
                                        _ => {}
                                    }
                                    // Clamp to content area after movement
                                    let (cx, cy) = clamp_position(w.desc.x, w.desc.y, w.desc.width, w.desc.height);
                                    w.desc.x = cx; w.desc.y = cy;
                                }
                            }
                        } else if focused == SURFACE_ID_STATIC && SURFACE_101_ALIVE && value == 1 {
                            match scancode {
                                0x4B => { SURFACE_101_X -= step; mutated = true; }
                                0x4D => { SURFACE_101_X += step; mutated = true; }
                                0x48 => { SURFACE_101_Y -= step; mutated = true; }
                                0x50 => { SURFACE_101_Y += step; mutated = true; }
                                _ => {}
                            }
                            // Clamp to content area after movement
                            let (cx, cy) = clamp_position(SURFACE_101_X, SURFACE_101_Y, SURFACE_101_W, SURFACE_101_H);
                            SURFACE_101_X = cx; SURFACE_101_Y = cy;
                        } else if focused == SURFACE_ID_TEST3 && SURFACE_102_ALIVE && value == 1 {
                            match scancode {
                                0x4B => { SURFACE_102_X -= step; mutated = true; }
                                0x4D => { SURFACE_102_X += step; mutated = true; }
                                0x48 => { SURFACE_102_Y -= step; mutated = true; }
                                0x50 => { SURFACE_102_Y += step; mutated = true; }
                                _ => {}
                            }
                            let (cx, cy) = clamp_position(SURFACE_102_X, SURFACE_102_Y, SURFACE_102_W, SURFACE_102_H);
                            SURFACE_102_X = cx; SURFACE_102_Y = cy;
                        } else if focused == SURFACE_ID_TEST4 && SURFACE_103_ALIVE && value == 1 {
                            match scancode {
                                0x4B => { SURFACE_103_X -= step; mutated = true; }
                                0x4D => { SURFACE_103_X += step; mutated = true; }
                                0x48 => { SURFACE_103_Y -= step; mutated = true; }
                                0x50 => { SURFACE_103_Y += step; mutated = true; }
                                _ => {}
                            }
                            let (cx, cy) = clamp_position(SURFACE_103_X, SURFACE_103_Y, SURFACE_103_W, SURFACE_103_H);
                            SURFACE_103_X = cx; SURFACE_103_Y = cy;
                        } else if focused == SURFACE_ID_LINEN && value == 1 {
                            match scancode {
                                0x4B => { SURFACE_200_X -= step; mutated = true; }
                                0x4D => { SURFACE_200_X += step; mutated = true; }
                                0x48 => { SURFACE_200_Y -= step; mutated = true; }
                                0x50 => { SURFACE_200_Y += step; mutated = true; }
                                _ => {}
                            }
                            if mutated {
                                let (cx, cy) = clamp_position(SURFACE_200_X, SURFACE_200_Y, SURFACE_200_W, SURFACE_200_H);
                                SURFACE_200_X = cx; SURFACE_200_Y = cy;
                                serial_println!("[shell.linen.move] x={} y={}", SURFACE_200_X, SURFACE_200_Y);
                            }
                        } else if value == 1
                            && (focused == SURFACE_ID_QUIL || focused == SURFACE_ID_MESH
                                || focused == SURFACE_ID_COLLAR || focused == SURFACE_ID_BELL_PLACEHOLDER)
                        {
                            // Keyboard nudge for frame app surfaces: arrows move the
                            // focused frame by move_step, clamped, same as 100-103.
                            let (ndx, ndy) = match scancode {
                                0x4B => (-step, 0),
                                0x4D => (step, 0),
                                0x48 => (0, -step),
                                0x50 => (0, step),
                                _ => (0, 0),
                            };
                            if ndx != 0 || ndy != 0 {
                                if let Some((nx, ny, clamped)) = move_surface_by(focused, ndx, ndy) {
                                    mutated = true;
                                    static mut KBD_NUDGE_BUDGET: u32 = 16;
                                    if KBD_NUDGE_BUDGET > 0 {
                                        KBD_NUDGE_BUDGET -= 1;
                                        serial_println!("[silk.window.nudge] surface={} x={} y={} clamped={}", focused, nx, ny, clamped);
                                    }
                                }
                            }
                        }

                        // ── Pointer event state updates (no compositor side effects) ──
                        if event_class == EV_ABS {
                            let ax = normalize_abs_coord(msg.arg0 as i32, desktop_width());
                            let ay = normalize_abs_coord(msg.arg1 as i32, desktop_height());
                            unsafe {
                                static mut SILK_SHELL_POINTER_RECV_BUDGET: u32 = 2048;
                                let rem = &mut SILK_SHELL_POINTER_RECV_BUDGET;
                                if *rem > 0 {
                                    *rem -= 1;
                                    serial_println!("[silk-shell.pointer.recv] class={} a0={} a1={}", event_class, ax, ay);
                                }
                            }
                            process_abs_tablet(msg.arg0 as i32, msg.arg1 as i32);
                            program_pointer_motion();
                            space_slide_glue::on_pointer_move(POINTER_X, POINTER_Y);
        meta_hub_glue::on_pointer_move(POINTER_X, POINTER_Y);
                            if matches!(INTERACTION, InteractionState::ClickPending) && DRAG_PENDING_ACTIVE {
                                let dx = POINTER_X - DRAG_PENDING_START_X;
                                let dy = POINTER_Y - DRAG_PENDING_START_Y;
                                let dist = dx.abs().max(dy.abs());
                                let required = 8;
                                let buttons = POINTER_BUTTONS;
                                let pass = ((buttons & 0x01) != 0) && dist >= required;
                                serial_println!(
                                    "[shell.drag.threshold] dx={} dy={} dist={} required={} buttons={:#x} pass={}",
                                    dx, dy, dist, required, buttons, pass as u8
                                );
                            }
                            // Tab drag (ABS): threshold → TabDragging.
                            if matches!(INTERACTION, InteractionState::ClickPending) && DRAG_PENDING_ACTIVE && DRAG_PENDING_KIND == 5 {
                                let pdx = POINTER_X - DRAG_PENDING_START_X;
                                let pdy = POINTER_Y - DRAG_PENDING_START_Y;
                                let dist = pdx.abs().max(pdy.abs());
                                if dist >= 6 && (POINTER_BUTTONS & 0x01) != 0 && frame_tab_count(TAB_DRAG_PENDING_FRAME_ID) <= 1 {
                                    // One tab: its title bar moves the window, which then floats.
                                    if let Some(sid) = active_surface_for_frame(TAB_DRAG_PENDING_FRAME_ID).filter(|s| surface_is_alive(*s)) {
                                        set_frame_floating(TAB_DRAG_PENDING_FRAME_ID, true);
                                        try_transition(InteractionState::Dragging { surface_id: sid, current_x: POINTER_X, current_y: POINTER_Y });
                                        silk_drag_begin_mark(sid, POINTER_X, POINTER_Y);
                                        serial_println!("[shell.window.float] frame={} sid={} x={} y={}", TAB_DRAG_PENDING_FRAME_ID, sid, POINTER_X, POINTER_Y);
                                    }
                                    DRAG_PENDING_ACTIVE = false;
                                } else if dist >= 6 && (POINTER_BUTTONS & 0x01) != 0 {
                                    let fid = TAB_DRAG_PENDING_FRAME_ID;
                                    let stab = TAB_DRAG_PENDING_START_TAB;
                                    serial_println!("[silk.tab.drag.begin] frame={} tab={} x={} y={}", fid, stab, POINTER_X, POINTER_Y);
                                    try_transition(InteractionState::TabDragging {
                                        frame_id: fid,
                                        start_tab: stab,
                                        start_x: DRAG_PENDING_START_X,
                                        start_y: DRAG_PENDING_START_Y,
                                        current_tab: stab,
                                    });
                                    DRAG_PENDING_ACTIVE = false;
                                }
                            }
                            // Tab reorder: swap on move.
                            let tab_drag_update_abs = if let InteractionState::TabDragging { frame_id, current_tab, .. } = INTERACTION {
                                frame_tab_at(frame_id, POINTER_X, POINTER_Y).map(|new_tab| (frame_id, current_tab, new_tab as u8))
                            } else {
                                None
                            };
                            if let Some((fid, old_tab, new_tab)) = tab_drag_update_abs {
                                if new_tab != old_tab {
                                    if swap_frame_tabs(fid, old_tab, new_tab) {
                                        send_frame_tab_info(fid);
                                        if let InteractionState::TabDragging { ref mut current_tab, .. } = INTERACTION {
                                            *current_tab = new_tab;
                                        }
                                        mutated = true;
                                    } else {
                                        serial_println!("[silk.tab.reorder.reject] frame={} from={} to={} reason=invalid", fid, old_tab, new_tab);
                                    }
                                }
                            }
                        } else if event_class == EV_REL {
                            let dx_raw = msg.arg0 as i32;
                            let dy_raw = msg.arg1 as i32;
                            unsafe {
                                static mut SILK_SHELL_POINTER_RECV_BUDGET: u32 = 2048;
                                let rem = &mut SILK_SHELL_POINTER_RECV_BUDGET;
                                if *rem > 0 {
                                    *rem -= 1;
                                    serial_println!("[silk-shell.pointer.recv] class={} a0={} a1={}", event_class, dx_raw, dy_raw);
                                }
                            }
                            unsafe {
                                static mut USB_POINTER_SHELL_RECV_EVREL_BUDGET: u32 = 64;
                                let rem = &mut USB_POINTER_SHELL_RECV_EVREL_BUDGET;
                                if *rem > 0 {
                                    *rem -= 1;
                                    serial_println!(
                                        "[usb.pointer.shell.recv.evrel] dx={} dy={} ok=1",
                                        dx_raw,
                                        dy_raw
                                    );
                                }
                            }
                            unsafe {
                                static mut REL_RECV_MAIN_BUDGET: u32 = 64;
                                let rem = &mut REL_RECV_MAIN_BUDGET;
                                if *rem > 0 {
                                    *rem -= 1;
                                    serial_println!(
                                        "[silk-shell.rel.recv] dx={} dy={} buttons={:#x}",
                                        dx_raw, dy_raw, POINTER_BUTTONS
                                    );
                                }
                            }
                            // Budgeted liveness: shell received EV_REL from sexinput.
                            unsafe {
                                static mut HID_REL_LIVE_BUDGET: u32 = 16;
                                let rem = &mut HID_REL_LIVE_BUDGET;
                                if *rem > 0 {
                                    *rem -= 1;
                                    serial_println!("[shell.hid.rel.live] n=0 x={} y={} dx={} dy={}",
                                        POINTER_X, POINTER_Y, dx_raw, dy_raw);
                                }
                            }
                            // Apply filter + clamp + cursor update via shared helper.
                            let (dx, dy) = apply_rel_pointer(dx_raw, dy_raw);
                            if dx != 0 || dy != 0 { program_pointer_motion(); }
                            unsafe {
                                static mut USB_POINTER_SHELL_APPLY_BUDGET: u32 = 64;
                                let rem = &mut USB_POINTER_SHELL_APPLY_BUDGET;
                                if *rem > 0 {
                                    *rem -= 1;
                                    serial_println!(
                                        "[usb.pointer.shell.apply] x={} y={} dx={} dy={} ok=1",
                                        POINTER_X,
                                        POINTER_Y,
                                        dx,
                                        dy
                                    );
                                }
                                static mut POINTER_MOVE_OK_BUDGET: u32 = 8;
                                if (dx != 0 || dy != 0) && POINTER_MOVE_OK_BUDGET > 0 {
                                    POINTER_MOVE_OK_BUDGET -= 1;
                                    serial_println!("[input.pointer.move.ok] x={} y={} dx={} dy={}",
                                        POINTER_X, POINTER_Y, dx, dy);
                                }
                            }
                            if matches!(INTERACTION, InteractionState::ClickPending) && DRAG_PENDING_ACTIVE {
                                let pdx = POINTER_X - DRAG_PENDING_START_X;
                                let pdy = POINTER_Y - DRAG_PENDING_START_Y;
                                let dist = pdx.abs().max(pdy.abs());
                                let required = 8;
                                let buttons = POINTER_BUTTONS;
                                let pass = ((buttons & 0x01) != 0) && dist >= required;
                                serial_println!(
                                    "[shell.drag.threshold] dx={} dy={} dist={} required={} buttons={:#x} pass={}",
                                    pdx, pdy, dist, required, buttons, pass as u8
                                );
                            }

                            // Tab drag: ClickPending + kind=tab_strip → TabDragging after threshold.
                            if matches!(INTERACTION, InteractionState::ClickPending) && DRAG_PENDING_ACTIVE && DRAG_PENDING_KIND == 5 {
                                let pdx = POINTER_X - DRAG_PENDING_START_X;
                                let pdy = POINTER_Y - DRAG_PENDING_START_Y;
                                let dist = pdx.abs().max(pdy.abs());
                                if dist >= 6 && (POINTER_BUTTONS & 0x01) != 0 && frame_tab_count(TAB_DRAG_PENDING_FRAME_ID) <= 1 {
                                    // One tab: its title bar moves the window, which then floats.
                                    if let Some(sid) = active_surface_for_frame(TAB_DRAG_PENDING_FRAME_ID).filter(|s| surface_is_alive(*s)) {
                                        set_frame_floating(TAB_DRAG_PENDING_FRAME_ID, true);
                                        try_transition(InteractionState::Dragging { surface_id: sid, current_x: POINTER_X, current_y: POINTER_Y });
                                        silk_drag_begin_mark(sid, POINTER_X, POINTER_Y);
                                        serial_println!("[shell.window.float] frame={} sid={} x={} y={}", TAB_DRAG_PENDING_FRAME_ID, sid, POINTER_X, POINTER_Y);
                                    }
                                    DRAG_PENDING_ACTIVE = false;
                                } else if dist >= 6 && (POINTER_BUTTONS & 0x01) != 0 {
                                    let fid = TAB_DRAG_PENDING_FRAME_ID;
                                    let stab = TAB_DRAG_PENDING_START_TAB;
                                    serial_println!("[silk.tab.drag.begin] frame={} tab={} x={} y={}", fid, stab, POINTER_X, POINTER_Y);
                                    try_transition(InteractionState::TabDragging {
                                        frame_id: fid,
                                        start_tab: stab,
                                        start_x: DRAG_PENDING_START_X,
                                        start_y: DRAG_PENDING_START_Y,
                                        current_tab: stab,
                                    });
                                    DRAG_PENDING_ACTIVE = false;
                                }
                            }
                            // Tab reorder: swap tabs when dragged over a different tab slot.
                            let tab_drag_update = if let InteractionState::TabDragging { frame_id, current_tab, .. } = INTERACTION {
                                frame_tab_at(frame_id, POINTER_X, POINTER_Y).map(|new_tab| (frame_id, current_tab, new_tab as u8))
                            } else {
                                None
                            };
                            if let Some((fid, old_tab, new_tab)) = tab_drag_update {
                                if new_tab != old_tab {
                                    if swap_frame_tabs(fid, old_tab, new_tab) {
                                        send_frame_tab_info(fid);
                                        if let InteractionState::TabDragging { ref mut current_tab, .. } = INTERACTION {
                                            *current_tab = new_tab;
                                        }
                                        mutated = true;
                                    } else {
                                        serial_println!("[silk.tab.reorder.reject] frame={} from={} to={} reason=invalid", fid, old_tab, new_tab);
                                    }
                                }
                            }

                            // ── Drag movement: move drag target surface by delta while button held ──
                            // Uses filtered deltas so drag feels consistent with cursor movement.
                            clear_drag_if_dead();
                            if drag_move_focused(dx, dy) {
                                mutated = true;
                            }
                            space_slide_glue::on_pointer_move(POINTER_X, POINTER_Y);
        meta_hub_glue::on_pointer_move(POINTER_X, POINTER_Y);
                            if resize_accumulate_delta(dx, dy) {
                                mutated = true;
                            }
                            if apply_resize_geometry(dx, dy) {
                                mutated = true;
                            }

                            serial_println!("[silk-shell] Pointer REL d=({},{}) pos=({},{})",
                                dx, dy, POINTER_X, POINTER_Y);
                            // Budgeted marker: shell sends cursor surface update to display.
                            unsafe {
                                static mut SHELL_CURSOR_SURFACE_UPDATE_BUDGET: u32 = 16;
                                let rem = &mut SHELL_CURSOR_SURFACE_UPDATE_BUDGET;
                                if *rem > 0 {
                                    *rem -= 1;
                                    serial_println!("[shell.cursor.surface.update] n=0 x={} y={}", POINTER_X, POINTER_Y);
                                }
                            }
                            unsafe {
                                static mut SILK_SHELL_CURSOR_UPDATE_BUDGET: u32 = 16;
                                let rem = &mut SILK_SHELL_CURSOR_UPDATE_BUDGET;
                                if *rem > 0 {
                                    *rem -= 1;
                                    serial_println!("[silk-shell.cursor.update] x={} y={}", POINTER_X, POINTER_Y);
                                }
                            }
                            // Budgeted diagnostic for cursor position after HID REL event (real USB movement).
                            unsafe {
                                static mut CURSOR_MOVE_BUDGET_REL: u32 = 16;
                                let remaining = &mut CURSOR_MOVE_BUDGET_REL;
                                if *remaining > 0 {
                                    *remaining -= 1;
                                    serial_println!("[shell.cursor.move] x={} y={}", POINTER_X, POINTER_Y);
                                }
                            }
                        } else if event_class == EV_BTN {
                            let raw_button = msg.arg0 as u8;
                            let pressed = msg.arg1 != 0;
                            let button = bg_apps_glue::translate_button(raw_button, pressed);
                            if pressed {
                                POINTER_BUTTONS |= 1u8.checked_shl(button.saturating_sub(1) as u32).unwrap_or(0);
                            } else {
                                POINTER_BUTTONS &= !(1u8.checked_shl(button.saturating_sub(1) as u32).unwrap_or(0));
                            }
                            // ── Click/focus proof marker: pointer event received ──
                            sex_pdx::serial_record!("[silk-shell.pointer.recv] class=EV_BTN btn={} pressed={}",
                                button, pressed);
                            if button==1&&pressed&&recording_stop_hit(POINTER_X,POINTER_Y){return DispatchOutcome::Continue;}
                            if screenshot_button(button, pressed) {} else if !ATLAS_MODE_ENABLED && (ABS_SEEN_VALID || POINTER_USB_STATE_INIT) { program_pointer_button(button, pressed); }
                            serial_println!("[silk-shell] Pointer BTN {} {} buttons={:#x}",
                                button, if pressed { "dn" } else { "up" }, POINTER_BUTTONS);

                            // Surface-lifetime safety guards before any focus/drag operation
                            clear_focus_if_dead();
                            clear_drag_if_dead();
                            clear_hover_if_dead();
                            clear_hover_if_wrong_scene();

                            // ── Click-to-focus: left-button press edge (0→1 transition only) ──
                            if button == 1 {
                                if pressed { overview_unstick(); }
                                let pointer_ready = ABS_SEEN_VALID || POINTER_USB_STATE_INIT;
                                if pressed && (INTERACTION == InteractionState::Idle || matches!(INTERACTION, InteractionState::PanelActive { .. })) {
                                    if !pointer_ready {
                                        static mut CLICK_BLOCK_MAIN_BUDGET: u32 = 8;
                                        if CLICK_BLOCK_MAIN_BUDGET > 0 {
                                            CLICK_BLOCK_MAIN_BUDGET -= 1;
                                            serial_println!("[shell.click.block] reason=pointer_not_ready x={} y={}", POINTER_X, POINTER_Y);
                                        }
                                    } else {
                                    serial_println!("[silk-shell.click.down] btn={} x={} y={} buttons={:#x}",
                                        button, POINTER_X, POINTER_Y, POINTER_BUTTONS);
                                    try_transition(InteractionState::ClickPending);
                                    let (target, silkbar_handled) = click_hit_test_and_focus(POINTER_X, POINTER_Y, POINTER_BUTTONS);
                                    // Budgeted real-click target marker.
                                    // Fires for HID EV_BTN path (real USB buttons + synthetic drag proof).
                                    unsafe {
                                        static mut CLICK_REAL_TARGET_BUDGET_BTN: u32 = 16;
                                        let rem = &mut CLICK_REAL_TARGET_BUDGET_BTN;
                                        if *rem > 0 {
                                            *rem -= 1;
                                            let (kind, target_id) = hit_target_label(target, silkbar_handled);
                                            serial_println!("[shell.click.real.target] x={} y={} target={} kind={}",
                                                POINTER_X, POINTER_Y, target_id, kind);
                                        }
                                    }
                                    } // close pointer_ready else
                                } else if !pressed {
                                    match INTERACTION {
                                        InteractionState::ClickPending => {
                                            serial_println!("[silk-shell.click.up] btn={} x={} y={}",
                                                button, POINTER_X, POINTER_Y);
                                            DRAG_PENDING_ACTIVE = false;
                                            let _ = space_slide_glue::overview_release(POINTER_X, POINTER_Y);
                                            try_transition(InteractionState::Idle);
                                        }
                                        InteractionState::Dragging { surface_id, .. } => {
                                            serial_println!("[shell.interact.drag.end] sid={} x={} y={}", surface_id, POINTER_X, POINTER_Y);
                                            serial_println!(
                                                "[silk.drag.end.ok] sid={} x={} y={}",
                                                surface_id, POINTER_X, POINTER_Y
                                            );
                                            DRAG_PENDING_ACTIVE = false;
                                            silk_drag_end_mark(surface_id);
                                            if try_snap_on_drag_release(surface_id, POINTER_X, POINTER_Y) {
                                                mutated = true;
                                            }
                                            retile_around_floating(surface_id);
                                            try_transition(InteractionState::Idle);
                                        }
                                        InteractionState::Resizing { surface_id, edge, pending_dx, pending_dy, .. } => {
                                            serial_println!("[silk.resize.end] sid={} edge={:?} x={} y={} dx={} dy={}",
                                                surface_id, edge, POINTER_X, POINTER_Y, pending_dx, pending_dy);
                                            retile_around_floating(surface_id);
                                            try_transition(InteractionState::Idle);
                                        }
                                        InteractionState::TabDragging { frame_id, start_tab, current_tab, .. } => {
                                            serial_println!("[silk.tab.drag.end] frame={} start_tab={} end_tab={} x={} y={}",
                                                frame_id, start_tab, current_tab, POINTER_X, POINTER_Y);
                                            DRAG_PENDING_ACTIVE = false;
                                            try_transition(InteractionState::Idle);
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                }
            sex_pdx::space_slide::OP_TOUCHPAD_GESTURE => {
                unsafe {
                    let _ = space_slide_glue::handle_gesture(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2);
                }
            }
            OP_SCENE_SETTINGS_CMD => {
                // Scene Settings protocol command.
                // Dispatch is synchronous, non-blocking, no reply wait.
                unsafe {
                    handle_scene_settings_cmd(msg.arg0, msg.arg1, msg.arg2);
                }
                mutated = true;
            }
            0x1 => {
                // Reply from sexstore (GET result or PUT ack).
                // type_id == 0x1 is the kernel's IpcReply marker for
                // syscall 29 (SYSCALL_PDX_REPLY) pushes to incoming_replies.
                unsafe {
                    if SEXSTORE_LOAD_PENDING && msg.caller_pd == 8 {
                        SEXSTORE_LOAD_PENDING = false;
                        handle_sexstore_get_reply(msg.arg0);
                    }
                    // PUT acks are fire-and-forget — ignored.
                }
            }
            _ => {
                serial_println!("[pdx.opcode.unknown] shell type_id={:#x} caller={}", msg.type_id, msg.caller_pd);
            }
        }
    DispatchOutcome::Done { mutated }
}
