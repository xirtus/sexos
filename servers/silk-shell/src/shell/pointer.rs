// SPDX-License-Identifier: GPL-3.0-only
//! Cursor, relative and absolute pointer input, program pointer and drag-and-drop.
use crate::*;

/// Set true by apply_rel_pointer on first real relative input.
/// Once set, EV_ABS handlers skip synthetic proof absolute events
/// to prevent cursor yanking during normal operation.
static mut REAL_POINTER_SEEN: bool = false;

/// Last accepted ABS position (for button-down trust).
static mut LAST_VALID_ABS_X: i32 = -1;
static mut LAST_VALID_ABS_Y: i32 = -1;
static mut ABS_SAMPLE_COUNT: u32 = 0;
static mut CURSOR_SEND_COUNT: u32 = 0;
/// INPUT_PRESENT_TRACE_V1: trace-only correlation state. The sequence is
/// packed into the unused high 32 bits of OP_SURFACE_UPDATE arg1 for the
/// cursor surface only; sexdisplay truncates arg1 with `as i32` so existing
/// consumers are unaffected (no ABI layout or semantic change).
static mut INPUT_TRACE_SEQ: u32 = 0;
static mut INPUT_TRACE_APPLIES: u32 = 0;
static mut INPUT_TRACE_SENDS: u32 = 0;
static mut INPUT_TRACE_MAX_JUMP: i32 = 0;
static mut INPUT_TRACE_BUDGET_HIT: u32 = 0;
/// INPUT_PRESENT_TICK_TRACE_V1: local monotonic logical tick (no time
/// source). SHELL_APPLY_TICK increments per real USB pointer apply and is
/// the single shell tick domain: sends stamp the apply tick current at send
/// time (INPUT_CURSOR_DRAIN_COHERENCE_V1 removed the separate send counter
/// because coalescing makes sends < applies). Packed into the unused high
/// 32 bits of OP_SURFACE_UPDATE arg2 for the cursor surface only;
/// sexdisplay truncates arg2 with `as i32` (y stays in low 32), same
/// truncation safety as seq-in-arg1, so no consumer sees a change.
static mut SHELL_APPLY_TICK: u32 = 0;

/// Emit the shell trace summary (unbounded counters, budget-free marker).
unsafe fn input_trace_shell_summary() {
    serial_println!(
        "[input.trace.shell.summary] applies={} sends={} drag_moves={} max_jump={} budget_hit={}",
        INPUT_TRACE_APPLIES, INPUT_TRACE_SENDS, INPUT_TRACE_DRAG_MOVES,
        INPUT_TRACE_MAX_JUMP, INPUT_TRACE_BUDGET_HIT
    );
}
/// Tracker-lite accumulator: raw deltas are queued across EV_REL frames
/// and flushed as a single cursor update when enough motion accumulates.
/// Reduces steppy feel from per-event scaling of large bursts.
static mut PENDING_DX: i32 = 0;
static mut PENDING_DY: i32 = 0;
static mut PENDING_COUNT: u8 = 0;

/// INPUT_CURSOR_DRAIN_COHERENCE_V1: coalesced cursor send state. Relative
/// pointer applies mark the cursor dirty instead of sending per event; the
/// send flushes when the shell's HID backlog drains (main loop) or after
/// CURSOR_SEND_APPLY_CAP applies, bounding visible staleness. Latest
/// POINTER_X/Y always wins — intermediate positions are never sent stale.
const CURSOR_SEND_APPLY_CAP: u32 = 4;

static mut CURSOR_APPLIES_SINCE_SEND: u32 = 0;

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

/// Hover selects the exact live Browser incarnation once. Its held catalog
/// route remains in APP_INPUT while admission is contended; focus never does.
unsafe fn browser_wheel_destination()->Option<sex_pdx::clipboard::Participant>{
    if fullscreen::surface().is_some() || COMMAND_PALETTE_OPEN || ATLAS_MODE_ENABLED || LAUNCHER_ACTIVE || CLOCK_ACTIVE || STATUS_ACTIVE || BELL_ACTIVE || SCENE_SETTINGS_ACTIVE
        || !matches!(INTERACTION,InteractionState::Idle) || POINTER_BUTTONS!=0 {return None;}
    if POINTER_X<0 || POINTER_Y<0 || POINTER_X>=desktop_width() || POINTER_Y>=desktop_height(){return None}
    let sid=match hit_test_at(POINTER_X,POINTER_Y){HitTarget::Surface(sid)=>sid,_=>return None};
    let fid=frame_for_surface(sid)?;
    if !frame_accepts_input(fid){return None}
    let(x,y,w,h)=get_surface_bounds(sid)?;
    let px=POINTER_X as i64;let py=POINTER_Y as i64;
    let body=chrome_metrics().body(w,h);
    if px<x as i64+body.x as i64 || py<y as i64+body.y as i64 || px>=x as i64+body.x as i64+body.w as i64 || py>=y as i64+body.y as i64+body.h as i64{return None}
    let e=APP_CUSTODY.iter().flatten().find(|e|e.surface==sid&&!e.dead&&!e.retired&&!e.close_pending)?;
    let c=sex_pdx::app_lifecycle::catalog(e.slot).ok()?;
    let p=app_input_participant(e,c)?;
    browser_input_participant(p).then_some(p)
}
// ── Mouse input for program windows ─────────────────────────────────────────
// A program gets moves, presses, releases and wheel steps over its pixel area, in
// pixels from that area's top-left. A press inside captures the pointer until every
// button is up, so drags that leave the window still end in it.
pub(crate) static mut POINTER_CAPTURE: u64 = 0;
pub(crate) static mut POINTER_HOVER: u64 = 0;
pub(crate) fn is_pointer_move(word:u64)->bool{
    matches!(sex_pdx::app_pointer::Pointer::decode(word,0,sex_pdx::app_pointer::CLASS),Some(sex_pdx::app_pointer::Pointer{kind:sex_pdx::app_pointer::Kind::Move,..}))
}
/// The program window under the pointer (or holding its capture), with the pointer
/// relative to its pixel area, and whether the pointer is inside that area.
unsafe fn program_pointer_target()->Option<(u64,sex_pdx::clipboard::Participant,i16,i16,bool)>{
    if ruffle_glue::is_open() || OVERVIEW.is_open() || SCREENSHOT.is_open() || COMMAND_PALETTE_OPEN || ATLAS_MODE_ENABLED || LAUNCHER_ACTIVE || CLOCK_ACTIVE || STATUS_ACTIVE || BELL_ACTIVE || SCENE_SETTINGS_ACTIVE {return None}
    if let Some(sid)=fullscreen::surface() {
        return Some((sid,program_participant(sid)?,POINTER_X as i16,POINTER_Y as i16,true));
    }
    let sid=if POINTER_CAPTURE!=0 {POINTER_CAPTURE} else {
        if matches!(INTERACTION,InteractionState::Dragging{..}){return None}
        match hit_test_at(POINTER_X,POINTER_Y){HitTarget::Surface(sid)=>sid,_=>return None}
    };
    let p=program_participant(sid)?;
    let fid=frame_for_surface(sid)?;
    if !frame_accepts_input(fid){return None}
    let(x,y,w,h)=get_surface_bounds(sid)?;
    let body=chrome_metrics().body(w,h);let(aw,ah)=(body.w,body.h);
    let lx=POINTER_X-(x+body.x as i32);
    let ly=POINTER_Y-(y+body.y as i32);
    let inside=lx>=0&&ly>=0&&lx<aw as i32&&ly<ah as i32;
    Some((sid,p,lx.clamp(i16::MIN as i32,i16::MAX as i32) as i16,ly.clamp(i16::MIN as i32,i16::MAX as i32) as i16,inside))
}
unsafe fn program_pointer_send(p:sex_pdx::clipboard::Participant,x:i16,y:i16,kind:sex_pdx::app_pointer::Kind)->bool{
    let word=sex_pdx::app_pointer::Pointer{x,y,buttons:POINTER_BUTTONS&7,kind,mods:APP_MODIFIERS.pointer()}.wire();
    let accepted=APP_INPUT.push_move(app_input::Item{destination:p,input:app_input::Input::Pointer(word)},is_pointer_move);
    app_input_poll();
    accepted
}
unsafe fn program_pointer_leave(){
    if POINTER_HOVER==0 {return}
    let sid=core::mem::replace(&mut POINTER_HOVER,0);
    if let Some(p)=program_participant(sid){program_pointer_send(p,-1,-1,sex_pdx::app_pointer::Kind::Leave);}
}
/// After the pointer moved.
pub(crate) unsafe fn program_pointer_motion(){
    if SCREENSHOT.motion(POINTER_X,POINTER_Y) {screenshot_ui(true);}
    match program_pointer_target(){
        Some((sid,p,x,y,inside)) if inside || POINTER_CAPTURE==sid => {
            if POINTER_HOVER!=sid {program_pointer_leave();POINTER_HOVER=sid;}
            program_pointer_send(p,x,y,sex_pdx::app_pointer::Kind::Move);
        }
        _ => program_pointer_leave(),
    }
}
// ── Drag and drop between programs (`sex_pdx::dnd`) ─────────────────────────
// A drag belongs to the run holding the pointer; it ends when every button is up.
pub(crate) struct DndDrag{pub(crate) source:sex_pdx::clipboard::Participant,pub(crate) sid:u64,pub(crate) ticket:u64,pub(crate) payload:sex_pdx::dnd::Payload}
static mut DND_DRAG:Option<DndDrag>=None;
fn dnd_send(route:u64,op:u64,m:sex_pdx::dnd::Message)->bool{
    let [a,b,c]=m.wire();
    for _ in 0..64{
        match pdx_call_checked(route,op,a,b,c){Ok(_)=>return true,Err(sex_pdx::ERR_SERVICE_NOT_READY)=>sys_yield(),Err(_)=>return false}
    }
    false
}
// ── The clipboard for ordinary programs (sex_pdx::program_clipboard) ─────
/// The program the person last pressed a key or clicked in, and when.
/// The extra keys each program run asked for (`app_key::OP_KEYS`), by pd and task.
static mut PROGRAM_KEYS:[Option<(sex_pdx::clipboard::Subject,u64)>;sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Program)]=[None;sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Program)];

pub(crate) unsafe fn program_held_note(code:u8,key:sex_pdx::app_key::Key,to:sex_pdx::clipboard::Participant){
    let slot=PROGRAM_HELD.iter().position(|e|e.is_some_and(|(c,_,_)|c==code)).or_else(||PROGRAM_HELD.iter().position(|e|e.is_none()));
    if let Some(i)=slot{PROGRAM_HELD[i]=Some((code,key,to));}
}
/// Focus moves to `sid`: a program that loses it gets the releases of the keys still
/// held in it, so nothing stays down there.
pub(crate) unsafe fn program_held_release(sid:u64){
    for e in PROGRAM_HELD.iter_mut(){
        let Some((_,key,to))=*e else{continue};
        if to.surface==sid{continue}
        *e=None;
        APP_INPUT.push(app_input::Item{destination:to,input:app_input::Input::KeyUp(key)});
    }
}
pub(crate) unsafe fn program_keys(subject:sex_pdx::clipboard::Subject)->u64{
    PROGRAM_KEYS.iter().flatten().find(|(s,_)|*s==subject).map_or(0,|(_,f)|*f)
}
/// A program asks for desktop keys or numpad marks; only a running program can.
pub(crate) unsafe fn shell_keys_message(msg:&sex_pdx::PdxMessage)->bool{
    use sex_pdx::app_key::{OP_KEYS,DESKTOP_KEYS,FUNCTION_KEYS,KEYPAD};
    if msg.type_id!=OP_KEYS{return false}
    let subject=sex_pdx::clipboard::Subject{pd:msg.caller_pd,task:msg.caller_task};
    let program=APP_CUSTODY.iter().flatten().any(|e|e.target==subject.pd&&e.task==subject.task&&!e.dead&&!e.retired
        &&app_catalog::by_surface(e.target,e.surface).is_some_and(|r|r.app==app_catalog::App::Program));
    let flags=msg.arg0&(DESKTOP_KEYS|FUNCTION_KEYS|KEYPAD);
    if !program||msg.arg0!=flags||msg.arg1!=0||msg.arg2!=0{
        sex_pdx::serial_record!("[shell.keys.denied] caller={} task={}",subject.pd,subject.task);return true
    }
    // Replace this run's entry, else a free one, else one of a program that ended.
    let live=|s:&sex_pdx::clipboard::Subject|APP_CUSTODY.iter().flatten().any(|e|e.target==s.pd&&e.task==s.task&&!e.dead&&!e.retired);
    let slot=PROGRAM_KEYS.iter().position(|e|e.is_some_and(|(s,_)|s==subject))
        .or_else(||PROGRAM_KEYS.iter().position(|e|e.is_none()))
        .or_else(||PROGRAM_KEYS.iter().position(|e|e.is_some_and(|(s,_)|!live(&s))));
    if let Some(i)=slot{PROGRAM_KEYS[i]=Some((subject,flags));}
    sex_pdx::serial_record!("[shell.keys.wanted] pd={} task={} flags={} ok={}",subject.pd,subject.task,flags,slot.is_some() as u8);
    true
}

/// A copy being put together, and whose.
static mut CLIP_FROM:Option<sex_pdx::clipboard::Subject>=None;
static mut CLIP_TEXT:sex_pdx::program_clipboard::Text=sex_pdx::program_clipboard::Text::new();
pub(crate) unsafe fn clip_touched(subject:sex_pdx::clipboard::Subject){CLIP_TOUCH=Some((subject,sex_pdx::get_ticks()));}
fn clip_send(route:u64,m:sex_pdx::program_clipboard::Message)->bool{
    let [a,b,c]=m.wire();
    for _ in 0..1024{
        match pdx_call_checked(route,sex_pdx::program_clipboard::OP_CLIPPED,a,b,c){Ok(_)=>return true,Err(sex_pdx::ERR_SERVICE_NOT_READY)=>sys_yield(),Err(_)=>return false}
    }
    false
}
/// A program's `OP_CLIP`: only the focused program, just used, copies or pastes.
pub(crate) unsafe fn shell_clip_message(msg:&sex_pdx::PdxMessage)->bool{
    use sex_pdx::program_clipboard::{self as pc,Message};
    if msg.type_id!=pc::OP_CLIP{return false}
    let Some(p)=focused_program_participant().filter(|p|p.subject.pd==msg.caller_pd&&p.subject.task==msg.caller_task)else{
        sex_pdx::serial_record!("[shell.clip.denied] caller={} task={} reason=not_focused",msg.caller_pd,msg.caller_task);return true
    };
    let touched=CLIP_TOUCH.is_some_and(|(s,t)|s==p.subject&&sex_pdx::get_ticks().saturating_sub(t)<=pc::TOUCH_TICKS);
    let done=|status:u8|{let _=clip_send(p.route,Message::Done{status});};
    match Message::decode([msg.arg0,msg.arg1,msg.arg2]){
        Some(Message::Copy{len})=>{
            if !touched{sex_pdx::serial_record!("[shell.clip.denied] caller={} reason=not_used",p.subject.pd);done(pc::DENIED);return true}
            CLIP_FROM=Some(p.subject);CLIP_TEXT.begin(len);
        }
        Some(Message::Data{offset,count,bytes})=>{
            if CLIP_FROM==Some(p.subject)&&!CLIP_TEXT.take(offset,count,&bytes){CLIP_FROM=None;CLIP_TEXT.erase();done(pc::INVALID);}
        }
        Some(Message::End{hash})=>{
            if CLIP_FROM.take()!=Some(p.subject){done(pc::INVALID);return true}
            let result=match CLIP_TEXT.finish(hash){Some(text)=>CLIPBOARD.publish_program(p.subject,text),None=>Err(sex_pdx::clipboard::Status::Invalid)};
            CLIP_TEXT.erase();
            sex_pdx::serial_record!("[shell.clip.copied] pd={} task={} len={} ok={}",p.subject.pd,p.subject.task,result.map_or(0,|r|r.len),result.is_ok() as u8);
            done(match result{Ok(_)=>pc::OK,Err(sex_pdx::clipboard::Status::Busy)=>pc::BUSY,Err(_)=>pc::INVALID});
        }
        Some(Message::Paste)=>{
            if !touched{sex_pdx::serial_record!("[shell.clip.denied] caller={} reason=not_used",p.subject.pd);done(pc::DENIED);return true}
            // The owner of what is on the clipboard must still be running.
            if !clipboard_source_ready(){done(pc::BUSY);return true}
            let Some(text)=CLIPBOARD.current_text()else{done(pc::EMPTY);return true};
            let mut ok=clip_send(p.route,Message::Begin{len:text.len()});
            for piece in pc::pieces(text){ok=ok&&clip_send(p.route,piece);}
            ok=ok&&clip_send(p.route,Message::End{hash:pc::hash(text)});
            sex_pdx::serial_record!("[shell.clip.pasted] pd={} task={} len={} ok={}",p.subject.pd,p.subject.task,text.len(),ok as u8);
        }
        _=>{}
    }
    true
}
/// A program's `OP_DRAG`.
pub(crate) unsafe fn shell_dnd_message(msg:&sex_pdx::PdxMessage)->bool{
    use sex_pdx::dnd::{self as d,Message};
    if msg.type_id!=d::OP_DRAG{return false}
    let held=POINTER_CAPTURE;
    let Some(source)=program_participant(held).filter(|p|p.subject.pd==msg.caller_pd&&p.subject.task==msg.caller_task&&POINTER_BUTTONS&1!=0)else{
        sex_pdx::serial_record!("[shell.dnd.denied] caller={} task={} reason=not_holding_pointer",msg.caller_pd,msg.caller_task);return true
    };
    match Message::decode([msg.arg0,msg.arg1,msg.arg2]){
        Some(Message::Begin{kind,len,extra})=>{
            DND_DRAG=Some(DndDrag{source,sid:held,ticket:if kind==d::FILE{extra}else{0},payload:d::Payload::new(kind,len,0)});
            sex_pdx::serial_record!("[shell.dnd.begin] source={} kind={} len={}",source.subject.pd,kind,len);
        }
        Some(Message::Data{offset,count,bytes})=>{
            if let Some(drag)=DND_DRAG.as_mut().filter(|g|g.source==source){if !drag.payload.take(offset,count,&bytes){DND_DRAG=None;}}
        }
        Some(Message::Cancel)=>{if DND_DRAG.as_ref().is_some_and(|g|g.source==source){DND_DRAG=None;}}
        _=>{}
    }
    true
}
/// The buttons all came up: the drag lands on the program window under the pointer.
unsafe fn dnd_release(){
    use sex_pdx::dnd::{self as d,Message};
    let Some(drag)=DND_DRAG.take()else{return};
    let mut taken=0u32;
    let target=match hit_test_at(POINTER_X,POINTER_Y){HitTarget::Surface(sid) if sid!=drag.sid=>program_participant(sid).map(|p|(sid,p)),_=>None};
    if let (Some((sid,p)),true)=(target,drag.payload.valid()){
        if let (Some(fid),Some((x,y,w,h)))=(frame_for_surface(sid),get_surface_bounds(sid)){
            let body=chrome_metrics().body(w,h);
            let lx=(POINTER_X-(x+body.x as i32)).clamp(0,body.w as i32-1) as i16;
            let ly=(POINTER_Y-(y+body.y as i32)).clamp(0,body.h as i32-1) as i16;
            let bytes=drag.payload.as_bytes();
            // A file goes to Files first, so the target may open it once it hears of it.
            if frame_accepts_input(fid){
                if drag.payload.kind==d::FILE{
                    let rows=(drag.source.subject.pd as u64)<<32|p.subject.pd as u64;
                    let _=pdx_call(sex_pdx::program_store::SHELL_ROUTE_SLOT,d::OP_GIVE,drag.ticket,rows,d::hash(bytes));
                }
                let mut ok=dnd_send(p.route,d::OP_DROP,Message::Begin{kind:drag.payload.kind,len:bytes.len(),extra:d::at(lx,ly)});
                for piece in d::pieces(bytes){ok=ok&&dnd_send(p.route,d::OP_DROP,piece);}
                ok=ok&&dnd_send(p.route,d::OP_DROP,Message::End);
                if ok{taken=p.subject.pd;}
            }
        }
    }
    sex_pdx::serial_record!("[shell.dnd.drop] source={} target={} kind={} len={}",drag.source.subject.pd,taken,drag.payload.kind,drag.payload.as_bytes().len());
    dnd_send(drag.source.route,d::OP_DROP,Message::Done{target:taken});
}
/// After a button changed; POINTER_BUTTONS already holds the new state.
pub(crate) unsafe fn program_pointer_button(button:u8,pressed:bool){
    if !pressed&&POINTER_BUTTONS&7==0{dnd_release();}
    if button==0 || button>3 {return}
    let b=match button{1=>0,2=>2,_=>1};
    let Some((sid,p,x,y,inside))=program_pointer_target() else {if POINTER_BUTTONS&7==0{POINTER_CAPTURE=0;} return};
    if pressed && !inside && POINTER_CAPTURE!=sid {return}
    if pressed {POINTER_CAPTURE=sid;POINTER_HOVER=sid;}
    if !pressed && POINTER_CAPTURE!=sid {return}
    let kind=if pressed{sex_pdx::app_pointer::Kind::Down{button:b}}else{sex_pdx::app_pointer::Kind::Up{button:b}};
    program_pointer_send(p,x,y,kind);
    if POINTER_BUTTONS&7==0 {POINTER_CAPTURE=0;}
}
/// Wheel steps over a program window that is not the built-in Browser (or SilkBar Space pills).
unsafe fn program_pointer_wheel(steps:i8)->bool{
    if fullscreen::surface().is_some() {
        if let Some((_,p,x,y,_))=program_pointer_target() {program_pointer_send(p,x,y,sex_pdx::app_pointer::Kind::Wheel{steps});}
        return true;
    }
    if crate::meta_hub_glue::wheel(steps) { return true; }
    if space_slide_glue::wheel_steps(steps) { return true; }
    match program_pointer_target(){
        Some((_,p,x,y,true)) => program_pointer_send(p,x,y,sex_pdx::app_pointer::Kind::Wheel{steps}),
        _ => false,
    }
}
pub(crate) unsafe fn browser_wheel_input(word:u64,reserved:u64){
    let Some(scroll)=sex_pdx::app_scroll::Scroll::decode(word,reserved,EV_WHEEL)else{
        sex_pdx::serial_record!("[shell.browser.wheel.rejected] reason=malformed effects=0");return;
    };
    let Some(destination)=browser_wheel_destination()else{
        if program_pointer_wheel(scroll.vertical()){return}
        sex_pdx::serial_record!("[shell.browser.wheel.rejected] reason=target wheel={} x={} y={} effects=0",scroll.vertical(),POINTER_X,POINTER_Y);return;
    };
    let accepted=APP_INPUT.push_scroll(app_input::Item{destination,input:app_input::Input::Scroll(scroll)});
    sex_pdx::serial_record!("[shell.browser.wheel.queued] pd={} task={} route={} wheel={} x={} y={} accepted={} capacity=32",destination.subject.pd,destination.subject.task,destination.route,scroll.vertical(),POINTER_X,POINTER_Y,accepted as u8);
    app_input_poll();
}
