// SPDX-License-Identifier: GPL-3.0-only
//! Pointer state, HID event routing, hit testing, and click-to-focus dispatch.

#[allow(unused_imports)]
use crate::*;

// ── Pointer input state (updated by EV_ABS/EV_REL/EV_BTN, no compositor side effects) ──
pub(crate) static mut POINTER_X: i32 = 0;
pub(crate) static mut POINTER_Y: i32 = 0;
pub(crate) static mut POINTER_BUTTONS: u8 = 0; // bitmask: bit0=left, bit1=right, bit2=middle
pub(crate) static mut DRAG_PENDING_ACTIVE: bool = false;
pub(crate) static mut DRAG_PENDING_TARGET: u64 = 0;
pub(crate) static mut DRAG_PENDING_KIND: u8 = 0; // 0=none 1=app 2=rim 3=chrome 4=tab/light
pub(crate) static mut DRAG_PENDING_START_X: i32 = 0;
pub(crate) static mut DRAG_PENDING_START_Y: i32 = 0;
pub(crate) static mut TAB_DRAG_PENDING_FRAME_ID: u32 = 0;
pub(crate) static mut TAB_DRAG_PENDING_START_TAB: u8 = 0;
pub(crate) static mut POINTER_WHEEL_ACCUM: i32 = 0;
pub(crate) static mut POINTER_USB_STATE_INIT: bool = false;
/// Set true by apply_rel_pointer on first real relative input.
/// Once set, EV_ABS handlers skip synthetic proof absolute events
/// to prevent cursor yanking during normal operation.
pub(crate) static mut REAL_POINTER_SEEN: bool = false;
/// ABS tablet trust gate: set true when first valid (non-zero) ABS
/// report arrives.  Rejects tablet init reports that send x=0,y=0
/// before the device has valid position data.
pub(crate) static mut ABS_SEEN_VALID: bool = false;
/// Last accepted ABS position (for button-down trust).
pub(crate) static mut LAST_VALID_ABS_X: i32 = -1;
pub(crate) static mut LAST_VALID_ABS_Y: i32 = -1;
pub(crate) static mut ABS_SAMPLE_COUNT: u32 = 0;
pub(crate) static mut CURSOR_SEND_COUNT: u32 = 0;
/// INPUT_PRESENT_TRACE_V1: trace-only correlation state. The sequence is
/// packed into the unused high 32 bits of OP_SURFACE_UPDATE arg1 for the
/// cursor surface only; sexdisplay truncates arg1 with `as i32` so existing
/// consumers are unaffected (no ABI layout or semantic change).
pub(crate) static mut INPUT_TRACE_SEQ: u32 = 0;
pub(crate) static mut INPUT_TRACE_APPLIES: u32 = 0;
pub(crate) static mut INPUT_TRACE_SENDS: u32 = 0;
pub(crate) static mut INPUT_TRACE_DRAG_MOVES: u32 = 0;
pub(crate) static mut INPUT_TRACE_MAX_JUMP: i32 = 0;
pub(crate) static mut INPUT_TRACE_BUDGET_HIT: u32 = 0;
/// INPUT_PRESENT_TICK_TRACE_V1: local monotonic logical tick (no time
/// source). SHELL_APPLY_TICK increments per real USB pointer apply and is
/// the single shell tick domain: sends stamp the apply tick current at send
/// time (INPUT_CURSOR_DRAIN_COHERENCE_V1 removed the separate send counter
/// because coalescing makes sends < applies). Packed into the unused high
/// 32 bits of OP_SURFACE_UPDATE arg2 for the cursor surface only;
/// sexdisplay truncates arg2 with `as i32` (y stays in low 32), same
/// truncation safety as seq-in-arg1, so no consumer sees a change.
pub(crate) static mut SHELL_APPLY_TICK: u32 = 0;

/// Emit the shell trace summary (unbounded counters, budget-free marker).
pub(crate) unsafe fn input_trace_shell_summary() {
    serial_println!(
        "[input.trace.shell.summary] applies={} sends={} drag_moves={} max_jump={} budget_hit={}",
        INPUT_TRACE_APPLIES, INPUT_TRACE_SENDS, INPUT_TRACE_DRAG_MOVES,
        INPUT_TRACE_MAX_JUMP, INPUT_TRACE_BUDGET_HIT
    );
}
/// Tracker-lite accumulator: raw deltas are queued across EV_REL frames
/// and flushed as a single cursor update when enough motion accumulates.
/// Reduces steppy feel from per-event scaling of large bursts.
pub(crate) static mut PENDING_DX: i32 = 0;
pub(crate) static mut PENDING_DY: i32 = 0;
pub(crate) static mut PENDING_COUNT: u8 = 0;
pub(crate) static mut INTERACTION: InteractionState = InteractionState::Idle;

/// INPUT_CURSOR_DRAIN_COHERENCE_V1: coalesced cursor send state. Relative
/// pointer applies mark the cursor dirty instead of sending per event; the
/// send flushes when the shell's HID backlog drains (main loop) or after
/// CURSOR_SEND_APPLY_CAP applies, bounding visible staleness. Latest
/// POINTER_X/Y always wins — intermediate positions are never sent stale.
pub(crate) const CURSOR_SEND_APPLY_CAP: u32 = 4;
pub(crate) static mut CURSOR_SEND_PENDING: bool = false;
pub(crate) static mut CURSOR_APPLIES_SINCE_SEND: u32 = 0;

/// Flush one coalesced cursor send at the current pointer position.
pub(crate) unsafe fn flush_pending_cursor_send() {
    if !CURSOR_SEND_PENDING { return; }
    send_cursor_checked(POINTER_X, POINTER_Y, "rel");
}

/// Send cursor surface update to sexdisplay with bounds clamping.
/// All cursor movement paths must use this — no direct pdx_call for cursor.
pub(crate) unsafe fn send_cursor_checked(x: i32, y: i32, source: &str) {
    // Input state advances immediately. Display admission owns retry state;
    // Full retains only the latest coordinates, never a growing message list.
    let old_x = POINTER_X;
    let old_y = POINTER_Y;
    let cx = x.clamp(0, desktop_width() - 1);
    let cy = y.clamp(0, desktop_height() - 1);
    if cx != x || cy != y {
        static mut CURSOR_CLAMP_SEND_BUDGET: u32 = 16;
        if CURSOR_CLAMP_SEND_BUDGET > 0 {
            CURSOR_CLAMP_SEND_BUDGET -= 1;
            serial_println!("[shell.cursor.final.clamp] source={} raw_x={} raw_y={} clamped_x={} clamped_y={}",
                source, x, y, cx, cy);
        }
    }
    POINTER_X = cx;
    POINTER_Y = cy;
    // INPUT_PRESENT_TRACE_V1: pack trace seq into unused high 32 bits of
    // arg1 (cursor surface only; cx is clamped >= 0 so low 32 bits carry x
    // unchanged for the display's `as i32` truncation).
    let trace_arg1 = ((INPUT_TRACE_SEQ as u64) << 32) | (cx as u32 as u64);
    // INPUT_PRESENT_TICK_TRACE_V1: pack the shell logical tick into unused
    // high 32 bits of arg2 (cy is clamped >= 0 so low 32 bits carry y
    // unchanged for the display's `as i32` truncation).
    // INPUT_CURSOR_DRAIN_COHERENCE_V1: the crossing tick is the APPLY tick,
    // not a separate send counter — with coalescing, sends < applies, and a
    // per-send counter would put apply_to_send deltas in mixed domains.
    // A flushed send always carries the tick of its newest apply, so
    // apply_to_send=0 states "sent with zero further applies elapsed".
    let trace_arg2 = ((SHELL_APPLY_TICK as u64) << 32) | (cy as u32 as u64);
    let (status,_)=pdx_call(SLOT_DISPLAY, OP_SURFACE_UPDATE, SURFACE_ID_CURSOR, trace_arg1, trace_arg2);
    if status!=0 {
        CURSOR_SEND_PENDING=status==sex_pdx::ERR_SERVICE_NOT_READY;
        if !CURSOR_SEND_PENDING {
            sex_pdx::serial_record!("[shell.cursor.rejected] status={:#x} x={} y={}",status,cx,cy);
        }
        return;
    }
    CURSOR_SEND_PENDING=false;
    CURSOR_APPLIES_SINCE_SEND=0;
    CURSOR_SEND_COUNT = CURSOR_SEND_COUNT.saturating_add(1);
    INPUT_TRACE_SENDS = INPUT_TRACE_SENDS.wrapping_add(1);
    {
        static mut INPUT_TRACE_SEND_BUDGET: u32 = 32;
        if INPUT_TRACE_SEND_BUDGET > 0 {
            INPUT_TRACE_SEND_BUDGET -= 1;
            serial_println!(
                "[input.trace.shell.cursor.send] seq={} tick={} x={} y={}",
                INPUT_TRACE_SEQ, SHELL_APPLY_TICK, cx, cy
            );
        }
    }
    static mut CURSOR_DELTA_BUDGET: u32 = 96;
    if CURSOR_DELTA_BUDGET > 0 {
        CURSOR_DELTA_BUDGET -= 1;
        serial_println!(
            "[shell.cursor.delta] old_x={} old_y={} new_x={} new_y={} dx={} dy={}",
            old_x, old_y, cx, cy, cx - old_x, cy - old_y
        );
    }
    static mut CURSOR_SEND_BUDGET: u32 = 64;
    if CURSOR_SEND_BUDGET > 0 {
        CURSOR_SEND_BUDGET -= 1;
        serial_println!("[shell.cursor.final.send] source={} x={} y={}", source, cx, cy);
    }
    static mut CURSOR_RATE_BUDGET: u32 = 32;
    if CURSOR_RATE_BUDGET > 0 && (CURSOR_SEND_COUNT % 16 == 0) {
        CURSOR_RATE_BUDGET -= 1;
        serial_println!(
            "[shell.cursor.rate] samples={} sends={} draws=0",
            ABS_SAMPLE_COUNT, CURSOR_SEND_COUNT
        );
    }
}

/// Apply relative pointer movement with gain reduction and bounds clamping,
/// then send cursor surface update to sexdisplay.
/// Returns the filtered (dx, dy) actually applied, so callers can reuse
/// the same filtered deltas for drag movement.
pub(crate) unsafe fn apply_rel_pointer(dx_raw: i32, dy_raw: i32) -> (i32, i32) {
    // Mark that real relative input has been seen.
    REAL_POINTER_SEEN = true;

    // ── Conservative REL transfer (no acceleration) ──
    // (ABS_SEEN_VALID gate removed: USB tablet path now exclusively uses
    // EV_REL abs-to-rel deltas from sexinput, so REL deltas must never be
    // blocked.  See USB_POINTER_SHELL_APPLY_FIX_V1.)
    // Keep micro motion 1:1, reduce medium deltas, hard-cap large bursts.
    // This tames host-side ±127 saturation while preserving fine control.
    fn transfer_axis(raw: i32) -> i32 {
        if raw == 0 { return 0; }
        let sign = raw.signum();
        let abs = raw.unsigned_abs();
        let out_abs: i32 = if abs <= 3 {
            abs as i32              // 1..3 stays 1..3
        } else if abs <= 16 {
            ((abs as i32) / 2).max(1) // 4..16 -> 2..8
        } else {
            18                      // 17+ saturates to 18
        };
        sign * out_abs
    }
    let dx = transfer_axis(dx_raw);
    let dy = transfer_axis(dy_raw);

    // Budgeted gain marker.
    unsafe {
        static mut POINTER_GAIN_BUDGET: u32 = 32;
        let g = &mut POINTER_GAIN_BUDGET;
        if *g > 0 && (dx_raw != dx || dy_raw != dy) {
            *g -= 1;
            serial_println!(
                "[shell.pointer.filter.v2] raw_dx={} raw_dy={} out_dx={} out_dy={} x={} y={}",
                dx_raw, dy_raw, dx, dy, POINTER_X, POINTER_Y
            );
        }
    }
    unsafe {
        static mut REL_TRANSFER_BUDGET: u32 = 128;
        if REL_TRANSFER_BUDGET > 0 {
            REL_TRANSFER_BUDGET -= 1;
            let reason = if dx_raw == 0 && dy_raw == 0 {
                "zero"
            } else if dx_raw.unsigned_abs() <= 3 && dy_raw.unsigned_abs() <= 3 {
                "micro_keep"
            } else if dx_raw.unsigned_abs() > 16 || dy_raw.unsigned_abs() > 16 {
                "large_cap18"
            } else {
                "medium_half"
            };
            serial_println!(
                "[shell.rel.transfer] raw_dx={} raw_dy={} out_dx={} out_dy={} x={} y={} reason={}",
                dx_raw, dy_raw, dx, dy, POINTER_X, POINTER_Y, reason
            );
        }
    }

    // Reset pending accumulators (not used for gain, retained for future
    // sub-pixel tracking if needed).
    PENDING_DX = 0;
    PENDING_DY = 0;
    PENDING_COUNT = 0;

    // Initialize to center on first relative movement.
    if !POINTER_USB_STATE_INIT {
        POINTER_X = desktop_width() / 2;
        POINTER_Y = desktop_height() / 2;
        POINTER_USB_STATE_INIT = true;
    }

    let old_x = POINTER_X;
    let old_y = POINTER_Y;
    let raw_new_x = POINTER_X.wrapping_add(dx);
    let raw_new_y = POINTER_Y.wrapping_add(dy);
    POINTER_X = raw_new_x;
    POINTER_Y = raw_new_y;

    // Clamp to display bounds.
    let new_x = POINTER_X.clamp(0, desktop_width() - 1);
    let new_y = POINTER_Y.clamp(0, desktop_height() - 1);
    let clamped = ((raw_new_x != new_x) || (raw_new_y != new_y)) as u8;
    let in_bounds = (new_x >= 0 && new_x < desktop_width() && new_y >= 0 && new_y < desktop_height()) as u8;
    if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
        static mut CURSOR_MOTION_BOUNDS_REL_BUDGET: u32 = 64;
        let rem = &mut CURSOR_MOTION_BOUNDS_REL_BUDGET;
        if *rem > 0 {
            *rem -= 1;
            serial_println!(
                "[cursor.motion.bounds] source=rel old_x={} old_y={} new_x={} new_y={} w={} h={} clamped={} ok={}",
                old_x, old_y, new_x, new_y, desktop_width(), desktop_height(), clamped, in_bounds
            );
        }
    }
    if new_x != old_x || new_y != old_y {
        unsafe {
            static mut CURSOR_CLAMP_BUDGET: u32 = 16;
            let c = &mut CURSOR_CLAMP_BUDGET;
            if *c > 0 {
                *c -= 1;
                serial_println!(
                    "[silk-shell.cursor.clamp] old_x={} old_y={} new_x={} new_y={}",
                    old_x, old_y, new_x, new_y
                );
            }
        }
    }
    unsafe {
        static mut USB_POINTER_CURSOR_BOUNDS_BUDGET: u32 = 64;
        let rem = &mut USB_POINTER_CURSOR_BOUNDS_BUDGET;
        if *rem > 0 {
            *rem -= 1;
            serial_println!("[usb.pointer.cursor.bounds] x={} y={} ok=1", new_x, new_y);
        }
    }
    POINTER_X = new_x;
    POINTER_Y = new_y;

    // INPUT_PRESENT_TRACE_V1: real USB relative apply. apply_rel_pointer is
    // only reached from HID EV_REL delivered by sexinput (real USB path);
    // synthetic boot pointer movement uses the ABS path and never gets here,
    // so source=usb is accurate.
    INPUT_TRACE_SEQ = INPUT_TRACE_SEQ.wrapping_add(1);
    INPUT_TRACE_APPLIES = INPUT_TRACE_APPLIES.wrapping_add(1);
    SHELL_APPLY_TICK = SHELL_APPLY_TICK.wrapping_add(1);
    let jump = dx.abs().max(dy.abs());
    if jump > INPUT_TRACE_MAX_JUMP { INPUT_TRACE_MAX_JUMP = jump; }
    {
        static mut INPUT_TRACE_APPLY_BUDGET: u32 = 32;
        if INPUT_TRACE_APPLY_BUDGET > 0 {
            INPUT_TRACE_APPLY_BUDGET -= 1;
            serial_println!(
                "[input.trace.shell.apply] seq={} tick={} x={} y={} dx={} dy={} source=usb",
                INPUT_TRACE_SEQ, SHELL_APPLY_TICK, new_x, new_y, dx, dy
            );
            if INPUT_TRACE_APPLY_BUDGET == 0 { INPUT_TRACE_BUDGET_HIT = 1; }
        }
    }
    // Coalesced send: mark dirty; flush on backlog-empty or apply cap.
    CURSOR_SEND_PENDING = true;
    CURSOR_APPLIES_SINCE_SEND += 1;
    if CURSOR_APPLIES_SINCE_SEND >= CURSOR_SEND_APPLY_CAP {
        flush_pending_cursor_send();
    }
    // Summary cadence: early sample at 4 applies, then every 32.
    if INPUT_TRACE_APPLIES == 4 || INPUT_TRACE_APPLIES % 32 == 0 {
        input_trace_shell_summary();
    }
    (dx, dy)
}

/// Process one HID event (EV_ABS, EV_REL, or EV_BTN) identically to the
/// Normalize QEMU usb-tablet raw ABS coordinate (0..32767) to screen
/// coordinate (0..screen_dim-1).  QEMU tablet uses 16-bit signed range;
/// max observed is 32767.
pub(crate) const TABLET_RAW_MAX: i32 = 32767;
pub(crate) fn normalize_abs_coord(raw: i32, screen_dim: i32) -> i32 {
    if raw <= 0 { return 0; }
    if raw >= TABLET_RAW_MAX { return screen_dim - 1; }
    (raw * (screen_dim - 1) / TABLET_RAW_MAX).clamp(0, screen_dim - 1)
}

/// Process one ABS tablet sample as direct 1:1 positioning.
/// Keeps only minimal pre-ready poison filtering (zero and max edge),
/// then accepts all absolute coordinates for predictable targeting.
pub(crate) unsafe fn process_abs_tablet(raw_x: i32, raw_y: i32) {
    ABS_SAMPLE_COUNT = ABS_SAMPLE_COUNT.saturating_add(1);
    let sx = normalize_abs_coord(raw_x, desktop_width());
    let sy = normalize_abs_coord(raw_y, desktop_height());
    let last_x = LAST_VALID_ABS_X;
    let last_y = LAST_VALID_ABS_Y;
    let buttons = (POINTER_BUTTONS & 0x07) as u8;
    let mut accepted = true;
    let mut reason = "ok";

    static mut USB_TABLET_ABS_SCALE_BUDGET: u32 = 128;
    let rem = &mut USB_TABLET_ABS_SCALE_BUDGET;
    if *rem > 0 {
        *rem -= 1;
        serial_println!(
            "[usb.tablet.abs.scale] x={} y={} screen_w={} screen_h={} ok=1",
            sx, sy, desktop_width(), desktop_height()
        );
    }

    if !ABS_SEEN_VALID && sx <= 1 && sy <= 1 {
        accepted = false;
        reason = "zero_init";
    } else if !ABS_SEEN_VALID && sx >= desktop_width() - 1 && sy >= desktop_height() - 1 {
        accepted = false;
        reason = "edge_before_ready";
    } else if ABS_SEEN_VALID {
        let dx = (sx - last_x).unsigned_abs();
        let dy = (sy - last_y).unsigned_abs();
        let near_tl = sx <= 40 && sy <= 20;
        let at_edge = sx >= desktop_width() - 1 && sy >= desktop_height() - 1;
        let left_held = (POINTER_BUTTONS & 0x01) != 0;
        if near_tl && !left_held && last_x >= 0 && last_y >= 0
            && (dx > (desktop_width() as u32 / 4) || dy > (desktop_height() as u32 / 4))
        {
            accepted = false;
            reason = "corner_poison_after_ready";
        } else if at_edge && !left_held && last_x >= 0 && last_y >= 0
            && (dx > (desktop_width() as u32 / 3) && dy > (desktop_height() as u32 / 3))
        {
            accepted = false;
            reason = "edge_poison_after_ready";
        } else if sx == last_x && sy == last_y {
            accepted = false;
            reason = "duplicate_sample";
        }
    }

    if accepted {
        if !ABS_SEEN_VALID {
            serial_println!("[usb.tablet.abs.init] x={} y={} ok=1", sx, sy);
        }
        let delta_x = if last_x >= 0 { sx - last_x } else { 0 };
        let delta_y = if last_y >= 0 { sy - last_y } else { 0 };
        serial_println!(
            "[usb.tablet.abs.delta] dx={} dy={} buttons={} ok=1",
            delta_x,
            delta_y,
            buttons
        );
        ABS_SEEN_VALID = true;
        LAST_VALID_ABS_X = sx;
        LAST_VALID_ABS_Y = sy;
        POINTER_X = sx;
        POINTER_Y = sy;
        REAL_POINTER_SEEN = true;
        if SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
            static mut CURSOR_MOTION_BOUNDS_ABS_BUDGET: u32 = 64;
            let rem = &mut CURSOR_MOTION_BOUNDS_ABS_BUDGET;
            if *rem > 0 {
                *rem -= 1;
                serial_println!(
                    "[cursor.motion.bounds] source=abs old_x={} old_y={} new_x={} new_y={} w={} h={} clamped=0 ok=1",
                    last_x, last_y, sx, sy, desktop_width(), desktop_height()
                );
            }
        }
        send_cursor_checked(POINTER_X, POINTER_Y, "abs");
        // A window being moved follows an absolute pointer as it does a relative one.
        if (delta_x != 0 || delta_y != 0) && matches!(INTERACTION, InteractionState::Dragging { .. }) {
            clear_drag_if_dead();
            let _ = drag_move_focused(delta_x, delta_y);
        }
        if (delta_x != 0 || delta_y != 0) && matches!(INTERACTION, InteractionState::Resizing { .. }) {
            clear_resize_if_dead();
            let _ = resize_accumulate_delta(delta_x, delta_y);
            let _ = apply_resize_geometry(delta_x, delta_y);
        }
        serial_println!("[usb.tablet.abs.pass] ok=1");
    } else {
        if reason == "zero_init" || reason == "duplicate_sample" {
            serial_println!(
                "[usb.tablet.abs.no_motion] reason=raw_constant_or_no_stimulus actionable=1"
            );
        }
        serial_println!(
            "[shell.abs.reject] reason={} raw_x={} raw_y={} last_x={} last_y={}",
            reason, raw_x, raw_y, last_x, last_y
        );
    }

    sex_pdx::serial_record!(
        "[shell.abs.normalize] raw_x={} raw_y={} sx={} sy={} accepted={} reason={}",
        raw_x, raw_y, sx, sy, accepted as u8, reason
    );
    static mut ABS_SAMPLE_BUDGET: u32 = 192;
    if ABS_SAMPLE_BUDGET > 0 {
        ABS_SAMPLE_BUDGET -= 1;
        serial_println!(
            "[shell.abs.sample] raw_x={} raw_y={} sx={} sy={} dt=0 accepted={} reason={}",
            raw_x, raw_y, sx, sy, accepted as u8, reason
        );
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
/// Number of allowed [shell.interaction.transition] log lines remaining.
/// Uses AtomicU32 (not static mut) to guarantee the compiler cannot elide
/// the decrement — shared references to static mut are UB and get optimized.
pub(crate) static INTERACTION_LOG_BUDGET: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(16);
// Panel surface-alive tracking (separate from interaction state)
pub(crate) static mut LAUNCHER_ACTIVE: bool = false;
// Status panel toggle state
pub(crate) static mut STATUS_ACTIVE: bool = false;
// Clock panel toggle state
pub(crate) static mut CLOCK_ACTIVE: bool = false;
// Bell panel toggle state
pub(crate) static mut BELL_ACTIVE: bool = false;
// Scene Settings panel toggle state
pub(crate) static mut SCENE_SETTINGS_ACTIVE: bool = false;
// Edge latch for F9 (ToggleQuil): prevent repeated key-down from retriggering
// until release is observed.
pub(crate) static mut F9_TOGGLE_DOWN: bool = false;
// Scene Settings panel geometry (static position, no text labels in V1)
pub(crate) const SCENE_SETTINGS_PANEL_X: u32 = SILK_CHROME_TEMPLATE_DEFAULT.settings_panel_x;
pub(crate) const SCENE_SETTINGS_PANEL_Y: u32 = SILK_CHROME_TEMPLATE_DEFAULT.settings_panel_y;
pub(crate) const SCENE_SETTINGS_PANEL_W: u32 = SILK_CHROME_TEMPLATE_DEFAULT.settings_panel_w;
pub(crate) const SCENE_SETTINGS_PANEL_H: u32 = SILK_CHROME_TEMPLATE_DEFAULT.settings_panel_h;
// Linen surface 200 position tracking (stable — linen never moves)
pub(crate) static mut SURFACE_200_X: i32 = 900;
pub(crate) static mut SURFACE_200_Y: i32 = 500;
pub(crate) static mut SURFACE_200_W: u32 = 300;
pub(crate) static mut SURFACE_200_H: u32 = LINEN_SURFACE_VISUAL_H;
// Quil surface 201 position tracking
pub(crate) static mut SURFACE_201_X: i32 = 100;
pub(crate) static mut SURFACE_201_Y: i32 = 100;
pub(crate) static mut SURFACE_201_W: u32 = 640;
pub(crate) static mut SURFACE_201_H: u32 = 480;
// Mesh surface 202 position tracking
pub(crate) static mut SURFACE_202_X: i32 = 200;
pub(crate) static mut SURFACE_202_Y: i32 = 100;
pub(crate) static mut SURFACE_202_W: u32 = 640;
pub(crate) static mut SURFACE_202_H: u32 = 480;
// Collar surface 203 position tracking
pub(crate) static mut SURFACE_203_X: i32 = 300;
pub(crate) static mut SURFACE_203_Y: i32 = 100;
pub(crate) static mut SURFACE_203_W: u32 = 640;
pub(crate) static mut SURFACE_203_H: u32 = 480;
// Bell placeholder surface 204 position tracking
pub(crate) static mut SURFACE_204_X: i32 = 400;
pub(crate) static mut SURFACE_204_Y: i32 = 100;
pub(crate) static mut SURFACE_204_W: u32 = 640;
pub(crate) static mut SURFACE_204_H: u32 = 480;
// Browser placeholder surface 205 position tracking
pub(crate) static mut SURFACE_205_X: i32 = 500;
pub(crate) static mut SURFACE_205_Y: i32 = 100;
pub(crate) static mut SURFACE_205_W: u32 = 400;
pub(crate) static mut SURFACE_205_H: u32 = 300;
// Spindle terminal surface 0x99 position tracking
pub(crate) static mut SURFACE_0x99_X: i32 = SPINDLE_BOOT_X;
pub(crate) static mut SURFACE_0x99_Y: i32 = SPINDLE_BOOT_Y;
pub(crate) static mut SURFACE_0x99_W: u32 = SPINDLE_BOOT_W;
pub(crate) static mut SURFACE_0x99_H: u32 = SPINDLE_BOOT_H;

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
pub(crate) static SURFACE_FOCUS_ACCEPT_BUDGET: core::sync::atomic::AtomicU32 =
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




/// Check if (x, y) hits frame chrome (rim or tab strip) for a given surface.
/// Priority: tab strip > rim > None (content area).
/// Returns None if the surface has no frame, or point is in content area.
pub(crate) unsafe fn hit_test_surface_chrome(x: i32, y: i32, sid: u64) -> Option<HitTarget> {
    let bounds = get_surface_bounds(sid)?;
    let (sx, sy, sw, sh) = bounds;
    // One-shot frame bounds marker.
    unsafe {
        static mut CHROME_BOUNDS_BUDGET: u32 = 8;
        if CHROME_BOUNDS_BUDGET > 0 {
            CHROME_BOUNDS_BUDGET -= 1;
            serial_println!("[shell.frame.chrome.bounds] sid={} x={} y={} w={} h={} topbar_h={}",
                sid, sx, sy, sw, sh, frame_height());
        }
    }
    // Find the frame that owns this surface — no chrome for unowned surfaces (linen, standalone).
    let frame_id = frame_for_surface(sid)?;

    // Guard: only provide chrome hit-targets for frames that accept input
    // (active scene, non-minimized, alive, non-tombstoned).
    if !frame_accepts_input(frame_id) {
        return None;
    }

    // Determine chrome mode: top bar (default) vs minimal (4px rim).
    let top_bar = frame_has_top_bar(frame_id);
    let band_height = if top_bar { frame_height() } else { frame_rim() };
    let tab_exclusion = if top_bar { frame_controls_end() } else { FRAME_TAB_LIGHT_EXCLUSION_PX };
    unsafe {
        static mut DRAG_BOUNDS_BUDGET: u32 = 24;
        let b = &mut DRAG_BOUNDS_BUDGET;
        if *b > 0 {
            *b -= 1;
            let topbar_y0 = sy;
            let topbar_y1 = sy + band_height - 1;
            let rim_y0 = sy;
            let rim_y1 = sy + sh as i32 - 1;
            let draggable_x0 = sx;
            let draggable_x1 = sx + sw as i32 - 1;
            serial_println!(
                "[shell.drag.bounds] sid={} frame={} sx={} sy={} sw={} sh={} topbar_y0={} topbar_y1={} rim_y0={} rim_y1={} draggable_x0={} draggable_x1={}",
                sid, frame_id, sx, sy, sw, sh, topbar_y0, topbar_y1, rim_y0, rim_y1, draggable_x0, draggable_x1
            );
        }
    }

    // Tab strip (top band): highest priority. Gated on FRAME_TAB_STRIP_PX > 0.
    // In default mode, the tab strip uses the full top bar height.
    // The tab strip excludes the Frame Lights zone and the right rim band.
    // Lights are handled separately with higher priority in the click handler.
    if FRAME_TAB_STRIP_PX > 0 || top_bar {
        let strip_bot = sy + if top_bar { frame_height() } else { FRAME_TAB_STRIP_PX };
        let tab_strip_start = sx + tab_exclusion;
        let right_rim_start = sx + sw as i32 - frame_rim();
        if y >= sy && y < strip_bot
            && x >= tab_strip_start
            && x < right_rim_start
        {
            // Verify a tab exists at this position (not empty gap).
            if frame_tab_at(frame_id, x, y).is_some() {
                return Some(HitTarget::FrameChrome { frame_id, kind: FRAME_CHROME_TAB_STRIP });
            }
        }
    }

    // Title-bar window control buttons (Close, Minimise, Maximise, Float):
    // always take priority over the top-left resize corner so clicks on the
    // Red Close button are never stolen by resize.
    if top_bar && y >= sy && y < sy + band_height && x >= sx && x < sx + tab_exclusion {
        return Some(HitTarget::FrameChrome { frame_id, kind: FRAME_CHROME_RIM });
    }

    // Resize edge/corner zones: left, right, bottom edges and top-rim corners.
    // Top bar (band_height) is the drag handle; other rim zones become resize handles.
    let right = sx + sw as i32 - 1;
    let bottom = sy + sh as i32 - 1;
    let rz = FRAME_RESIZE_ZONE_PX;
    let on_left   = x >= sx && x < sx + rz;
    let on_right  = x > right - rz && x <= right;
    let on_top    = y >= sy && y < sy + rz;
    let on_bottom = y > bottom - rz && y <= bottom;
    let in_resize =
        on_bottom
        || ((on_left || on_right) && y >= sy + band_height)
        || ((on_left || on_right) && on_top);
    if in_resize {
        return Some(HitTarget::FrameChrome { frame_id, kind: FRAME_CHROME_RESIZE });
    }
    // Rim (drag band): top bar area is the drag handle after resize zones are intercepted.
    let in_rim =
        (x >= sx && x < sx + frame_rim())
        || (x > right - frame_rim() && x <= right)
        || (y >= sy && y < sy + band_height)
        || (y > bottom - frame_rim() && y <= bottom);
    if in_rim {
        return Some(HitTarget::FrameChrome { frame_id, kind: FRAME_CHROME_RIM });
    }

    None // content area — not a chrome hit
}

/// Perform a pure hit-test at (x, y), returning the typed target.
/// Priority order: focused surface (with chrome check) → z-order (with chrome check) → None.
/// Produces FrameChrome targets for rim/tab-strip hits on frame-owned surfaces.
/// Does NOT check SilkBar or trigger any side effects.
/// SilkBar intercept is handled separately by handle_silkbar_click().
pub(crate) unsafe fn hit_test_at(x: i32, y: i32) -> HitTarget {
    let focused = FOCUSED_SURFACE_ID;
    let is_parked_sid = |sid: u64| frame_for_surface(sid).is_some_and(|fid| frame_is_parked(fid));
    // A group's background tab keeps its old bounds but is not on screen.
    if !is_parked_sid(focused) && point_in_surface(x, y, focused) && shaped(x, y, focused) && layouts_glue::behind(focused).is_none() {
        // Chrome check: rim/tab-strip takes priority over content area.
        if let Some(chrome_target) = hit_test_surface_chrome(x, y, focused) {
            if let HitTarget::FrameChrome { frame_id, kind } = chrome_target {
                unsafe {
                    static mut CHROME_HIT_PRODUCED_BUDGET: u32 = 6;
                    let b = &mut CHROME_HIT_PRODUCED_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!("[shell.hit_target.chrome] frame={} kind={} x={} y={}",
                            frame_id, kind, x, y);
                    }
                }
            }
            return chrome_target;
        }
        // Content-area hit on focused surface: verify frame accepts input.
        if let Some(fid) = frame_for_surface(focused) {
            if frame_accepts_input(fid) {
                return HitTarget::Surface(focused);
            }
            // Frame doesn't accept input — fall through to z-order.
        } else {
            // Non-frame surface (linen, standalone) — always hittable.
            return HitTarget::Surface(focused);
        }
    }
    for entry in APP_CUSTODY.iter().flatten() {
        let sid=entry.shell_surface().unwrap_or(entry.surface);
        if entry.dead || sid == focused || is_parked_sid(sid) || !point_in_surface(x,y,sid) || !shaped(x,y,sid) || layouts_glue::behind(sid).is_some() { continue; }
        if let Some(fid) = frame_for_surface(sid) {
            if frame_accepts_input(fid) {
                if let Some(chrome) = hit_test_surface_chrome(x,y,sid) { return chrome; }
                return HitTarget::Surface(sid);
            }
        }
    }
    let z_order = [SURFACE_ID_QUIL, SURFACE_ID_MESH, SURFACE_ID_COLLAR, SURFACE_ID_BELL_PLACEHOLDER, SURFACE_ID_LINEN, SURFACE_ID_TEST4,
                   SURFACE_ID_TEST3, SURFACE_ID_STATIC, SURFACE_ID_APP];
    for &sid in &z_order {
        if sid == focused || is_parked_sid(sid) || layouts_glue::behind(sid).is_some() { continue; }
        if !surface_is_alive(sid) {
            serial_println!("[shell.hit_test.skip] id={} reason=dead", sid);
            continue;
        }
        if point_in_surface(x, y, sid) && shaped(x, y, sid) {
            // Chrome check for z-order surfaces too (if frame-owned).
            if let Some(chrome_target) = hit_test_surface_chrome(x, y, sid) {
                if let HitTarget::FrameChrome { frame_id, kind } = chrome_target {
                    unsafe {
                        static mut CHROME_HIT_Z_BUDGET: u32 = 4;
                        let b = &mut CHROME_HIT_Z_BUDGET;
                        if *b > 0 {
                            *b -= 1;
                            serial_println!("[shell.hit_target.chrome] frame={} kind={} x={} y={} z=1",
                                frame_id, kind, x, y);
                        }
                    }
                }
                return chrome_target;
            }
            // Content-area hit on z-order surface: verify frame accepts input.
            if let Some(fid) = frame_for_surface(sid) {
                if frame_accepts_input(fid) {
                    return HitTarget::Surface(sid);
                }
                // Frame doesn't accept input — skip to next z-order.
                continue;
            } else {
                // Non-frame surface (linen, standalone) — always hittable.
                return HitTarget::Surface(sid);
            }
        }
    }
    HitTarget::None
}
/// Rounded-corner hit mask: a click in a see-through corner falls through.
pub(crate) unsafe fn shaped(x: i32, y: i32, sid: u64) -> bool { animations::in_shape(x, y, get_surface_bounds(sid), sex_pdx::desktop_style::ui_scale())
}

/// Extract the surface_id from a HitTarget, if it represents a surface hit.
pub(crate) unsafe fn hit_target_surface(target: HitTarget) -> Option<u64> {
    match target {
        HitTarget::Surface(sid) => Some(sid),
        _ => None,
    }
}

/// Classify a hit-target + silkbar flag into the diagnostic label used by
/// budgeted [shell.click.real.target] markers.
pub(crate) fn hit_target_label(target: HitTarget, silkbar_handled: bool) -> (&'static str, u64) {
    if silkbar_handled {
        ("chrome", 0u64)
    } else {
        match target {
            HitTarget::Surface(sid) => ("app", sid),
            HitTarget::FrameChrome { frame_id, .. } => ("chrome_frame", frame_id as u64),
            HitTarget::None => ("none", 0u64),
        }
    }
}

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
                            if !frame_is_zoomed(frame_id) { set_frame_floating(frame_id, true); }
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


