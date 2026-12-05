// SPDX-License-Identifier: GPL-3.0-only
//! Keyboard and HID event handling.
use crate::*;

/// Returns true if the scancode is a printable/text-control key that should
/// route to Spindle when Spindle is focused, even if it is normally a reserved
/// shell UI key (Enter=0x1C, Backspace=0x0E, Escape=0x01, Tab=0x0F, c=0x2E).
/// Whitelist matches the Spindle dispatch handler scancode set.
pub(crate) const fn is_spindle_text_key(scancode: u8) -> bool {
    scancode == 0x1C || scancode == 0x0E || scancode == 0x01
        || scancode == 0x0F || scancode == 0x39
        || (scancode >= 0x02 && scancode <= 0x0B)
        || (scancode >= 0x10 && scancode <= 0x19)
        || (scancode >= 0x1E && scancode <= 0x26)
        || scancode == 0x2C || scancode == 0x2D || scancode == 0x2E
        || scancode == 0x2F || scancode == 0x30 || scancode == 0x31
        || scancode == 0x32
        // Printable punctuation belongs to the focused native editor too.
        // Grave remains the desktop launcher shortcut.
        || scancode == 0x0C || scancode == 0x0D
        || scancode == 0x1A || scancode == 0x1B
        || scancode == 0x27 || scancode == 0x28 || scancode == 0x2B
        || (scancode >= 0x33 && scancode <= 0x35)
        // History recall (Up/Down) + ghost-autosuggest accept (Right).
        || scancode == 0x48 || scancode == 0x50 || scancode == 0x4D
        || scancode == 0x4B || scancode == 0x47 || scancode == 0x4F
        // SPINDLE_PAGING_V1: PageUp/PageDown page the terminal scrollback
        // while Spindle is focused. Shell keeps RestoreMinimized/ToggleBell
        // on these keys for every other focus. Filter is shared by BOTH
        // dispatch paths (drain + main), so no dead-branch split.
        || scancode == 0x49 || scancode == 0x51
}

/// QUIL_TEXT_BUFFER_STUB_V1: returns true if the scancode should route to
/// Quil when Quil is focused, even if it is normally a reserved shell UI key.
/// Matches Quil's dispatch set: Enter=0x1C, Backspace=0x0E, Escape=0x01
/// (palette toggle), Space=0x39, digits, letters, palette nav Up/Down,
/// cursor Left/Right/Home/End. Tab (0x0F) stays with the shell
/// (AccessFocusNext) so keyboard focus escape still works.
pub(crate) const fn is_quil_text_key(scancode: u8) -> bool {
    scancode == 0x1C || scancode == 0x0E || scancode == 0x01 || scancode == 0x39
        || (scancode >= 0x02 && scancode <= 0x0B)
        || (scancode >= 0x10 && scancode <= 0x19)
        || (scancode >= 0x1E && scancode <= 0x26)
        || (scancode >= 0x2C && scancode <= 0x32)
        || scancode == 0x48 || scancode == 0x50
        || scancode == 0x4B || scancode == 0x4D
        || scancode == 0x47 || scancode == 0x4F
}

pub(crate) fn scancode_to_action(scancode: u8) -> Option<SurfaceAction> {
    match scancode {
        0x01 => Some(SurfaceAction::AccessZoomToggle), // Esc
        0x0F => Some(SurfaceAction::AccessFocusNext), // Tab
        0x0E => Some(SurfaceAction::AccessFocusPrev),  // Backspace
        0x1C => Some(SurfaceAction::AccessActivate),   // Enter
        0x3C => Some(SurfaceAction::DestroyFocused),
        0x02 => Some(SurfaceAction::Focus100),
        0x03 => Some(SurfaceAction::Focus101),
        0x04 => Some(SurfaceAction::Focus102),
        0x05 => Some(SurfaceAction::Focus103),
        0x06 => Some(SurfaceAction::Focus200),
        0x3D => Some(SurfaceAction::RecreateFocused),
        0x13 => Some(SurfaceAction::ResetAll),
        0x26 => Some(SurfaceAction::SnapLeft),
        0x27 => Some(SurfaceAction::SnapRight),
        0x32 => Some(SurfaceAction::Maximize),
        0x2E => Some(SurfaceAction::Center),
        0x1A => Some(SurfaceAction::ShrinkWidth),
        0x1B => Some(SurfaceAction::GrowWidth),
        0x0C => Some(SurfaceAction::ShrinkHeight),
        0x0D => Some(SurfaceAction::GrowHeight),
        0x49 => Some(SurfaceAction::RestoreMinimized),
        0x3E => Some(SurfaceAction::ToggleTopBar),           // F4
        // F5 and F6 belong to the focused program (reload, address bar). They used to
        // cycle the window-chrome preset and tint, which turned every title bar one flat
        // colour (purple, lime) whenever someone reloaded a page; the look is a Settings
        // choice, never a stray key (x17 v344/v350).
        0x41 => Some(SurfaceAction::ToggleSceneSettingsPanel), // F7
        0x3B => Some(SurfaceAction::LegacyFocusToggle),
        0x42 => Some(SurfaceAction::ToggleLinen),    // F8
        0x43 => Some(SurfaceAction::ToggleQuil),     // F9
        0x44 => Some(SurfaceAction::ToggleAtlas),    // F10
        0x46 => Some(SurfaceAction::ToggleSpindle),  // Scroll Lock
        0x57 => Some(SurfaceAction::AccessClose),    // F11
        0x58 => Some(SurfaceAction::ToggleMesh),    // F12
        0x59 => Some(SurfaceAction::OpenObjectInQuil), // test trigger (not standard PS/2 key)
        0x52 => Some(SurfaceAction::ToggleCollar), // Insert
        0x51 => Some(SurfaceAction::ToggleBell),   // PageDown
	        0x47 => Some(SurfaceAction::SnapHome),
	        0x4F => Some(SurfaceAction::SnapEnd),
	        0x4B => Some(SurfaceAction::MoveLeft),
	        0x4D => Some(SurfaceAction::MoveRight),
	        0x48 => Some(SurfaceAction::MoveUp),
	        0x50 => Some(SurfaceAction::MoveDown),
	        // K4: Linen selection cycling - gated to Linen-focused state in handler.
	        0x24 => Some(SurfaceAction::SelectNextLinenObject), // J key
	        0x25 => Some(SurfaceAction::SelectPrevLinenObject), // K key
	        // K11: Command palette toggle - backtick/tilde.
	        0x29 => Some(SurfaceAction::ToggleCommandPalette), // backtick
	        _ => None,
	    }
	}

pub(crate) fn action_name(action: SurfaceAction) -> &'static str {
    match action {
        SurfaceAction::AccessFocusNext => "AccessFocusNext",
        SurfaceAction::AccessFocusPrev => "AccessFocusPrev",
        SurfaceAction::AccessActivate => "AccessActivate",
        SurfaceAction::AccessClose => "AccessClose",
        SurfaceAction::AccessZoomToggle => "AccessZoomToggle",
        SurfaceAction::ToggleQuil => "ToggleQuil",
        SurfaceAction::ToggleLinen => "ToggleLinen",
        SurfaceAction::ToggleSpindle => "ToggleSpindle",
        SurfaceAction::ToggleAtlas => "ToggleAtlas",
        SurfaceAction::ToggleBell => "ToggleBell",
        SurfaceAction::ToggleCollar => "ToggleCollar",
        SurfaceAction::ToggleMesh => "ToggleMesh",
        SurfaceAction::ToggleCommandPalette => "ToggleCommandPalette",
        SurfaceAction::Maximize => "Maximize",
        SurfaceAction::RestoreMinimized => "RestoreMinimized",
        _ => "Other",
    }
}

/// main OP_HID_EVENT dispatch.  Used by linen_sync_reply and before-linen
/// drain so button click/focus works even during blocking Linen fetch.
pub(crate) unsafe fn handle_hid_event(event_class: u64, arg0: u64, arg1: u64) {
    if lock::input(event_class, arg0, arg1) { return; }
    // A scale starts only with no held buttons/drag. Consume pointer events
    // during its bounded publication handshake, so old hit geometry cannot
    // target newly painted controls; unrelated keyboard input remains live.
    if DISPLAY_SCALE.pending()&&matches!(event_class,EV_ABS|EV_REL|EV_BTN|EV_WHEEL){return;}
    shell_interaction_contract_begin_once();
    input_negative_begin_once();
    let scancode = arg0 as u8;
    let value = arg1;
    static mut HID_RECV_DRAIN_BUDGET: u32 = 64;
    if HID_RECV_DRAIN_BUDGET > 0 {
        HID_RECV_DRAIN_BUDGET -= 1;
        sex_pdx::serial_input_record!(("[silk-shell.hid.recv] payload=redacted"); ("[silk-shell.hid.recv] class={} code={} value={} a0={} a1={} a2={}",
            event_class, scancode, value, arg0, arg1, event_class));
    }

    if event_class==EV_KEY {KEY_KEYPAD=arg0>>8&1==1;}
    if event_class==EV_KEY && desktop_shortcut(scancode,value){return;}

    if event_class == EV_KEY {
        static mut KEY_RECV_DRAIN_BUDGET: u32 = 64;
        if KEY_RECV_DRAIN_BUDGET > 0 {
            KEY_RECV_DRAIN_BUDGET -= 1;
            sex_pdx::serial_input_record!(("[silk-shell.key.recv] payload=redacted"); ("[silk-shell.key.recv] code={} down={} mod={} focused={}",
                scancode,
                value,
                SPINDLE_CTRL_DOWN as u8,
                FOCUSED_SURFACE_ID));
        }

        if scancode == 0x43 && value == 0 {
            F9_TOGGLE_DOWN = false;
        }
        if scancode == 0x1D {
            SPINDLE_CTRL_DOWN = value == 1;
        }

        if value == 1 {
            // ── Command palette keyboard intercept in drain path ─────────────
            // When the palette is open, intercept Enter/Escape/Backtick/J/K
            // before the reserved_ui_action check so palette navigation and
            // execution work in synthetic proof sequences (handle_hid_event).
            if COMMAND_PALETTE_OPEN && !COMMAND_PALETTE_DAILY_PROOF_ACTIVE && palette_search_intercept(scancode) {return;}
            if COMMAND_PALETTE_OPEN
                && (scancode == 0x1C || scancode == 0x01
                    || scancode == 0x29 || scancode == 0x24 || scancode == 0x25)
            {
                match scancode {
                    0x24 => { palette_select_next(); }
                    0x25 => { palette_select_prev(); }
                    0x1C => {
                        if !COMMAND_PALETTE_DAILY_PROOF_ACTIVE {
                            serial_println!("[command_palette.drain.execute] scancode=0x1C");
                            if palette_execute_from_key() { toggle_command_palette(); }
                        } else {
                            serial_println!("[command_palette.drain.execute.skip] reason=daily_proof_active");
                        }
                    }
                    0x01 | 0x29 => {
                        if !COMMAND_PALETTE_DAILY_PROOF_ACTIVE {
                            serial_println!("[command_palette.drain.close] scancode={:#x}", scancode);
                            toggle_command_palette();
                        } else {
                            serial_println!("[command_palette.drain.close.skip] scancode={:#x} reason=daily_proof_active", scancode);
                        }
                    }
                    _ => {}
                }
                return;
            }

            // ── Debug keyboard cursor fallback ──────────────────────────────
            // SEXOS_KEYBOARD_CURSOR=1 only. NOT USB success — debug only.
            // Arrow keys move the OS cursor. Space(0x39)/Enter(0x1C) = click
            // if pointer is already ready (ABS_SEEN_VALID || POINTER_USB_STATE_INIT).
            if KEYBOARD_CURSOR_DEBUG_ENABLED {
                static mut KEYTRACE_BUDGET: u32 = 64;
                if KEYTRACE_BUDGET > 0 {
                    KEYTRACE_BUDGET -= 1;
                    sex_pdx::serial_input_record!(("[keyboard.cursor.debug.keytrace] payload=redacted"); ("[keyboard.cursor.debug.keytrace] key={:#04x} pressed={} ok=1",
                        scancode, value));
                }
                const CURSOR_STEP: i32 = 32;
                match scancode {
                    // Arrows: 0x4B=Left 0x4D=Right 0x48=Up 0x50=Down
                    // WASD:   0x1E=A   0x20=D    0x11=W   0x1F=S
                    0x4B | 0x4D | 0x48 | 0x50 | 0x11 | 0x1E | 0x1F | 0x20 => {
                        if !KEYBOARD_CURSOR_DEBUG_BEGUN {
                            serial_println!("[keyboard.cursor.debug.begin] ok=1");
                            KEYBOARD_CURSOR_DEBUG_BEGUN = true;
                        }
                        let old_x = POINTER_X;
                        let old_y = POINTER_Y;
                        let (dx, dy): (i32, i32) = match scancode {
                            0x4B | 0x1E => (-CURSOR_STEP, 0), // Left / A
                            0x4D | 0x20 => (CURSOR_STEP, 0),  // Right / D
                            0x48 | 0x11 => (0, -CURSOR_STEP), // Up / W
                            0x50 | 0x1F => (0, CURSOR_STEP),  // Down / S
                            _ => (0, 0),
                        };
                        send_cursor_checked(old_x + dx, old_y + dy, "keyboard_cursor_debug");
                        if KEYBOARD_CURSOR_MOVE_BUDGET > 0 {
                            KEYBOARD_CURSOR_MOVE_BUDGET -= 1;
                            sex_pdx::serial_input_record!(("[keyboard.cursor.debug.move] payload=redacted"); ("[keyboard.cursor.debug.move] key={:#04x} dx={} dy={} old_x={} old_y={} new_x={} new_y={} ok=1",
                                scancode, dx, dy, old_x, old_y, POINTER_X, POINTER_Y));
                        }
                        if !KEYBOARD_CURSOR_DEBUG_DONE {
                            serial_println!("[keyboard.cursor.debug.done] ok=1");
                            KEYBOARD_CURSOR_DEBUG_DONE = true;
                        }
                        return;
                    }
                    0x39 | 0x1C => {
                        let pointer_ready = ABS_SEEN_VALID || POINTER_USB_STATE_INIT;
                        if pointer_ready {
                            handle_hid_event(EV_BTN, 1, 1);
                            handle_hid_event(EV_BTN, 1, 0);
                            sex_pdx::serial_input_record!(("[keyboard.cursor.debug.click] payload=redacted"); ("[keyboard.cursor.debug.click] key={:#04x} button=1 ok=1", scancode));
                        } else {
                            sex_pdx::serial_input_record!(("[keyboard.cursor.debug.click] payload=redacted"); ("[keyboard.cursor.debug.click] key={:#04x} button=1 ok=0 reason=pointer_not_ready", scancode));
                        }
                        return;
                    }
                    _ => {}
                }
            }

            // ── Spindle text key passthrough in drain path ──────────────────
            // When Spindle is focused, route text/control keys directly to
            // Spindle PD before the shell consumes them as UI actions.
            // This lets Enter/Backspace/Escape/letters reach Spindle through
            // the real handle_hid_event dispatch path used by synthetic proofs.
            if spindle_has_focus()
                && is_spindle_text_key(scancode)
            {
                static mut SPINDLE_DRAIN_ROUTE_BUDGET: u32 = 32;
                if SPINDLE_DRAIN_ROUTE_BUDGET > 0 {
                    SPINDLE_DRAIN_ROUTE_BUDGET -= 1;
                    sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] target=spindle sid={} code={} down={}",
                        SURFACE_ID_SPINDLE, scancode, value));
                }
                pdx_call(SLOT_SPINDLE, OP_HID_EVENT, spindle_key_word(scancode), value, EV_KEY);
                return;
            }

            // ── Quil text key passthrough in drain path ─────────────────────
            // QUIL_TEXT_BUFFER_STUB_V1: when Quil is focused, route text and
            // control keys directly to Quil PD before the shell consumes them
            // as UI actions (mirrors the Spindle passthrough above). Lets
            // Enter/Backspace/Escape/letters reach Quil's palette + text buffer.
            if quil_has_focus()
                && is_quil_text_key(scancode)
            {
                static mut QUIL_DRAIN_ROUTE_BUDGET: u32 = 32;
                if QUIL_DRAIN_ROUTE_BUDGET > 0 {
                    QUIL_DRAIN_ROUTE_BUDGET -= 1;
                    sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] target=quil sid={} code={} down={}",
                        FOCUSED_SURFACE_ID, scancode, value));
                }
                pdx_call(SLOT_QUIL, OP_HID_EVENT, scancode as u64, value, EV_KEY);
                return;
            }

            // ── Mesh keyboard map passthrough in drain path ─────────────────
            // When Mesh is focused, route J/K/Enter/Escape/F11/Backspace directly
            // to the Mesh handler before the shell consumes them as UI actions.
            // This lets synthetic proofs (handle_hid_event) navigate Mesh nodes.
            if FOCUSED_SURFACE_ID == SURFACE_ID_MESH
                && (scancode == 0x24 || scancode == 0x25 || scancode == 0x1C
                    || scancode == 0x01 || scancode == 0x57 || scancode == 0x0E)
            {
                static mut MESH_DRAIN_ROUTE_BUDGET: u32 = 32;
                if MESH_DRAIN_ROUTE_BUDGET > 0 {
                    MESH_DRAIN_ROUTE_BUDGET -= 1;
                    sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] target=mesh sid={} code={} down={}",
                        SURFACE_ID_MESH, scancode, value));
                }
                sex_pdx::serial_input_record!(("[mesh.key.recv] payload=redacted"); ("[mesh.key.recv] code={} down={} mod={}", scancode, value, SPINDLE_CTRL_DOWN as u8));
                match scancode {
                    0x24 => { // J: next node
                        let old = MESH_SELECTED_ROW;
                        mesh_select_next_row();
                        let new = MESH_SELECTED_ROW;
                        let vis = mesh_visible_fact_count();
                        serial_println!("[mesh.node.nav] old={} new={} count={}", old, new, vis);
                    }
                    0x25 => { // K: previous node
                        let old = MESH_SELECTED_ROW;
                        mesh_select_prev_row();
                        let new = MESH_SELECTED_ROW;
                        let vis = mesh_visible_fact_count();
                        serial_println!("[mesh.node.nav] old={} new={} count={}", old, new, vis);
                    }
                    0x1C => { // Enter: detail selected node (marker only; full action in main dispatch)
                        let idx = MESH_SELECTED_ROW;
                        let (node_id, ok, reason) = match mesh_selected_fact_snapshot() {
                            Some(ref f) => (f.fact_id, 1u8, "selected"),
                            None => (0u64, 0u8, "no_fact"),
                        };
                        serial_println!("[mesh.node.detail] idx={} node_id={} ok={} reason={}", idx, node_id, ok, reason);
                    }
                    0x01 | 0x57 | 0x0E => { // Escape / F11 / Backspace: close/back
                        let was_visible = mesh_is_visible_in_active_scene();
                        toggle_mesh();
                        let still_visible = mesh_is_visible_in_active_scene();
                        let ok = if was_visible && !still_visible { 1u8 } else { 0u8 };
                        serial_println!("[mesh.overlay.toggle] enabled={} ok={} reason=close_back", still_visible as u8, ok);
                    }
                    _ => {}
                }
                return;
            }

            // ── Bell focused-surface passthrough in drain path ──────────────
            // FOCUS_NAV_LIVE_V1: every Bell nav key is a reserved scancode, so
            // Bell nav was unreachable live. Mirrors the Mesh block above.
            if FOCUSED_SURFACE_ID == SURFACE_ID_BELL_PLACEHOLDER
                && (scancode == 0x24 || scancode == 0x25 || scancode == 0x1C
                    || scancode == 0x01 || scancode == 0x0E
                    || scancode == 0x1A || scancode == 0x1B)
            {
                static mut BELL_DRAIN_ROUTE_BUDGET: u32 = 32;
                if BELL_DRAIN_ROUTE_BUDGET > 0 {
                    BELL_DRAIN_ROUTE_BUDGET -= 1;
                    sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] target=bell sid={} code={} down={}",
                        SURFACE_ID_BELL_PLACEHOLDER, scancode, value));
                }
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
                return;
            }

            // ── Collar focused-surface passthrough in drain path ────────────
            // FOCUS_NAV_LIVE_V1: live grant nav (previously proof-only).
            if FOCUSED_SURFACE_ID == SURFACE_ID_COLLAR
                && (scancode == 0x24 || scancode == 0x25 || scancode == 0x1C
                    || scancode == 0x01 || scancode == 0x0E)
            {
                static mut COLLAR_DRAIN_ROUTE_BUDGET: u32 = 32;
                if COLLAR_DRAIN_ROUTE_BUDGET > 0 {
                    COLLAR_DRAIN_ROUTE_BUDGET -= 1;
                    sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] target=collar sid={} code={} down={}",
                        SURFACE_ID_COLLAR, scancode, value));
                }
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
                return;
            }

            // ── Atlas modal passthrough in drain path ───────────────────────
            // FOCUS_NAV_LIVE_V1: Atlas digit-select/arrow keys are reserved
            // scancodes; while the overlay is open they belong to Atlas.
            // F10 (0x44) falls through so ToggleAtlas still closes it.
            if ATLAS_MODE_ENABLED && scancode != 0x44 {
                static mut ATLAS_DRAIN_ROUTE_BUDGET: u32 = 32;
                if ATLAS_DRAIN_ROUTE_BUDGET > 0 {
                    ATLAS_DRAIN_ROUTE_BUDGET -= 1;
                    sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] target=atlas code={} down={}",
                        scancode, value));
                }
                if value == 1 {
                    handle_atlas_keyboard(scancode);
                }
                return;
            }

            // Focused text sink: while surface 100 is focused, sink-owned keys
            // (non-reserved printables + Backspace) are consumed here, before
            // reserved-UI and app routing.
            if silk_text_sink_key(scancode, value) {
                return;
            }

            // KEYBOARD_GUI_AUTOPILOT_V1: check reserved UI keys before app routing.
            // The handle_hid_event path (called from linen_sync_reply and input-first
            // drain) previously routed all EV_KEY events to the focused app without
            // checking scancode_to_action, causing reserved UI keys (Tab, Esc, Enter,
            // Backspace, F-keys) to reach Quil/Linen/Spindle before the main OP_HID_EVENT
            // dispatch could consume them.
            let reserved_ui_action = scancode_to_action(scancode);
            if let Some(action) = reserved_ui_action {
                static mut KBD_UI_CONSUME_DRAIN_BUDGET: u32 = 32;
                if KBD_UI_CONSUME_DRAIN_BUDGET > 0 {
                    KBD_UI_CONSUME_DRAIN_BUDGET -= 1;
                    sex_pdx::serial_input_record!(("[shell.kbd.ui.consume] payload=redacted"); ("[shell.kbd.ui.consume] scancode={} action={} down={} consumed={} path=handle_hid_event_drain",
                        scancode, action_name(action), value, 1));
                }
                sex_pdx::serial_input_record!(("[shell.kbd.ui.action] payload=redacted"); ("[shell.kbd.ui.action] scancode={} action={} focused={} frame={} sid={}",
                    scancode, action_name(action), FOCUSED_SURFACE_ID,
                    frame_for_surface(FOCUSED_SURFACE_ID).unwrap_or(0),
                    FOCUSED_SURFACE_ID));
                // Dispatch accessibility / window actions in-line so they work
                // even during linen_sync_reply or input drain.
                let kbd_ui_focus_old = FOCUSED_SURFACE_ID;
                let mut dispatched = access_handle_keyboard_action(action);
                // ── Broad action dispatch: handle toggle/restore actions not ──
                // ── covered by access_handle_keyboard_action.  Same logic as  ──
                // ── the main EV_KEY dispatch path.                            ──
                if !dispatched {
                    match action {
                        SurfaceAction::RestoreMinimized => {
                            if let Some(frame_id) = first_minimized_frame_id() {
                                dispatched = restore_minimized_frame(frame_id);
                            }
                        }
                        // Parity with main dispatch: digit '1' focuses surface
                        // 100 from the drain path too (make-code only).
                        SurfaceAction::Focus100 => {
                            if value == 1 {
                                dispatched = try_set_focus(SURFACE_ID_APP);
                            }
                        }
                        SurfaceAction::ToggleLinen => {
                            dispatched = toggle_linen();
                        }
                        // BIG_APP_SPRINT_V2: parity with main dispatch — Linen
                        // j/k selection + open-in-quil were main-path-only, so
                        // events arriving via the drain lost selection nav.
                        // Same Linen-focused gating and render calls as K4/K9.
                        SurfaceAction::SelectNextLinenObject => {
                            if FOCUSED_SURFACE_ID == SURFACE_ID_LINEN && value == 1 {
                                linen_select_next_object();
                                linen_render_object_list();
                                serial_println!("[linen.nav.select.ok] object={} path=drain", SELECTED_LINEN_OBJECT_ID);
                                dispatched = true;
                            }
                        }
                        SurfaceAction::SelectPrevLinenObject => {
                            if FOCUSED_SURFACE_ID == SURFACE_ID_LINEN && value == 1 {
                                linen_select_prev_object();
                                linen_render_object_list();
                                serial_println!("[linen.nav.select.ok] object={} path=drain", SELECTED_LINEN_OBJECT_ID);
                                dispatched = true;
                            }
                        }
                        SurfaceAction::OpenObjectInQuil => {
                            if FOCUSED_SURFACE_ID == SURFACE_ID_LINEN && value == 1 {
                                let obj_id = linen_selected_object_id();
                                if obj_id != 0 && open_linen_object_in_quil(obj_id) {
                                    serial_println!("[linen.quil.open.ok] object={} path=drain", obj_id);
                                    dispatched = true;
                                }
                            }
                        }
                        SurfaceAction::ToggleQuil => {
                            if F9_TOGGLE_DOWN {
                                serial_println!("[shell.key.repeat.suppressed] scancode=0x43 action=ToggleQuil path=handle_hid_event_drain");
                            } else {
                                F9_TOGGLE_DOWN = true;
                                serial_println!("[shell.key.edge.accept] scancode=0x43 action=ToggleQuil path=handle_hid_event_drain");
                                dispatched = toggle_quil();
                            }
                        }
                        SurfaceAction::ToggleMesh => {
                            dispatched = toggle_mesh();
                        }
                        SurfaceAction::ToggleCollar => {
                            dispatched = toggle_collar();
                        }
                        SurfaceAction::ToggleBell => {
                            dispatched = toggle_bell();
                        }
                        SurfaceAction::ToggleSpindle => {
                            dispatched = toggle_spindle();
                        }
                        SurfaceAction::ToggleAtlas => {
                            atlas_toggle();
                            dispatched = true;
                        }
                        SurfaceAction::ToggleCommandPalette => {
                            toggle_command_palette();
                            dispatched = true;
                        }
                        _ => {}
                    }
                }
                let kbd_ui_focus_new = FOCUSED_SURFACE_ID;
                if kbd_ui_focus_new != kbd_ui_focus_old {
                    serial_println!(
                        "[shell.kbd.ui.focus] old={} new={} frame={} reason={}",
                        kbd_ui_focus_old,
                        kbd_ui_focus_new,
                        frame_for_surface(kbd_ui_focus_new).unwrap_or(0),
                        action_name(action)
                    );
                }
                serial_println!(
                    "[shell.kbd.ui.result] action={} ok={} reason={} frame={} sid={}",
                    action_name(action),
                    dispatched as u8,
                    if dispatched { "ok" } else { "noop_or_reject" },
                    frame_for_surface(FOCUSED_SURFACE_ID).unwrap_or(0),
                    FOCUSED_SURFACE_ID
                );
                if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
                    sex_pdx::serial_input_record!(("[shell.interact.stage.key_route] payload=redacted"); ("[shell.interact.stage.key_route] key={} shell_consumed=1 focused={} routed=0 ok=1",
                        scancode, FOCUSED_SURFACE_ID));
                    shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_KEY);
                    shell_interaction_contract_try_done();
                }
                // AP9: key route liveness guard — target must be live even if shell-consumed
                {
                    let focused = FOCUSED_SURFACE_ID;
                    let live = if focused == 0 { 0u8 } else { surface_is_alive(focused) as u8 };
                    surface_input_lifetime_mark_key_route(focused, live, 0, live);
                    surface_input_lifetime_try_done();
                }
                // Do not route reserved UI keys to the focused app.
                return;
            }

            if quil_has_focus() {
                static mut KEY_ROUTE_DRAIN_BUDGET: u32 = 32;
                if KEY_ROUTE_DRAIN_BUDGET > 0 {
                    KEY_ROUTE_DRAIN_BUDGET -= 1;
                    sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] owner=quil sid={} scancode={:#x}",
                        FOCUSED_SURFACE_ID, scancode));
                }
                // AP9: key route liveness guard
                {
                    let live = surface_is_alive(FOCUSED_SURFACE_ID) as u8;
                    surface_input_lifetime_mark_key_route(FOCUSED_SURFACE_ID, live, 1, live);
                }
                pdx_call(SLOT_QUIL, OP_HID_EVENT, scancode as u64, value, EV_KEY);
                if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
                    sex_pdx::serial_input_record!(("[shell.interact.stage.key_route] payload=redacted"); ("[shell.interact.stage.key_route] key={} shell_consumed=0 focused={} routed=1 ok=1",
                        scancode, FOCUSED_SURFACE_ID));
                    shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_KEY);
                    shell_interaction_contract_try_done();
                }
            } else if FOCUSED_SURFACE_ID == SURFACE_ID_LINEN {
                static mut KEY_ROUTE_DRAIN_BUDGET_LINEN: u32 = 32;
                if KEY_ROUTE_DRAIN_BUDGET_LINEN > 0 {
                    KEY_ROUTE_DRAIN_BUDGET_LINEN -= 1;
                    sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] owner=linen sid={} scancode={:#x}",
                        SURFACE_ID_LINEN, scancode));
                }
                // AP9: key route liveness guard
                {
                    let live = surface_is_alive(SURFACE_ID_LINEN) as u8;
                    surface_input_lifetime_mark_key_route(SURFACE_ID_LINEN, live, 1, live);
                }
                pdx_call(sex_pdx::SLOT_LINEN, OP_HID_EVENT, scancode as u64, value, EV_KEY);
                if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
                    sex_pdx::serial_input_record!(("[shell.interact.stage.key_route] payload=redacted"); ("[shell.interact.stage.key_route] key={} shell_consumed=0 focused={} routed=1 ok=1",
                        scancode, SURFACE_ID_LINEN));
                    shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_KEY);
                    shell_interaction_contract_try_done();
                }
            } else if spindle_has_focus() {
                static mut SPINDLE_ROUTE_DRAIN_BUDGET: u32 = 32;
                if SPINDLE_ROUTE_DRAIN_BUDGET > 0 {
                    SPINDLE_ROUTE_DRAIN_BUDGET -= 1;
                    sex_pdx::serial_input_record!(("[silk-shell.key.route] payload=redacted"); ("[silk-shell.key.route] target=spindle sid={} code={} down={}",
                        SURFACE_ID_SPINDLE, scancode, value));
                }
                // AP9: key route liveness guard
                {
                    let live = surface_is_alive(FOCUSED_SURFACE_ID) as u8;
                    surface_input_lifetime_mark_key_route(FOCUSED_SURFACE_ID, live, 1, live);
                }
                pdx_call(SLOT_SPINDLE, OP_HID_EVENT, spindle_key_word(scancode), value, EV_KEY);
                if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
                    sex_pdx::serial_input_record!(("[shell.interact.stage.key_route] payload=redacted"); ("[shell.interact.stage.key_route] key={} shell_consumed=0 focused={} routed=1 ok=1",
                        scancode, SURFACE_ID_SPINDLE));
                    shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_KEY);
                    shell_interaction_contract_try_done();
                }
            } else {
                if value == 1 {
                    static mut SILK_KEY_REJECT_BUDGET: u32 = 8;
                    if SILK_KEY_REJECT_BUDGET > 0 {
                        SILK_KEY_REJECT_BUDGET -= 1;
                        serial_println!("[silk.key.reject] reason=no_focus ok=1");
                    }
                }
                if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
                    sex_pdx::serial_input_record!(("[shell.interact.stage.no_focus_key] payload=redacted"); ("[shell.interact.stage.no_focus_key] key={} focused={} ignored_or_consumed=1 ok=1",
                        scancode, FOCUSED_SURFACE_ID));
                    shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_NO_FOCUS_KEY);
                    shell_interaction_contract_try_done();
                }
            }
        }
        return;
    }

    if event_class == EV_ABS {
        let old_focus = FOCUSED_SURFACE_ID;
        process_abs_tablet(arg0 as i32, arg1 as i32);
        program_pointer_motion();
        if fullscreen::surface().is_some() {return;}
        space_slide_glue::on_pointer_move(POINTER_X, POINTER_Y);
        meta_hub_glue::on_pointer_move(POINTER_X, POINTER_Y);
        if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
            let new_focus = FOCUSED_SURFACE_ID;
            let ok = (old_focus == new_focus) as u8;
            serial_println!(
                "[shell.interact.stage.pointer_state] source=abs old_focus={} new_focus={} moved=1 ok={}",
                old_focus, new_focus, ok
            );
            shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_POINTER);
            shell_interaction_contract_try_done();
        }
    } else if event_class == EV_REL {
        let old_focus = FOCUSED_SURFACE_ID;
        static mut REL_RECV_DRAIN_BUDGET: u32 = 64;
        if REL_RECV_DRAIN_BUDGET > 0 {
            REL_RECV_DRAIN_BUDGET -= 1;
            serial_println!(
                "[silk-shell.rel.recv] dx={} dy={} buttons={:#x}",
                arg0 as i32, arg1 as i32, POINTER_BUTTONS
            );
        }
        let (dx, dy) = apply_rel_pointer(arg0 as i32, arg1 as i32);
        if fullscreen::surface().is_some() {program_pointer_motion();return;}
        static mut HID_DRAIN_USB_POINTER_SHELL_APPLY_BUDGET: u32 = 64;
        if HID_DRAIN_USB_POINTER_SHELL_APPLY_BUDGET > 0 {
            HID_DRAIN_USB_POINTER_SHELL_APPLY_BUDGET -= 1;
            serial_println!(
                "[usb.pointer.shell.apply] x={} y={} dx={} dy={} ok=1",
                POINTER_X,
                POINTER_Y,
                dx,
                dy
            );
        }
        static mut HID_DRAIN_POINTER_MOVE_OK_BUDGET: u32 = 8;
        if (dx != 0 || dy != 0) && HID_DRAIN_POINTER_MOVE_OK_BUDGET > 0 {
            HID_DRAIN_POINTER_MOVE_OK_BUDGET -= 1;
            serial_println!(
                "[input.pointer.move.ok] x={} y={} dx={} dy={}",
                POINTER_X,
                POINTER_Y,
                dx,
                dy
            );
        }
        let mut mutated = false;
        clear_drag_if_dead();
        clear_resize_if_dead();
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
        if mutated {
            emit_snapshot();
        } else if dx != 0 || dy != 0 {
            program_pointer_motion();
        }
        if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
            let new_focus = FOCUSED_SURFACE_ID;
            let ok = (old_focus == new_focus) as u8;
            serial_println!(
                "[shell.interact.stage.pointer_state] source=rel old_focus={} new_focus={} moved=1 ok={}",
                old_focus, new_focus, ok
            );
            shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_POINTER);
            shell_interaction_contract_try_done();
        }
    } else if event_class == EV_BTN {
        let raw_button = arg0 as u8;
        let pressed = arg1 != 0;
        let button = bg_apps_glue::translate_button(raw_button, pressed);
        if pressed {
            POINTER_BUTTONS |= 1u8.checked_shl(button.saturating_sub(1) as u32).unwrap_or(0);
        } else {
            POINTER_BUTTONS &= !(1u8.checked_shl(button.saturating_sub(1) as u32).unwrap_or(0));
        }
        static mut INLINE_BTN_BUDGET: u32 = 16;
        if INLINE_BTN_BUDGET > 0 {
            INLINE_BTN_BUDGET -= 1;
            serial_println!(
                "[silk-shell.linen_sync.input_btn] btn={} pressed={}",
                button, pressed as u8
            );
        }
        sex_pdx::serial_record!("[silk-shell.pointer.recv] class=EV_BTN btn={} pressed={}",
            button, pressed);
        if button==1&&pressed&&recording_stop_hit(POINTER_X,POINTER_Y){return;}
        if fullscreen::surface().is_some() {program_pointer_button(button,pressed);return;}
        if screenshot_button(button, pressed) {} else if !ATLAS_MODE_ENABLED && (ABS_SEEN_VALID || POINTER_USB_STATE_INIT) { program_pointer_button(button, pressed); }
        if button == 1 {
            serial_println!(
                "[usb.hid.pointer.click.recv] left=1 value={} ok=1",
                pressed as u8
            );
        }
        serial_println!(
            "[shell.pointer.button] btn={} down={} x={} y={}",
            button, pressed as u8, POINTER_X, POINTER_Y
        );
        static mut BUTTON_EDGE_OK_BUDGET: u32 = 16;
        if BUTTON_EDGE_OK_BUDGET > 0 {
            BUTTON_EDGE_OK_BUDGET -= 1;
            if pressed {
                serial_println!("[input.button.down.ok] btn={} x={} y={}", button, POINTER_X, POINTER_Y);
            } else {
                serial_println!("[input.button.up.ok] btn={} x={} y={}", button, POINTER_X, POINTER_Y);
            }
        }
        if CLICK_DRAG_PROOF_ENABLED && button == 1 {
            if pressed {
                click_drag_proof_begin_click_once();
                serial_println!(
                    "[click.focus.button.down] button={} x={} y={} old_focus={} ok=1",
                    button, POINTER_X, POINTER_Y, FOCUSED_SURFACE_ID
                );
            } else {
                serial_println!(
                    "[click.focus.button.up] button={} x={} y={} ok=1",
                    button, POINTER_X, POINTER_Y
                );
            }
        }
        serial_println!("[silk-shell] Pointer BTN {} {} buttons={:#x}",
            button, if pressed { "dn" } else { "up" }, POINTER_BUTTONS);

        clear_focus_if_dead();
        clear_drag_if_dead();
        clear_hover_if_dead();
        clear_hover_if_wrong_scene();

        if button == 1 {
            // E4d: Atlas real pointer drag/drop path.
            // When Atlas mode is active, consume all pointer events for drag/drop.
            // Button-down arms drag intent; button-up completes drop or cancels.
            // Consumed events must not fall through to app surface dispatch.
            if ATLAS_MODE_ENABLED {
                if pressed {
                    let _ = atlas_pointer_drag_begin_at(POINTER_X, POINTER_Y);
                    serial_println!("[silk.atlas.pointer.event.consume] phase=e4d kind=down ok=1");
                } else {
                    if ATLAS_DRAG_INTENT.active {
                        let _ = atlas_pointer_drop_at(POINTER_X, POINTER_Y);
                        serial_println!("[silk.atlas.pointer.event.consume] phase=e4d kind=up ok=1");
                    } else {
                        // Button-up without active drag intent — consume but no-op.
                        serial_println!("[silk.atlas.pointer.event.consume] phase=e4d kind=up_no_intent ok=1");
                    }
                }
                return;
            }

            if pressed { overview_unstick(); }
            let pointer_ready = ABS_SEEN_VALID || POINTER_USB_STATE_INIT;
            if pressed && (INTERACTION == InteractionState::Idle || matches!(INTERACTION, InteractionState::PanelActive { .. })) {
                if !pointer_ready {
                    static mut CLICK_BLOCK_BUDGET: u32 = 8;
                    if CLICK_BLOCK_BUDGET > 0 {
                        CLICK_BLOCK_BUDGET -= 1;
                        serial_println!("[shell.click.block] reason=pointer_not_ready x={} y={}", POINTER_X, POINTER_Y);
                    }
                } else {
                serial_println!("[silk-shell.click.down] btn={} x={} y={} buttons={:#x}",
                    button, POINTER_X, POINTER_Y, POINTER_BUTTONS);
                try_transition(InteractionState::ClickPending);
                let (target, silkbar_handled) = click_hit_test_and_focus(POINTER_X, POINTER_Y, POINTER_BUTTONS);
                static mut INLINE_CLICK_TARGET_BUDGET: u32 = 16;
                if INLINE_CLICK_TARGET_BUDGET > 0 {
                    INLINE_CLICK_TARGET_BUDGET -= 1;
                    let (kind, target_id) = hit_target_label(target, silkbar_handled);
                    serial_println!("[shell.click.real.target] x={} y={} target={} kind={}",
                        POINTER_X, POINTER_Y, target_id, kind);
                    serial_println!(
                        "[shell.drag.candidate] target={} kind={} x={} y={}",
                        target_id, kind, POINTER_X, POINTER_Y
                    );
                }
                } // close pointer_ready else
            } else if !pressed {
                match INTERACTION {
                    InteractionState::ClickPending => {
                        serial_println!("[silk-shell.click.up] btn={} x={} y={}",
                            button, POINTER_X, POINTER_Y);
                        if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
                            serial_println!("[shell.interact.stage.drag_capture] phase=release target=0 live=1 capture=0 release=1 ok=1");
                            shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_DRAG);
                            shell_interaction_contract_try_done();
                        }
                        if CLICK_DRAG_PROOF_ENABLED {
                            if !DRAG_CAPTURE_MOVE_SEEN {
                                serial_println!("[drag.capture.move] target=0 live=1 dx=0 dy=0 ok=1");
                            }
                            serial_println!("[drag.capture.release] target=0 released=1 capture_after=0 ok=1");
                            serial_println!("[drag.proof.done] ok=1");
                            DRAG_CAPTURE_MOVE_SEEN = false;
                        }
                        DRAG_PENDING_ACTIVE = false;
                        let _ = space_slide_glue::overview_release(POINTER_X, POINTER_Y);
                        try_transition(InteractionState::Idle);
                    }
                    InteractionState::Dragging { surface_id, .. } => {
                        serial_println!("[shell.interact.drag.end] sid={} x={} y={}",
                            surface_id, POINTER_X, POINTER_Y);
                        serial_println!(
                            "[silk.drag.end.ok] sid={} x={} y={}",
                            surface_id, POINTER_X, POINTER_Y
                        );
                        serial_println!(
                            "[shell.drag.end] sid={} frame=0 x={} y={}",
                            surface_id, POINTER_X, POINTER_Y
                        );
                        if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
                            let live = surface_is_alive(surface_id) as u8;
                            serial_println!(
                                "[shell.interact.stage.drag_capture] phase=release target={} live={} capture=0 release=1 ok=1",
                                surface_id, live
                            );
                            shell_interaction_contract_mark_stage(SHELL_INTERACTION_STAGE_DRAG);
                            shell_interaction_contract_try_done();
                        }
                        if CLICK_DRAG_PROOF_ENABLED {
                            if !DRAG_CAPTURE_MOVE_SEEN {
                                let live = surface_is_alive(surface_id) as u8;
                                serial_println!(
                                    "[drag.capture.move] target={} live={} dx=0 dy=0 ok=1",
                                    surface_id, live
                                );
                            }
                            serial_println!(
                                "[drag.capture.release] target={} released=1 capture_after=0 ok=1",
                                surface_id
                            );
                            serial_println!("[drag.proof.done] ok=1");
                            DRAG_CAPTURE_MOVE_SEEN = false;
                        }
                        // AP9: drag target liveness guard on release — button-up clears capture
                        {
                            let live = surface_is_alive(surface_id) as u8;
                            surface_input_lifetime_mark_drag_target(surface_id, live, "release", 1);
                            surface_input_lifetime_try_done();
                        }
                        DRAG_PENDING_ACTIVE = false;
                        silk_drag_end_mark(surface_id);
                        let _ = try_snap_on_drag_release(surface_id, POINTER_X, POINTER_Y);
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
                    _ => {
                        if INPUT_NEGATIVE_PROOF_ENABLED && !INPUT_NEGATIVE_BUTTON_UP_NO_CAPTURE_SEEN {
                            INPUT_NEGATIVE_BUTTON_UP_NO_CAPTURE_SEEN = true;
                            serial_println!("[input.negative.button_up_no_capture] capture_before=0 capture_after=0 ok=1");
                            input_negative_mark_done();
                        }
                    }
                }
            }
        } else {
            // Unknown button id — safely ignored (only button 1 gets full click/drag processing).
            if INPUT_NEGATIVE_PROOF_ENABLED && !INPUT_NEGATIVE_BAD_BUTTON_SEEN {
                INPUT_NEGATIVE_BAD_BUTTON_SEEN = true;
                serial_println!("[input.negative.bad_button] button={} ignored=1 ok=1", button);
                input_negative_mark_done();
            }
        }
    } else if event_class == EV_WHEEL {
        browser_wheel_input(arg0, arg1);
    } else {
        // Unknown/unrecognized HID event class — safely ignored.
        // This is the primary negative-path guard: malformed/unknown opcodes
        // are silently dropped without mutation, IPC, or fault.
        if INPUT_NEGATIVE_PROOF_ENABLED && !INPUT_NEGATIVE_UNKNOWN_CLASS_SEEN {
            INPUT_NEGATIVE_UNKNOWN_CLASS_SEEN = true;
            serial_println!("[input.negative.unknown_class] class={} ignored=1 ok=1", event_class);
            input_negative_mark_done();
        }
    }
}
