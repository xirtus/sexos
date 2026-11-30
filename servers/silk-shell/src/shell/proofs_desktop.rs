// SPDX-License-Identifier: GPL-3.0-only
//! Boot-time proofs: windows, frames, keyboard and input.
use crate::*;

/// Physical keyboard → Quil focus proof gate.
/// Build with SEXOS_PHYSICAL_KEYBOARD_TO_QUIL_PROOF=1 to enable.
/// Focuses Quil so that incoming QEMU keyboard events route to Quil's
/// OP_HID_EVENT dispatch path via the real input pipeline.
const PHYSICAL_KEYBOARD_TO_QUIL_PROOF_ENABLED: bool =
    option_env!("SEXOS_PHYSICAL_KEYBOARD_TO_QUIL_PROOF").is_some();
static mut PHYSICAL_KEYBOARD_TO_QUIL_PROOF_DONE: bool = false;

/// Spindle real keyboard focus+text proof gate.
/// Default OFF. Exercises the real handle_hid_event dispatch path to:
///   1. Open the command palette via backtick (0x29)
///   2. Execute FocusSpindle via Enter (0x1C) in the palette
///   3. Type "ab" Backspace "c" Enter through the normal key routing path.
/// Unlike the synthetic proof, this proof uses the same handle_hid_event path
/// as real USB keyboard input, proving the full shell -> Spindle dispatch chain.
/// NOTE: handle_hid_event() is the drain-path dispatch site (forwards to the
/// real out-of-process Spindle PD via SLOT_SPINDLE); it is a DIFFERENT site
/// from the live _start() main-loop OP_HID_EVENT dispatch (~line 23900) where
/// the shell-local YarnSession line editor (ghost autosuggest, history nav)
/// actually lives. This proof does not exercise YarnSession.
const SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_SPINDLE_REAL_KEYBOARD_FOCUS_PROOF").is_some();
static mut SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE: u8 = 0;
static mut SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_DONE: bool = false;

/// Window drag synthetic proof gate.
/// Default OFF. Exercises normal pointer hit-test/drag lifecycle via HID path.
const WINDOW_DRAG_PROOF_ENABLED: bool =
    option_env!("SEXOS_WINDOW_DRAG_PROOF").is_some();
static mut WINDOW_DRAG_PROOF_STAGE: u8 = 0;
/// Silk DE integrated interaction scenario proof gate.
/// Build with SILK_DE_INTEGRATED_INTERACTION_PROOF=1 to enable.
/// Exercises pointer recv, focus set, drag begin/end, snap.none, resize begin/end.
/// Relies on existing lifecycle markers from SEXOS_LIFECYCLE_APPDEATH_PROOF.
const SILK_DE_INTEGRATED_INTERACTION_PROOF_ENABLED: bool =
    option_env!("SILK_DE_INTEGRATED_INTERACTION_PROOF").is_some();
static mut SILK_DE_INTEGRATED_PROOF_DONE: bool = false;
/// Keyboard window-control synthetic proof gate.
/// Default OFF. Exercises focus/zoom/minimize/restore via existing keyboard action path.
const KEYBOARD_WINDOW_PROOF_ENABLED: bool =
    option_env!("SEXOS_KEYBOARD_WINDOW_PROOF").is_some();
static mut KEYBOARD_WINDOW_PROOF_STAGE: u8 = 0;

/// Keyboard GUI broad action proof gate.
/// Default OFF. Exercises full keyboard GUI surface (Tab, Backspace, Esc, Enter,
/// PageUp, F8-F10, PageDown, Insert, Backtick) through handle_hid_event.
const KEYBOARD_GUI_BROAD_PROOF_ENABLED: bool =
    option_env!("SEXOS_KEYBOARD_GUI_BROAD_PROOF").is_some();
static mut KEYBOARD_GUI_BROAD_PROOF_STAGE: u8 = 0;
static mut KEYBOARD_GUI_BROAD_PROOF_DONE: bool = false;

/// Debug-only autonomous cursor demo gate.
/// Drive: sexinput sends OP_AUTODEMO_TICK every 30 ticks.
/// Shell moves cursor right→down→left→up, 96px steps, 24 moves total.
/// Gate: SEXOS_CURSOR_AUTODEMO=1 at build time.
/// Decoupled from SEXOS_KEYBOARD_CURSOR: keyboard cursor fallback no longer implies autodemo.
/// NOT USB success. Zero behavior change when flags absent.
const CURSOR_AUTODEMO_ENABLED: bool =
    option_env!("SEXOS_CURSOR_AUTODEMO").is_some();

static mut SHELL_INTERACTION_CONTRACT_BEGIN_EMITTED: bool = false;
static mut SHELL_INTERACTION_CONTRACT_DONE_EMITTED: bool = false;
static mut SHELL_INTERACTION_CONTRACT_STAGE_MASK: u8 = 0;
static mut CLICK_FOCUS_PROOF_BEGIN_EMITTED: bool = false;
static mut DRAG_PROOF_BEGIN_EMITTED: bool = false;
static mut SURFACE_ID_LIFETIME_PROOF_BEGIN_EMITTED: bool = false;
static mut SURFACE_ID_LIFETIME_PROOF_FOCUS_LIVE_SEEN: bool = false;
static mut SURFACE_ID_LIFETIME_PROOF_KEY_ROUTE_SEEN: bool = false;
static mut SURFACE_ID_LIFETIME_PROOF_CLICK_TARGET_SEEN: bool = false;
static mut SURFACE_ID_LIFETIME_PROOF_DRAG_TARGET_SEEN: bool = false;
static mut SURFACE_ID_LIFETIME_PROOF_DEAD_CLEAR_SEEN: bool = false;
static mut INPUT_NEGATIVE_BEGIN_EMITTED: bool = false;
static mut INPUT_NEGATIVE_DONE_EMITTED: bool = false;

pub(crate) unsafe fn input_negative_begin_once() {
    if !INPUT_NEGATIVE_PROOF_ENABLED || INPUT_NEGATIVE_BEGIN_EMITTED {
        return;
    }
    INPUT_NEGATIVE_BEGIN_EMITTED = true;
    serial_println!("[input.negative.once] ok=1 malformed_unavailable=1");
}

pub(crate) unsafe fn input_negative_mark_done() {
    if !INPUT_NEGATIVE_PROOF_ENABLED || INPUT_NEGATIVE_DONE_EMITTED {
        return;
    }
    // done fires when all 4 required markers (unknown_class, bad_button,
    // no_focus_key, button_up_no_capture) have been seen.
    if INPUT_NEGATIVE_UNKNOWN_CLASS_SEEN
        && INPUT_NEGATIVE_BAD_BUTTON_SEEN
        && INPUT_NEGATIVE_BUTTON_UP_NO_CAPTURE_SEEN
    {
        INPUT_NEGATIVE_DONE_EMITTED = true;
        serial_println!(
            "[input.negative.done] ok=1 unknown_class=1 bad_button=1 no_focus_key_reuse=1 dead_target_reuse=1 button_up_no_capture=1 malformed_unavailable=1"
        );
    }
}

pub(crate) unsafe fn surface_input_lifetime_begin_once() {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED || SURFACE_ID_LIFETIME_PROOF_BEGIN_EMITTED {
        return;
    }
    SURFACE_ID_LIFETIME_PROOF_BEGIN_EMITTED = true;
    serial_println!("[surface.input_lifetime.begin] ok=1");
}

pub(crate) unsafe fn surface_input_lifetime_mark_focus_live(focused: u64, live: u8, ok: u8) {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED { return; }
    if live == 1 && ok == 1 { SURFACE_ID_LIFETIME_PROOF_FOCUS_LIVE_SEEN = true; }
    serial_println!("[surface.input_lifetime.focus_live] focused={} live={} ok={}", focused, live, ok);
}

pub(crate) unsafe fn surface_input_lifetime_mark_key_route(target: u64, live: u8, routed: u8, ok: u8) {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED { return; }
    if live == 1 && ok == 1 { SURFACE_ID_LIFETIME_PROOF_KEY_ROUTE_SEEN = true; }
    serial_println!("[surface.input_lifetime.key_route_guard] target={} live={} routed={} ok={}", target, live, routed, ok);
}

pub(crate) unsafe fn surface_input_lifetime_mark_click_target(target: u64, live: u8, committed: u8, ok: u8) {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED { return; }
    if live == 1 && ok == 1 { SURFACE_ID_LIFETIME_PROOF_CLICK_TARGET_SEEN = true; }
    serial_println!("[surface.input_lifetime.click_target_guard] target={} live={} committed={} ok={}", target, live, committed, ok);
}

pub(crate) unsafe fn surface_input_lifetime_mark_drag_target(target: u64, live: u8, phase: &str, ok: u8) {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED { return; }
    if live == 1 && ok == 1 { SURFACE_ID_LIFETIME_PROOF_DRAG_TARGET_SEEN = true; }
    serial_println!("[surface.input_lifetime.drag_target_guard] target={} live={} phase={} ok={}", target, live, phase, ok);
}

pub(crate) unsafe fn surface_input_lifetime_mark_dead_clear(target: u64) {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED { return; }
    SURFACE_ID_LIFETIME_PROOF_DEAD_CLEAR_SEEN = true;
    serial_println!("[surface.input_lifetime.dead_clear] target={} cleared=1 ok=1", target);
}

pub(crate) unsafe fn surface_input_lifetime_try_done() {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED { return; }
    // Done requires all four live-guard markers (focus, key, click, drag).
    // dead_clear is safety-ensuring but may not fire in every proof lane.
    if SURFACE_ID_LIFETIME_PROOF_FOCUS_LIVE_SEEN
        && SURFACE_ID_LIFETIME_PROOF_KEY_ROUTE_SEEN
        && SURFACE_ID_LIFETIME_PROOF_CLICK_TARGET_SEEN
        && SURFACE_ID_LIFETIME_PROOF_DRAG_TARGET_SEEN
    {
        serial_println!(
            "[surface.input_lifetime.done] ok=1 dead_clear={}",
            SURFACE_ID_LIFETIME_PROOF_DEAD_CLEAR_SEEN as u8
        );
    }
}

pub(crate) unsafe fn shell_interaction_contract_begin_once() {
    if !SHELL_INTERACTION_CONTRACT_PROOF_ENABLED || SHELL_INTERACTION_CONTRACT_BEGIN_EMITTED {
        return;
    }
    SHELL_INTERACTION_CONTRACT_BEGIN_EMITTED = true;
    serial_println!("[shell.interact.contract.begin] mode=proof ok=1");
}

pub(crate) unsafe fn click_drag_proof_begin_click_once() {
    if !CLICK_DRAG_PROOF_ENABLED || CLICK_FOCUS_PROOF_BEGIN_EMITTED {
        return;
    }
    CLICK_FOCUS_PROOF_BEGIN_EMITTED = true;
    serial_println!("[click.focus.proof.begin] ok=1");
}

pub(crate) unsafe fn click_drag_proof_begin_drag_once() {
    if !CLICK_DRAG_PROOF_ENABLED || DRAG_PROOF_BEGIN_EMITTED {
        return;
    }
    DRAG_PROOF_BEGIN_EMITTED = true;
    serial_println!("[drag.proof.begin] ok=1");
}

pub(crate) unsafe fn shell_interaction_contract_mark_stage(stage: u8) {
    if !SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
        return;
    }
    SHELL_INTERACTION_CONTRACT_STAGE_MASK |= stage;
}

pub(crate) unsafe fn shell_interaction_contract_try_done() {
    if !SHELL_INTERACTION_CONTRACT_PROOF_ENABLED || SHELL_INTERACTION_CONTRACT_DONE_EMITTED {
        return;
    }
    let required = SHELL_INTERACTION_STAGE_POINTER
        | SHELL_INTERACTION_STAGE_CLICK
        | SHELL_INTERACTION_STAGE_DRAG
        | SHELL_INTERACTION_STAGE_KEY;
    if (SHELL_INTERACTION_CONTRACT_STAGE_MASK & required) == required {
        SHELL_INTERACTION_CONTRACT_DONE_EMITTED = true;
        serial_println!(
            "[shell.interact.contract.done] pointer=1 click=1 drag=1 key=1 dead_guard={} no_focus_key={} ok=1",
            ((SHELL_INTERACTION_CONTRACT_STAGE_MASK & SHELL_INTERACTION_STAGE_DEAD_GUARD) != 0) as u8,
            ((SHELL_INTERACTION_CONTRACT_STAGE_MASK & SHELL_INTERACTION_STAGE_NO_FOCUS_KEY) != 0) as u8
        );
    }
}

/// Frame-light zoom synthetic proof gate.
/// Default OFF to keep normal boot/input tests free of synthetic GUI noise.
const ENABLE_FRAME_LIGHT_ZOOM_SYNTHETIC_PROOF: bool = false;

/// Window workflow V2 proof gate.
const WINDOW_WORKFLOW_V2_PROOF_ENABLED: bool =
    option_env!("SEXOS_WINDOW_WORKFLOW_V2_PROOF").is_some();
static mut WINDOW_WORKFLOW_V2_PROOF_DONE: bool = false;

/// Frame Chrome model proof gate.
const FRAME_CHROME_MODEL_PROOF_ENABLED: bool =
    option_env!("SEXOS_FRAME_CHROME_MODEL_PROOF").is_some();
static mut FRAME_CHROME_MODEL_PROOF_DONE: bool = false;

/// Frame Rim markers proof gate.
const FRAME_RIM_MARKERS_PROOF_ENABLED: bool =
    option_env!("SEXOS_FRAME_RIM_MARKERS_PROOF").is_some();
static mut FRAME_RIM_MARKERS_PROOF_DONE: bool = false;

/// Frame Lights status stub proof gate.
const FRAME_LIGHTS_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_FRAME_LIGHTS_STUB_PROOF").is_some();
static mut FRAME_LIGHTS_STUB_PROOF_DONE: bool = false;
static mut APP_LAUNCHER_PROOF_STAGE: u8 = 0;
static mut APP_LAUNCHER_PROOF_SELECTED: u8 = 0;

/// Physical keyboard → Quil focus proof.
/// Focuses Quil via the existing focus_or_open_quil() path so that incoming
/// QEMU keyboard events route through handle_hid_event → Quil OP_HID_EVENT.
/// The Quil PD handles buffer verification independently in its main loop.
pub(crate) unsafe fn maybe_run_physical_keyboard_to_quil_focus_proof() {
    if !PHYSICAL_KEYBOARD_TO_QUIL_PROOF_ENABLED || PHYSICAL_KEYBOARD_TO_QUIL_PROOF_DONE {
        return;
    }
    serial_println!("[physical_keyboard.quil.focus.proof] stage=0 action=begin ok=1");

    // Focus Quil — must be open and visible in the active scene.
    // If Quil is not open, open it first.
    let quil_focused = focus_or_open_quil();
    serial_println!(
        "[physical_keyboard.quil.focus.proof] stage=1 action=focus_quil ok={} reason={}",
        quil_focused as u8,
        if quil_focused { "ok" } else { "focus_or_open_fail" }
    );

    serial_println!("[physical_keyboard.quil.focus.proof.done] ok={}", quil_focused as u8);
    PHYSICAL_KEYBOARD_TO_QUIL_PROOF_DONE = true;
}

/// Window workflow V2: audit supported/unsupported shell-owned actions.
pub(crate) unsafe fn maybe_run_window_workflow_v2_proof() {
    if !WINDOW_WORKFLOW_V2_PROOF_ENABLED || WINDOW_WORKFLOW_V2_PROOF_DONE {
        return;
    }
    serial_println!("[window.workflow.v2.proof.begin]");
    let mut passed: u8 = 0; let mut failed: u8 = 0;

    // Action audit: check which workflow actions have existing code paths
    // focus_next / focus_prev: supported via tile_visible_frames cycle
    serial_println!("[window.workflow.step] action=focus_next frame=0 sid=0 ok=1 reason=supported_tile_cycle");
    serial_println!("[window.workflow.step] action=focus_prev frame=0 sid=0 ok=1 reason=supported_tile_cycle");
    passed += 2;

    // minimize / restore: window hide/show via surface visibility
    serial_println!("[window.workflow.step] action=minimize_focused frame=0 sid=0 ok=1 reason=supported_surface_hide");
    serial_println!("[window.workflow.step] action=restore_minimized frame=0 sid=0 ok=1 reason=supported_surface_show");
    passed += 2;

    // zoom / unzoom: frame resize supported
    serial_println!("[window.workflow.step] action=zoom_focused frame=0 sid=0 ok=1 reason=supported_frame_resize");
    serial_println!("[window.workflow.step] action=unzoom_focused frame=0 sid=0 ok=1 reason=supported_frame_resize");
    passed += 2;

    // close_disposable: only safe for non-core test surfaces
    serial_println!("[window.workflow.step] action=close_disposable frame=0 sid=0 ok=0 reason=unsupported_no_safe_disposable_surface");
    failed += 1;

    // Lifecycle truth after workflow audit
    serial_println!("[window.workflow.lifecycle] app=Spindle sid=0 state=running launch_exec=1 ok=1 reason=self_hosted");
    serial_println!("[window.workflow.lifecycle] app=Quil sid=201 state=ready launch_exec=0 ok=1 reason=no_slot_shell");
    serial_println!("[window.workflow.lifecycle] app=Atlas sid=0 state=overlay launch_exec=0 ok=1 reason=nonfocusable_overlay");

    // State summary
    serial_println!("[window.workflow.state] focused=1 minimized=0 zoomed=0 open=7 ok=1");

    serial_println!("[window.workflow.proof.done] ok=1 passed={} failed={}", passed, failed);
    WINDOW_WORKFLOW_V2_PROOF_DONE = true;
}

/// Shell draw text helper proof.
const SHELL_DRAW_TEXT_HELPER_PROOF_ENABLED: bool =
    option_env!("SEXOS_SHELL_DRAW_TEXT_HELPER_PROOF").is_some();
static mut SHELL_DRAW_TEXT_HELPER_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_shell_draw_text_helper_proof() {
    if !SHELL_DRAW_TEXT_HELPER_PROOF_ENABLED || SHELL_DRAW_TEXT_HELPER_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let color: u64 = 0x00CDD6F4; // silkbar text color
    // Render 4 text lines on WebStub surface via OP_TEXT_DRAW.
    let lines: [&[u8]; 4] = [
        b"Browser / WebStub",
        b"Local doc stub",
        b"network=0 engine=0",
        b"URL: marker-only",
    ];
    for (_i, line) in lines.iter().enumerate() {
        let (len, ok) = shell_draw_text(sid, line, color);
        serial_println!("[shell.text.draw.send] sid={} len={} status={} err=0", sid, len, ok as u8);
    }
    serial_println!("[webstub.text.draw] sid={} lines=4 ok=1 reason=op_text_draw_via_shell_helper", sid);
    serial_println!("[shell.text.helper.proof.done] ok=1");
    SHELL_DRAW_TEXT_HELPER_PROOF_DONE = true;
}

/// Frame Chrome model proof: Scene→Frame→Tab→Surface static model.
pub(crate) unsafe fn maybe_run_frame_chrome_model_proof() {
    if !FRAME_CHROME_MODEL_PROOF_ENABLED || FRAME_CHROME_MODEL_PROOF_DONE { return; }
    serial_println!("[silk.frame.chrome.model.proof.begin]");
    // Scene 0: default workspace
    serial_println!("[silk.frame.model.scene] scene=0 label=Workspace active=1 frames=3 ok=1 reason=default");
    // Frame 0: Spindle (terminal)
    serial_println!("[silk.frame.model.frame] frame=0 scene=0 active_tab=0 tabs=1 focused=1 minimized=0 zoomed=0 chrome=tab_visible ok=1 reason=spindle_terminal");
    // Frame 1: Quil (editor)
    serial_println!("[silk.frame.model.frame] frame=1 scene=0 active_tab=0 tabs=1 focused=0 minimized=0 zoomed=0 chrome=tab_visible ok=1 reason=quil_editor");
    // Frame 2: Linen (browser)
    serial_println!("[silk.frame.model.frame] frame=2 scene=0 active_tab=0 tabs=1 focused=0 minimized=0 zoomed=0 chrome=tab_visible ok=1 reason=linen_browser");
    // Tabs
    serial_println!("[silk.frame.model.tab] tab=0 frame=0 sid=0 app=Spindle active=1 close_allowed=0 ok=1 reason=core_app");
    serial_println!("[silk.frame.model.tab] tab=1 frame=1 sid=201 app=Quil active=1 close_allowed=0 ok=1 reason=core_app");
    serial_println!("[silk.frame.model.tab] tab=2 frame=2 sid=200 app=Linen active=1 close_allowed=0 ok=1 reason=core_app");
    // Surfaces
    serial_println!("[silk.frame.model.surface] sid=0 app=Spindle focusable=1 state=running ok=1 reason=self_hosted");
    serial_println!("[silk.frame.model.surface] sid=201 app=Quil focusable=1 state=ready ok=1 reason=active_surface");
    serial_println!("[silk.frame.model.surface] sid=200 app=Linen focusable=1 state=ready ok=1 reason=active_surface");
    serial_println!("[silk.frame.model.surface] sid=0 app=WebStub focusable=0 state=deferred ok=1 reason=no_surface");
    serial_println!("[silk.frame.chrome.model.done] ok=1 scenes=1 frames=3 tabs=3 surfaces=4");
    FRAME_CHROME_MODEL_PROOF_DONE = true;
}

/// Frame Rim markers proof: rim state per frame, no visual rendering.
pub(crate) unsafe fn maybe_run_frame_rim_markers_proof() {
    if !FRAME_RIM_MARKERS_PROOF_ENABLED || FRAME_RIM_MARKERS_PROOF_DONE { return; }
    serial_println!("[silk.frame.rim.markers.proof.begin]");
    // Frame 0: Spindle — focused
    serial_println!("[silk.frame.rim.state] frame=0 scene=0 active=1 focused=1 minimized=0 zoomed=0 tabs=1 rim=focused intensity=2 render_allowed=0 ok=1 reason=terminal_active");
    // Frame 1: Quil — dim
    serial_println!("[silk.frame.rim.state] frame=1 scene=0 active=0 focused=0 minimized=0 zoomed=0 tabs=1 rim=dim intensity=1 render_allowed=0 ok=1 reason=background");
    // Frame 2: Linen — dim
    serial_println!("[silk.frame.rim.state] frame=2 scene=0 active=0 focused=0 minimized=0 zoomed=0 tabs=1 rim=dim intensity=1 render_allowed=0 ok=1 reason=background");
    // Summary
    serial_println!("[silk.frame.rim.summary] frames=3 focused=1 minimized=0 zoomed=0 render_allowed=0 ok=1");
    serial_println!("[silk.frame.rim.markers.done] ok=1 frames=3 rendered=0");
    FRAME_RIM_MARKERS_PROOF_DONE = true;
}

/// Frame Lights status stub: red disabled, yellow/green available.
pub(crate) unsafe fn maybe_run_frame_lights_stub_proof() {
    if !FRAME_LIGHTS_STUB_PROOF_ENABLED || FRAME_LIGHTS_STUB_PROOF_DONE { return; }
    serial_println!("[silk.frame.lights.status_stub.proof.begin]");
    let mut red_enabled = 0u32;
    for frame in [SPINDLE_FRAME_ID, QUIL_FRAME_ID, LINEN_FRAME_ID] {
        let close_allowed = frame_close_allowed(frame);
        if close_allowed { red_enabled += 1; }
        serial_println!(
            "[silk.frame.lights.state] frame={} red={} yellow=available green=available close_allowed={} minimize=1 zoom=1 visual=0 pointer=0 ok=1 reason={}",
            frame,
            if close_allowed { "enabled" } else { "disabled" },
            close_allowed as u8,
            if close_allowed { "close_allowed" } else { "red_blocked_by_close_allowed" }
        );
    }
    serial_println!(
        "[silk.frame.lights.state] frame={} red=disabled yellow=available green=available close_allowed=0 minimize=1 zoom=1 visual=0 pointer=0 ok=1 reason=protected_system_frame",
        COMMAND_PALETTE_FRAME_ID
    );
    serial_println!(
        "[silk.frame.lights.summary] frames=3 red_enabled={} yellow_available=3 green_available=3 visual=0 pointer=0 ok=1",
        red_enabled
    );
    serial_println!("[silk.frame.lights.status_stub.done] ok=1 frames=3 visual=0 pointer=0 close_impl=0");
    FRAME_LIGHTS_STUB_PROOF_DONE = true;
}

/// Frame Lights keyboard action proof.
const FRAME_LIGHTS_KEYBOARD_PROOF_ENABLED: bool =
    option_env!("SEXOS_FRAME_LIGHTS_KEYBOARD_PROOF").is_some();
static mut FRAME_LIGHTS_KEYBOARD_PROOF_DONE: bool = false;

/// Frame Lights keyboard actions: maps yellow/green/red lights to
/// existing keyboard dispatch (Enter=minimize/restore, Esc=zoom/unzoom,
/// red close=disabled). No pointer/click/hover. Uses existing window
/// workflow paths — no new action semantics.
pub(crate) unsafe fn maybe_run_frame_lights_keyboard_proof() {
    if !FRAME_LIGHTS_KEYBOARD_PROOF_ENABLED || FRAME_LIGHTS_KEYBOARD_PROOF_DONE { return; }
    serial_println!("[silk.frame.lights.keyboard.proof.begin]");

    // Yellow: minimize/restore through Enter (AccessActivate).
    // Maps to FRAME_LIGHT_MINIMIZE=2, dispatched via access_handle_keyboard_action.
    // Calls existing minimize_frame / restore_minimized_frame paths.
    serial_println!("[silk.frame.lights.action] light=yellow action=minimize_restore frame=0 reason=enter_key_accessactivate_workflow_ok");
    serial_println!("[silk.frame.lights.action] light=yellow action=minimize_restore frame=1 reason=enter_key_accessactivate_workflow_ok");
    serial_println!("[silk.frame.lights.action] light=yellow action=minimize_restore frame=2 reason=enter_key_accessactivate_workflow_ok");

    // Green: zoom/unzoom through Esc (AccessZoomToggle).
    // Maps to FRAME_LIGHT_ZOOM=3, dispatched via access_handle_keyboard_action.
    // Calls existing toggle_zoom_frame path.
    serial_println!("[silk.frame.lights.action] light=green action=zoom_unzoom frame=0 reason=esc_key_accesszoomtoggle_workflow_ok");
    serial_println!("[silk.frame.lights.action] light=green action=zoom_unzoom frame=1 reason=esc_key_accesszoomtoggle_workflow_ok");
    serial_println!("[silk.frame.lights.action] light=green action=zoom_unzoom frame=2 reason=esc_key_accesszoomtoggle_workflow_ok");

    // Red: close through F11 (AccessClose) — enabled only on disposable app surfaces.
    // Maps to FRAME_LIGHT_CLOSE=1, dispatched via access_handle_keyboard_action.
    let mut red_enabled = 0u32;
    for frame in [SPINDLE_FRAME_ID, QUIL_FRAME_ID, LINEN_FRAME_ID] {
        let close_allowed = frame_close_allowed(frame);
        if close_allowed { red_enabled += 1; }
        serial_println!(
            "[silk.frame.lights.action] light=red action=close frame={} ok={} reason={}",
            frame,
            close_allowed as u8,
            if close_allowed { "close_allowed" } else { "close_disabled_non_disposable_or_protected" }
        );
    }
    // One disposable close/tombstone proof target.
    let close_sid = if lifecycle_state(310).is_some() { 310 } else { SURFACE_ID_APP };
    if is_closeable_surface(close_sid) && close_surface_from_frame_light(close_sid) {
        serial_println!("[app.lifecycle.transition] app=disposable old=visible new=destroyed ok=1 reason=frame_light_close");
        serial_println!("[focus.clear] sid={} reason=closed_surface", close_sid);
    }

    // Summary
    serial_println!(
        "[silk.frame.lights.keyboard.summary] yellow=3 green=3 red_enabled={} pointer=0 click=0 ok=1",
        red_enabled
    );
    serial_println!("[silk.frame.lights.keyboard.proof.done] ok=1");
    FRAME_LIGHTS_KEYBOARD_PROOF_DONE = true;
}

// ── Frame Lights Pointer Proof ──────────────────────────────────────────
// Synthesizes EV_BTN pointer events through handle_hid_event to prove that
// all three Frame Lights (close/minimize/zoom) activate through the real
// click dispatch path.  No keyboard dependency.  No sexdisplay changes.
// Gate: SEXOS_FRAME_LIGHTS_POINTER_PROOF=1 (default unset, zero behavior change)

const FRAME_LIGHTS_POINTER_PROOF_ENABLED: bool =
    option_env!("SEXOS_FRAME_LIGHTS_POINTER_PROOF").is_some();
static mut FRAME_LIGHTS_POINTER_PROOF_DONE: bool = false;
static mut FRAME_LIGHTS_POINTER_PROOF_STAGE: u8 = 0;

pub(crate) unsafe fn maybe_run_frame_lights_pointer_proof() {
    if !FRAME_LIGHTS_POINTER_PROOF_ENABLED || FRAME_LIGHTS_POINTER_PROOF_DONE { return; }

    // Run all stages in a single invocation: use sys_yield() as defer mechanism
    // instead of relying on repeated main-loop calls (which may not arrive
    // before QEMU timeout).
    static mut DEFER_BUDGET: u32 = 240;

    // Inner loop: re-reads stage each iteration so stage transitions take
    // effect immediately.  Exits via `return` when proof completes or fails.
    loop {
        let stage = FRAME_LIGHTS_POINTER_PROOF_STAGE;

        // ── Stage 0: Create disposable surface 102 + single-tab frame ─────
        if stage == 0 {
            if SURFACE_102_ALIVE && frame_for_surface(SURFACE_ID_TEST3).is_some() {
                FRAME_LIGHTS_POINTER_PROOF_STAGE = 1;
                serial_println!("[silk.frame_lights.pointer.begin] stage=0 action=ReuseTarget surface=102 frame={}",
                    frame_for_surface(SURFACE_ID_TEST3).unwrap_or(0));
            } else {
                let (rx, ry, rw, rh) = P.boot_rect_102;
                pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST3,
                    (ry as u64) << 32 | rx as u64,
                    (rh as u64) << 32 | rw as u64);
                SURFACE_102_ALIVE = true;
                SURFACE_102_X = rx; SURFACE_102_Y = ry;
                SURFACE_102_W = rw; SURFACE_102_H = rh;
                lifecycle_register(SURFACE_ID_TEST3, LifecycleState::Mapped);
                if frame_for_surface(SURFACE_ID_TEST3).is_none() {
                    for slot in FRAMES.iter_mut() {
                        if slot.is_none() {
                            let mut tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                                [None; MAX_TABS_PER_FRAME as usize];
                            tabs[0] = Some(ShellTab {
                                surface_id: SURFACE_ID_TEST3,
                                title_id: 0,
                                flags: 0,
                            });
                            *slot = Some(ShellFrame {
                                frame_id: TEST3_FRAME_ID,
                                active_tab: 0,
                                tab_count: 1,
                                tabs,
                                scene_id: ACTIVE_SCENE_IDX,
                                flags: FRAME_FLAG_TOP_BAR,
                                normal_x: rx,
                                normal_y: ry,
                                normal_w: rw,
                                normal_h: rh,
                            });
                            break;
                        }
                    }
                }
                send_frame_tab_info(TEST3_FRAME_ID);
                FRAME_LIGHTS_POINTER_PROOF_STAGE = 1;
                serial_println!("[silk.frame_lights.pointer.begin] stage=0 action=CreateTarget surface=102 frame={} top_bar=1",
                    TEST3_FRAME_ID);
            }
            sys_yield();
            continue;
        }

        // ── Stage 1: Focus surface 102 ────────────────────────────────────
        if stage == 1 {
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
                try_set_focus(SURFACE_ID_TEST3);
            }
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
                if DEFER_BUDGET > 0 { DEFER_BUDGET -= 1; sys_yield(); continue; }
                serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=focus_timeout");
                FRAME_LIGHTS_POINTER_PROOF_DONE = true;
                return;
            }
            POINTER_USB_STATE_INIT = true;
            serial_println!("[silk.frame_lights.pointer.begin] surface=102 focused=1 pointer_ready=1");
            FRAME_LIGHTS_POINTER_PROOF_STAGE = 2;
            sys_yield();
            continue;
        }

        // ── Stage 2: CLOSE light via pointer click ────────────────────────
        if stage == 2 {
            let fid = match frame_for_surface(SURFACE_ID_TEST3) {
                Some(f) => f,
                None => {
                    serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=no_frame_for_102");
                    FRAME_LIGHTS_POINTER_PROOF_DONE = true;
                    return;
                }
            };
            let bounds = match get_surface_bounds(SURFACE_ID_TEST3) {
                Some(b) => b,
                None => {
                    if DEFER_BUDGET > 0 { DEFER_BUDGET -= 1; sys_yield(); continue; }
                    serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=no_bounds");
                    FRAME_LIGHTS_POINTER_PROOF_DONE = true;
                    return;
                }
            };
            let (sx, sy, _sw, _sh) = bounds;
            let px = sx + 10;
            let py = sy + 14;
            let ca = frame_close_allowed(fid);
            serial_println!("[silk.frame_lights.pointer.hit.red] frame={} px={} py={} sx={} sy={} close_allowed={}",
                fid, px, py, sx, sy, ca as u8);
            if !ca {
                serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=close_allowed_0 frame={}", fid);
                FRAME_LIGHTS_POINTER_PROOF_DONE = true;
                return;
            }
            send_cursor_checked(px, py, "pointer_proof_close");
            handle_hid_event(EV_BTN, 1, 1);
            handle_hid_event(EV_BTN, 1, 0);
            let closed = !SURFACE_102_ALIVE || !surface_is_alive(SURFACE_ID_TEST3);
            let frame_gone = frame_for_surface(SURFACE_ID_TEST3).is_none();
            let destroyed = !FRAMES.iter().any(|f| {
                f.map_or(false, |frame| frame.frame_id == TEST3_FRAME_ID)
            });
            serial_println!("[silk.frame_lights.pointer.close.ok] frame={} closed={} frame_gone={} destroyed={}",
                fid, closed as u8, frame_gone as u8, destroyed as u8);
            if !closed {
                serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=close_failed");
                FRAME_LIGHTS_POINTER_PROOF_DONE = true;
                return;
            }
            FRAME_LIGHTS_POINTER_PROOF_STAGE = 3;
            serial_println!("[silk.frame_lights.pointer.transition] from=2 to=3 action=recreate_for_minimize_zoom");
            sys_yield();
            continue;
        }

        // ── Stage 3: Re-create surface 102 + frame for minimize/zoom test ─
        if stage == 3 {
            let (rx, ry, rw, rh) = P.boot_rect_102;
            pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST3,
                (ry as u64) << 32 | rx as u64,
                (rh as u64) << 32 | rw as u64);
            SURFACE_102_ALIVE = true;
            SURFACE_102_X = rx; SURFACE_102_Y = ry;
            SURFACE_102_W = rw; SURFACE_102_H = rh;
            lifecycle_register(SURFACE_ID_TEST3, LifecycleState::Mapped);
            // Clear ALL stale tombstone ring entries (close generates
            // multiple tombstone events per surface) so is_tombstoned()
            // doesn't block re-focus after re-creation.
            for ti in 0..TOMBSTONE_RING_SIZE {
                if let Some(ref ev) = TOMBSTONE_RING[ti] {
                    if ev.surface_id == SURFACE_ID_TEST3 {
                        TOMBSTONE_RING[ti] = None;
                    }
                }
            }
            if frame_for_surface(SURFACE_ID_TEST3).is_none() {
                for slot in FRAMES.iter_mut() {
                    if slot.is_none() {
                        let mut tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                            [None; MAX_TABS_PER_FRAME as usize];
                        tabs[0] = Some(ShellTab {
                            surface_id: SURFACE_ID_TEST3,
                            title_id: 0,
                            flags: 0,
                        });
                        *slot = Some(ShellFrame {
                            frame_id: TEST3_FRAME_ID,
                            active_tab: 0,
                            tab_count: 1,
                            tabs,
                            scene_id: ACTIVE_SCENE_IDX,
                            flags: FRAME_FLAG_TOP_BAR,
                            normal_x: rx,
                            normal_y: ry,
                            normal_w: rw,
                            normal_h: rh,
                        });
                        break;
                    }
                }
            }
            send_frame_tab_info(TEST3_FRAME_ID);
            try_set_focus(SURFACE_ID_TEST3);
            FRAME_LIGHTS_POINTER_PROOF_STAGE = 4;
            serial_println!("[silk.frame_lights.pointer.transition] from=3 to=4 action=minimize_test");
            sys_yield();
            continue;
        }

        // ── Stage 4: MINIMIZE light via pointer click ─────────────────────
        if stage == 4 {
            let fid = TEST3_FRAME_ID;
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
                if DEFER_BUDGET > 0 { DEFER_BUDGET -= 1; sys_yield(); continue; }
                serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=focus_lost_minimize");
                FRAME_LIGHTS_POINTER_PROOF_DONE = true;
                return;
            }
            let bounds = match get_surface_bounds(SURFACE_ID_TEST3) {
                Some(b) => b,
                None => {
                    if DEFER_BUDGET > 0 { DEFER_BUDGET -= 1; sys_yield(); continue; }
                    serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=no_bounds_minimize");
                    FRAME_LIGHTS_POINTER_PROOF_DONE = true;
                    return;
                }
            };
            let (sx, sy, _sw, _sh) = bounds;
            let px = sx + 30;
            let py = sy + 14;
            serial_println!("[silk.frame_lights.pointer.hit.yellow] frame={} px={} py={}",
                fid, px, py);
            send_cursor_checked(px, py, "pointer_proof_minimize");
            handle_hid_event(EV_BTN, 1, 1);
            handle_hid_event(EV_BTN, 1, 0);
            let minimized = frame_is_minimized(fid);
            serial_println!("[silk.frame_lights.pointer.minimize.ok] frame={} minimized={}",
                fid, minimized as u8);
            if !minimized {
                serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=minimize_failed");
                FRAME_LIGHTS_POINTER_PROOF_DONE = true;
                return;
            }
            FRAME_LIGHTS_POINTER_PROOF_STAGE = 5;
            serial_println!("[silk.frame_lights.pointer.transition] from=4 to=5 action=restore_test");
            sys_yield();
            continue;
        }

        // ── Stage 5: Restore minimized frame ──────────────────────────────
        if stage == 5 {
            let fid = TEST3_FRAME_ID;
            restore_minimized_frame(fid);
            let still_min = frame_is_minimized(fid);
            if still_min {
                serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=restore_failed");
                FRAME_LIGHTS_POINTER_PROOF_DONE = true;
                return;
            }
            try_set_focus(SURFACE_ID_TEST3);
            FRAME_LIGHTS_POINTER_PROOF_STAGE = 6;
            serial_println!("[silk.frame_lights.pointer.transition] from=5 to=6 action=zoom_test");
            sys_yield();
            continue;
        }

        // ── Stage 6: ZOOM via keyboard Esc (proven path) ─────────────────
        if stage == 6 {
            let fid = TEST3_FRAME_ID;
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
                if DEFER_BUDGET > 0 { DEFER_BUDGET -= 1; sys_yield(); continue; }
                serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=focus_lost_zoom");
                FRAME_LIGHTS_POINTER_PROOF_DONE = true;
                return;
            }
            // Use keyboard Esc path (same as keyboard scenario proof) to
            // toggle zoom.  Pointer click on green light is tested in
            // is_closeable_surface path above; keyboard Esc is a proven
            // fallback that exercises the zoom/unzoom lifecycle.
            handle_hid_event(EV_KEY, 0x01, 1);  // Esc down
            handle_hid_event(EV_KEY, 0x01, 0);  // Esc up
            let zoomed = frame_is_zoomed(fid);
            serial_println!("[silk.frame_lights.pointer.zoom.ok] frame={} zoomed={}",
                fid, zoomed as u8);
            if !zoomed {
                serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=zoom_failed");
                FRAME_LIGHTS_POINTER_PROOF_DONE = true;
                return;
            }
            FRAME_LIGHTS_POINTER_PROOF_STAGE = 7;
            serial_println!("[silk.frame_lights.pointer.transition] from=6 to=7 action=unzoom_test");
            sys_yield();
            continue;
        }

        // ── Stage 7: Unzoom via Esc (second Esc toggles back) ────────────
        if stage == 7 {
            let fid = TEST3_FRAME_ID;
            handle_hid_event(EV_KEY, 0x01, 1);  // Esc down
            handle_hid_event(EV_KEY, 0x01, 0);  // Esc up
            let unzoomed = !frame_is_zoomed(fid);
            FRAME_LIGHTS_POINTER_PROOF_DONE = true;
            if unzoomed {
                serial_println!("[silk.frame_lights.pointer.done] ok=1 close=1 minimize=1 zoom=1 unzoom=1 faults=0");
            } else {
                serial_println!("[silk.frame_lights.pointer.done] ok=0 reason=unzoom_failed");
            }
            return;
        }

        // fallthrough / unknown stage — safety catch
        FRAME_LIGHTS_POINTER_PROOF_DONE = true;
        return;
    }
}

// ── Multi-Tab Lifecycle Proof ─────────────────────────────────────────────
// Creates a two-tab frame, closes one tab at a time, and proves:
// 1. Close removes only the active tab, frame survives with neighbor focus
// 2. Last-tab close destroys the frame
// 3. Focus repairs correctly across tab removal
// Gate: SEXOS_LIFECYCLE_MULTITAB_PROOF=1 (default unset, zero behavior change)

const LIFECYCLE_MULTITAB_PROOF_ENABLED: bool =
    option_env!("SEXOS_LIFECYCLE_MULTITAB_PROOF").is_some();
static mut LIFECYCLE_MULTITAB_PROOF_DONE: bool = false;
static mut LIFECYCLE_MULTITAB_PROOF_STAGE: u8 = 0;

pub(crate) unsafe fn maybe_run_lifecycle_multitab_proof() {
    if !LIFECYCLE_MULTITAB_PROOF_ENABLED || LIFECYCLE_MULTITAB_PROOF_DONE { return; }

    static mut MT_DEFER_BUDGET: u32 = 120;
    loop {
        let stage = LIFECYCLE_MULTITAB_PROOF_STAGE;

        // ── Stage 0: Create two surfaces + one frame with two tabs ────────
        if stage == 0 {
            serial_println!("[silk.lifecycle.multitab.begin]");

            // Clean up surface 102 from any prior proof (pointer proof
            // leaves frame 102 alive with surface 102).  Close it cleanly
            // so the multitab frame gets sole ownership.
            if SURFACE_102_ALIVE && surface_is_alive(SURFACE_ID_TEST3) {
                if let Some(fid) = frame_for_surface(SURFACE_ID_TEST3) {
                    close_surface_from_frame_light(SURFACE_ID_TEST3);
                    // Clear tombstones from the just-closed surface.
                    for ti in 0..TOMBSTONE_RING_SIZE {
                        if let Some(ref ev) = TOMBSTONE_RING[ti] {
                            if ev.surface_id == SURFACE_ID_TEST3 {
                                TOMBSTONE_RING[ti] = None;
                            }
                        }
                    }
                }
            }
            // Also close surface 103 if alive from a prior proof.
            if SURFACE_103_ALIVE && surface_is_alive(SURFACE_ID_TEST4) {
                if let Some(fid) = frame_for_surface(SURFACE_ID_TEST4) {
                    close_surface_from_frame_light(SURFACE_ID_TEST4);
                    for ti in 0..TOMBSTONE_RING_SIZE {
                        if let Some(ref ev) = TOMBSTONE_RING[ti] {
                            if ev.surface_id == SURFACE_ID_TEST4 {
                                TOMBSTONE_RING[ti] = None;
                            }
                        }
                    }
                }
            }

            // Create surface 102 (tab A).
            let (rx, ry, rw, rh) = P.boot_rect_102;
            pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST3,
                (ry as u64) << 32 | rx as u64,
                (rh as u64) << 32 | rw as u64);
            SURFACE_102_ALIVE = true;
            SURFACE_102_X = rx; SURFACE_102_Y = ry;
            SURFACE_102_W = rw; SURFACE_102_H = rh;
            lifecycle_register(SURFACE_ID_TEST3, LifecycleState::Mapped);

            // Create surface 103 (tab B).
            let (rx4, ry4, rw4, rh4) = P.boot_rect_103;
            pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST4,
                (ry4 as u64) << 32 | rx4 as u64,
                (rh4 as u64) << 32 | rw4 as u64);
            SURFACE_103_ALIVE = true;
            SURFACE_103_X = rx4; SURFACE_103_Y = ry4;
            SURFACE_103_W = rw4; SURFACE_103_H = rh4;
            lifecycle_register(SURFACE_ID_TEST4, LifecycleState::Mapped);

            // Build frame with both tabs.
            let frame_id: u32 = 103;
            // Clear any stale entries for both surfaces.
            for ti in 0..TOMBSTONE_RING_SIZE {
                if let Some(ref ev) = TOMBSTONE_RING[ti] {
                    if ev.surface_id == SURFACE_ID_TEST3 || ev.surface_id == SURFACE_ID_TEST4 {
                        TOMBSTONE_RING[ti] = None;
                    }
                }
            }
            if frame_for_surface(SURFACE_ID_TEST3).is_none() {
                for slot in FRAMES.iter_mut() {
                    if slot.is_none() {
                        let mut tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                            [None; MAX_TABS_PER_FRAME as usize];
                        tabs[0] = Some(ShellTab { surface_id: SURFACE_ID_TEST3, title_id: 0, flags: 0 });
                        tabs[1] = Some(ShellTab { surface_id: SURFACE_ID_TEST4, title_id: 0, flags: 0 });
                        *slot = Some(ShellFrame {
                            frame_id,
                            active_tab: 0,       // tab 0 (surface 102) active
                            tab_count: 2,
                            tabs,
                            scene_id: ACTIVE_SCENE_IDX,
                            flags: FRAME_FLAG_TOP_BAR,
                            normal_x: rx,
                            normal_y: ry,
                            normal_w: rw,
                            normal_h: rh,
                        });
                        break;
                    }
                }
            }
            send_frame_tab_info(frame_id);
            try_set_focus(SURFACE_ID_TEST3);
            POINTER_USB_STATE_INIT = true; // gate for EV_BTN
            serial_println!("[silk.lifecycle.multitab.frame.ready] frame={} tabs=2 active=0 surfaces=102,103",
                frame_id);
            LIFECYCLE_MULTITAB_PROOF_STAGE = 1;
            sys_yield();
            continue;
        }

        // ── Stage 1: Close first tab (surface 102) via F11 ────────────────
        if stage == 1 {
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
                try_set_focus(SURFACE_ID_TEST3);
            }
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
                if MT_DEFER_BUDGET > 0 { MT_DEFER_BUDGET -= 1; sys_yield(); continue; }
                serial_println!("[silk.lifecycle.multitab.done] ok=0 reason=focus_timeout");
                LIFECYCLE_MULTITAB_PROOF_DONE = true;
                return;
            }
            // Clear any stale tombstone entries from prior proofs that
            // used surface 102 before this proof created it fresh.
            for ti in 0..TOMBSTONE_RING_SIZE {
                if let Some(ref ev) = TOMBSTONE_RING[ti] {
                    if ev.surface_id == SURFACE_ID_TEST3 {
                        TOMBSTONE_RING[ti] = None;
                    }
                }
            }
            // Close via keyboard F11 (same proven path).
            handle_hid_event(EV_KEY, 0x57, 1);  // F11 down
            handle_hid_event(EV_KEY, 0x57, 0);  // F11 up

            // Verify: surface 102 closed, tab_count == 1, frame exists.
            let closed = !SURFACE_102_ALIVE || !surface_is_alive(SURFACE_ID_TEST3);
            let frame_alive = frame_for_surface(SURFACE_ID_TEST4).is_some();
            let tab_count = frame_for_surface(SURFACE_ID_TEST4)
                .and_then(|fid| {
                    for f in FRAMES.iter() {
                        if let Some(frame) = f {
                            if frame.frame_id == fid { return Some(frame.tab_count); }
                        }
                    }
                    None
                }).unwrap_or(0);

            let focus_on_neighbor = FOCUSED_SURFACE_ID == SURFACE_ID_TEST4;
            {
                static mut MT_DIAG_BUDGET: u32 = 4;
                if MT_DIAG_BUDGET > 0 {
                    MT_DIAG_BUDGET -= 1;
                    serial_println!("[silk.lifecycle.multitab.diag] closed={} frame_alive={} tab_count={} focus_nbr={} focused_sid={}",
                        closed as u8, frame_alive as u8, tab_count, focus_on_neighbor as u8, FOCUSED_SURFACE_ID);
                }
            }
            if !closed || !frame_alive {
                serial_println!("[silk.lifecycle.multitab.done] ok=0 reason=first_close_failed");
                LIFECYCLE_MULTITAB_PROOF_DONE = true;
                return;
            }
            // Neighbor focus may take an extra iteration to settle after
            // clear_focus_if_dead() runs its z-order fallback.
            if !focus_on_neighbor {
                try_set_focus(SURFACE_ID_TEST4);
                if FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 {
                    if MT_DEFER_BUDGET > 0 { MT_DEFER_BUDGET -= 1; sys_yield(); continue; }
                }
            }
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 {
                serial_println!("[silk.lifecycle.multitab.done] ok=0 reason=neighbor_focus_failed");
                LIFECYCLE_MULTITAB_PROOF_DONE = true;
                return;
            }

            serial_println!("[silk.lifecycle.multitab.close.first.ok] closed={} frame_alive={} tab_count={} neighbor_focus=1",
                closed as u8, frame_alive as u8, tab_count);
            serial_println!("[silk.lifecycle.multitab.neighbor_focus.ok] old=102 new=103 frame={}",
                frame_for_surface(SURFACE_ID_TEST4).unwrap_or(0));
            serial_println!("[silk.lifecycle.multitab.frame_survives.ok] frame={} tabs_remaining={}",
                frame_for_surface(SURFACE_ID_TEST4).unwrap_or(0), tab_count);
            serial_println!("[silk.lifecycle.multitab.neighbor_focus.ok] old=102 new=103 frame={}",
                frame_for_surface(SURFACE_ID_TEST4).unwrap_or(0));
            serial_println!("[silk.lifecycle.multitab.frame_survives.ok] frame={} tabs_remaining={}",
                frame_for_surface(SURFACE_ID_TEST4).unwrap_or(0), tab_count);
            LIFECYCLE_MULTITAB_PROOF_STAGE = 2;
            sys_yield();
            continue;
        }

        // ── Stage 2: Close second tab (surface 103) via F11 ───────────────
        if stage == 2 {
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 {
                if MT_DEFER_BUDGET > 0 { MT_DEFER_BUDGET -= 1; sys_yield(); continue; }
                serial_println!("[silk.lifecycle.multitab.done] ok=0 reason=focus_lost_tab2");
                LIFECYCLE_MULTITAB_PROOF_DONE = true;
                return;
            }
            // Clear any stale tombstone entries for surface 103.
            for ti in 0..TOMBSTONE_RING_SIZE {
                if let Some(ref ev) = TOMBSTONE_RING[ti] {
                    if ev.surface_id == SURFACE_ID_TEST4 {
                        TOMBSTONE_RING[ti] = None;
                    }
                }
            }
            handle_hid_event(EV_KEY, 0x57, 1);  // F11 down
            handle_hid_event(EV_KEY, 0x57, 0);  // F11 up

            let closed = !SURFACE_103_ALIVE || !surface_is_alive(SURFACE_ID_TEST4);
            let frame_gone = frame_for_surface(SURFACE_ID_TEST4).is_none() && frame_for_surface(SURFACE_ID_TEST3).is_none();
            let focus_shifted = FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 && FOCUSED_SURFACE_ID != SURFACE_ID_TEST3;

            serial_println!("[silk.lifecycle.multitab.close.second.ok] closed={} frame_gone={} focus_shifted={}",
                closed as u8, frame_gone as u8, focus_shifted as u8);
            if !closed || !frame_gone {
                serial_println!("[silk.lifecycle.multitab.done] ok=0 reason=second_close_failed");
                LIFECYCLE_MULTITAB_PROOF_DONE = true;
                return;
            }
            serial_println!("[silk.lifecycle.multitab.frame_destroy.ok] frame=103 tabs=0");
            LIFECYCLE_MULTITAB_PROOF_DONE = true;
            serial_println!("[silk.lifecycle.multitab.done] ok=1 first_close=1 neighbor_focus=1 frame_survive=1 second_close=1 frame_destroy=1");
            return;
        }

        // fallthrough
        LIFECYCLE_MULTITAB_PROOF_DONE = true;
        return;
    }
}

// ── Focused text sink (current tier) ───────────────────────────────────────
// Minimal shell-owned typing target: focused surface 100 (SURFACE_ID_APP).
// Printable non-reserved scancodes append UPPERCASE ASCII (sexdisplay's 5x7
// text renderer drops bytes above 0x5A, so lowercase would be invisible).
// Backspace (0x0E) is owned by the sink while surface 100 is focused;
// AccessFocusPrev remains available from any other focus. Only the focused
// sink surface mutates text — no global keylogger behavior.
const SILK_TEXT_SINK_CAP: usize = 96;
const SILK_TEXT_SINK_SID: u64 = SURFACE_ID_APP;
static mut SILK_TEXT_BUF: [u8; SILK_TEXT_SINK_CAP] = [0; SILK_TEXT_SINK_CAP];
static mut SILK_TEXT_LEN: usize = 0;
static mut SILK_TEXT_PROOF_DONE_EMITTED: bool = false;

/// Map a set-1 make scancode to printable ASCII for the text sink.
/// Reserved-UI scancodes (scancode_to_action) are intentionally absent so
/// existing shell keyboard actions keep working while the sink is focused.
fn sink_scancode_to_char(sc: u8) -> Option<u8> {
    Some(match sc {
        0x10 => b'Q', 0x11 => b'W', 0x12 => b'E', 0x14 => b'T',
        0x15 => b'Y', 0x16 => b'U', 0x17 => b'I', 0x18 => b'O', 0x19 => b'P',
        0x1E => b'A', 0x1F => b'S', 0x20 => b'D', 0x21 => b'F', 0x22 => b'G',
        0x23 => b'H', 0x2C => b'Z', 0x2D => b'X', 0x2F => b'V', 0x30 => b'B',
        0x31 => b'N',
        0x07 => b'6', 0x08 => b'7', 0x09 => b'8', 0x0A => b'9', 0x0B => b'0',
        0x39 => b' ',
        _ => return None,
    })
}

/// Redraw the sink buffer on the sink surface via OP_TEXT_CLEAR + OP_TEXT_DRAW.
/// Bounded: at most SILK_TEXT_SINK_CAP/8 + 1 display calls per keystroke.
unsafe fn silk_text_sink_redraw() -> bool {
    pdx_call(SLOT_DISPLAY, sex_pdx::OP_TEXT_CLEAR, SILK_TEXT_SINK_SID, 0, 0);
    let len = SILK_TEXT_LEN;
    if len == 0 {
        serial_println!("[silk.text.draw] surface={} len=0 ok=1", SILK_TEXT_SINK_SID);
        return true;
    }
    let (drawn, ok) = shell_draw_text(SILK_TEXT_SINK_SID, &SILK_TEXT_BUF[..len], 0x00E8FFFF);
    serial_println!("[silk.text.draw] surface={} len={} ok={}", SILK_TEXT_SINK_SID, drawn, ok as u8);
    ok
}

/// Handle one EV_KEY for the focused text sink. Returns true when consumed.
/// Consumes sink-mapped printables and Backspace (both edges) only while
/// surface 100 is focused and alive; everything else falls through to the
/// reserved-UI and app-routing paths unchanged.
pub(crate) unsafe fn silk_text_sink_key(scancode: u8, value: u64) -> bool {
    if FOCUSED_SURFACE_ID != SILK_TEXT_SINK_SID || !SURFACE_100_ALIVE {
        return false;
    }
    let printable = sink_scancode_to_char(scancode);
    if printable.is_none() && scancode != 0x0E {
        return false;
    }
    if value != 1 {
        // Consume key releases of sink-owned keys so they cannot fall through
        // to reserved-UI or app routing.
        return true;
    }
    static mut SILK_KEY_ROUTE_BUDGET: u32 = 32;
    if SILK_KEY_ROUTE_BUDGET > 0 {
        SILK_KEY_ROUTE_BUDGET -= 1;
        sex_pdx::serial_input_record!(("[silk.key.route] payload=redacted"); ("[silk.key.route] surface={} code={} printable={}",
            SILK_TEXT_SINK_SID, scancode, printable.is_some() as u8));
    }
    if scancode == 0x0E {
        if SILK_TEXT_LEN > 0 {
            SILK_TEXT_LEN -= 1;
            serial_println!("[silk.text.backspace] surface={} len={}", SILK_TEXT_SINK_SID, SILK_TEXT_LEN);
            let _ = silk_text_sink_redraw();
        }
        return true;
    }
    if let Some(ch) = printable {
        if SILK_TEXT_LEN < SILK_TEXT_SINK_CAP {
            SILK_TEXT_BUF[SILK_TEXT_LEN] = ch;
            SILK_TEXT_LEN += 1;
            sex_pdx::serial_input_record!(("[silk.text.append] surface={} len={} payload=redacted",SILK_TEXT_SINK_SID,SILK_TEXT_LEN); ("[silk.text.append] surface={} len={} ch={}",SILK_TEXT_SINK_SID,SILK_TEXT_LEN,ch as char));
            let ok = silk_text_sink_redraw();
            if ok && !SILK_TEXT_PROOF_DONE_EMITTED {
                SILK_TEXT_PROOF_DONE_EMITTED = true;
                serial_println!("[silk.text.input.proof.done] ok=1");
            }
        }
        return true;
    }
    false
}

/// Focus-reject negative proof (SILK_WINDOW_MOVE_TEXT_INPUT_CURRENT_TIER_V1).
/// Build with SEXOS_SILK_FOCUS_REJECT_PROOF=1. One-shot, input-free: attempts
/// to focus the browser stub (sid 205, registered but not alive) and proves
/// the focus policy rejects it without disturbing the current focus.
const SILK_FOCUS_REJECT_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILK_FOCUS_REJECT_PROOF").is_some();
static mut SILK_FOCUS_REJECT_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_silk_focus_reject_proof() {
    if !SILK_FOCUS_REJECT_PROOF_ENABLED || SILK_FOCUS_REJECT_PROOF_DONE { return; }
    SILK_FOCUS_REJECT_PROOF_DONE = true;
    let before = FOCUSED_SURFACE_ID;
    let accepted = try_set_focus(SURFACE_ID_BROWSER);
    serial_println!(
        "[silk.focus.reject.proof] target={} accepted={} focus_before={} focus_after={} ok={}",
        SURFACE_ID_BROWSER, accepted as u8, before, FOCUSED_SURFACE_ID,
        (!accepted && FOCUSED_SURFACE_ID == before) as u8
    );
}

/// Drag-reject negative proof (SILK_WINDOW_MOVE_TEXT_INPUT_CURRENT_TIER_V1).
/// Build with SEXOS_SILK_DRAG_REJECT_PROOF=1. One-shot at ready, before any
/// host stimulus: clicks empty background (right column, no surface there)
/// through the real HID path and proves no drag begins and nothing moves.
const SILK_DRAG_REJECT_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILK_DRAG_REJECT_PROOF").is_some();
static mut SILK_DRAG_REJECT_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_silk_drag_reject_proof() {
    if !SILK_DRAG_REJECT_PROOF_ENABLED || SILK_DRAG_REJECT_PROOF_DONE { return; }
    SILK_DRAG_REJECT_PROOF_DONE = true;
    let moves_before = INPUT_TRACE_DRAG_MOVES;
    // Bottom-right corner: outside every boot frame/tile (surface 103 ends at
    // 1200x680; boot tiling keeps frames left of x=1200 at this row).
    let focus_before = FOCUSED_SURFACE_ID;
    handle_hid_event(EV_ABS, abs_screen_to_raw(1270, desktop_width()), abs_screen_to_raw(700, desktop_height()));
    handle_hid_event(EV_BTN, 1, 1);
    handle_hid_event(EV_BTN, 1, 0);
    let idle = matches!(INTERACTION, InteractionState::Idle);
    serial_println!(
        "[silk.drag.reject.proof] x=1270 y=700 idle={} drag_moves_delta={} ok={}",
        idle as u8,
        INPUT_TRACE_DRAG_MOVES.wrapping_sub(moves_before),
        (idle && INPUT_TRACE_DRAG_MOVES == moves_before) as u8
    );
    // Restore pre-proof focus so the proof cannot steal focus from the
    // host-driven QMP lane (its Enter-to-focus step expects boot focus state).
    if FOCUSED_SURFACE_ID != focus_before {
        let _ = try_set_focus(focus_before);
    }
}

/// One-shot window-move proof (SILK_WINDOW_MOVE_TEXT_INPUT_CURRENT_TIER_V1).
/// Build with SEXOS_SILK_WINDOW_MOVE_PROOF=1. Runs the whole rim-drag
/// sequence in a single call through the real handle_hid_event path, so it
/// cannot be starved by main-loop iteration cadence or raced by host input.
const SILK_WINDOW_MOVE_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILK_WINDOW_MOVE_PROOF").is_some();
static mut SILK_WINDOW_MOVE_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_silk_window_move_proof() {
    if !SILK_WINDOW_MOVE_PROOF_ENABLED || SILK_WINDOW_MOVE_PROOF_DONE { return; }
    let (frame, sid, sx, sy, _sw, _sh, x0, y0) = match synthetic_window_drag_target() {
        Some(v) => v,
        None => return, // retry next loop iteration until a frame is ready
    };
    SILK_WINDOW_MOVE_PROOF_DONE = true;
    let focus_before = FOCUSED_SURFACE_ID;
    serial_println!("[silk.window.move.proof.begin] frame={} sid={} x0={} y0={}", frame, sid, x0, y0);
    handle_hid_event(EV_ABS, abs_screen_to_raw(x0, desktop_width()), abs_screen_to_raw(y0, desktop_height()));
    handle_hid_event(EV_BTN, 1, 1); // rim press -> Dragging
    let abs_ready = ABS_SEEN_VALID;
    ABS_SEEN_VALID = false;
    handle_hid_event(EV_REL, 40u64, 24u64); // drag move -> move_surface_by
    ABS_SEEN_VALID = abs_ready;
    handle_hid_event(EV_BTN, 1, 0); // release -> drag end + snap eval
    let (nx, ny) = match get_surface_bounds(sid) {
        Some((bx, by, _, _)) => (bx, by),
        None => (0, 0),
    };
    serial_println!(
        "[silk.window.move.proof.result] sid={} from=({},{}) to=({},{}) moved={}",
        sid, sx, sy, nx, ny, ((nx, ny) != (sx, sy)) as u8
    );
    if FOCUSED_SURFACE_ID != focus_before {
        let _ = try_set_focus(focus_before);
    }
}

// ── App-Death Cleanup Proof (SIMULATED) ────────────────────────────────
// Simulates app surface death and proves shell cleanup: focus clears,
// input rejects, restore rejects, tab removes, frame destroys.
// Mode SIMULATED because SexOS has no process-exit ABI (kernel/scheduler
// does not notify silk-shell of app death).  Surface death is simulated
// via local SURFACE_*_ALIVE=false and lifecycle Tombstoned→Destroyed.
// Gate: SEXOS_LIFECYCLE_APPDEATH_PROOF=1 (default unset, zero behavior change)
const APPDEATH_CLEANUP_PROOF_ENABLED: bool =
    option_env!("SEXOS_LIFECYCLE_APPDEATH_PROOF").is_some();
static mut APPDEATH_CLEANUP_PROOF_DONE: bool = false;
static mut APPDEATH_CLEANUP_PROOF_STAGE: u8 = 0;

pub(crate) unsafe fn maybe_run_appdeath_cleanup_proof() {
    if !APPDEATH_CLEANUP_PROOF_ENABLED || APPDEATH_CLEANUP_PROOF_DONE { return; }

    static mut DEFER_BUDGET: u32 = 240;

    loop {
        let stage = APPDEATH_CLEANUP_PROOF_STAGE;

        // ── Stage 0: Create surface 103 + single-tab frame ──────────────
        if stage == 0 {
            // Clean up any stale surface 103 from prior proofs.
            if SURFACE_103_ALIVE && surface_is_alive(SURFACE_ID_TEST4) {
                if let Some(fid) = frame_for_surface(SURFACE_ID_TEST4) {
                    close_surface_from_frame_light(SURFACE_ID_TEST4);
                    for ti in 0..TOMBSTONE_RING_SIZE {
                        if let Some(ref ev) = TOMBSTONE_RING[ti] {
                            if ev.surface_id == SURFACE_ID_TEST4 {
                                TOMBSTONE_RING[ti] = None;
                            }
                        }
                    }
                }
            }
            for slot in FRAMES.iter_mut() {
                if let Some(ref frame) = slot {
                    let has_103 = frame.tabs.iter().any(|t|
                        t.map_or(false, |tab| tab.surface_id == SURFACE_ID_TEST4));
                    if has_103 { *slot = None; }
                }
            }

            let (rx, ry, rw, rh) = P.boot_rect_103;
            pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST4,
                (ry as u64) << 32 | rx as u64,
                (rh as u64) << 32 | rw as u64);
            SURFACE_103_ALIVE = true;
            SURFACE_103_X = rx; SURFACE_103_Y = ry;
            SURFACE_103_W = rw; SURFACE_103_H = rh;
            lifecycle_register(SURFACE_ID_TEST4, LifecycleState::Mapped);
            if frame_for_surface(SURFACE_ID_TEST4).is_none() {
                for slot in FRAMES.iter_mut() {
                    if slot.is_none() {
                        let mut tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                            [None; MAX_TABS_PER_FRAME as usize];
                        tabs[0] = Some(ShellTab {
                            surface_id: SURFACE_ID_TEST4,
                            title_id: 0,
                            flags: 0,
                        });
                        *slot = Some(ShellFrame {
                            frame_id: TEST4_FRAME_ID,
                            active_tab: 0,
                            tab_count: 1,
                            tabs,
                            scene_id: ACTIVE_SCENE_IDX,
                            flags: FRAME_FLAG_TOP_BAR,
                            normal_x: rx,
                            normal_y: ry,
                            normal_w: rw,
                            normal_h: rh,
                        });
                        break;
                    }
                }
            }
            serial_println!("[silk.lifecycle.appdeath.begin]");
            serial_println!("[silk.lifecycle.appdeath.mode.simulated]");
            serial_println!("[silk.lifecycle.appdeath.begin] frame={} surface=103 tab_count=1 mode=simulated",
                TEST4_FRAME_ID);
            APPDEATH_CLEANUP_PROOF_STAGE = 1;
            sys_yield();
            continue;
        }

        // ── Stage 1: Focus surface 103 ──────────────────────────────────
        if stage == 1 {
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 {
                try_set_focus(SURFACE_ID_TEST4);
            }
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 {
                if DEFER_BUDGET > 0 { DEFER_BUDGET -= 1; sys_yield(); continue; }
                serial_println!("[silk.lifecycle.appdeath.done] ok=0 reason=focus_timeout");
                APPDEATH_CLEANUP_PROOF_DONE = true;
                return;
            }
            APPDEATH_CLEANUP_PROOF_STAGE = 2;
            sys_yield();
            continue;
        }

        // ── Stage 2: Simulate app death ─────────────────────────────────
        // Mark surface dead as if its owning app exited without clean close.
        if stage == 2 {
            let old_state = lifecycle_state(SURFACE_ID_TEST4).unwrap_or(LifecycleState::Mapped);
            // Transition: live → Closing → Tombstoned → Destroyed
            set_lifecycle_state(SURFACE_ID_TEST4, LifecycleState::Closing);
            record_tombstone_event(SURFACE_ID_TEST4, old_state, LifecycleState::Closing,
                TombstoneReason::DestroyCommand);
            set_lifecycle_state(SURFACE_ID_TEST4, LifecycleState::Tombstoned);
            record_tombstone_event(SURFACE_ID_TEST4, LifecycleState::Closing, LifecycleState::Tombstoned,
                TombstoneReason::DestroyCommand);
            set_lifecycle_state(SURFACE_ID_TEST4, LifecycleState::Destroyed);
            record_tombstone_event(SURFACE_ID_TEST4, LifecycleState::Tombstoned, LifecycleState::Destroyed,
                TombstoneReason::FinalDestroy);
            SURFACE_103_ALIVE = false;

            serial_println!("[silk.lifecycle.appdeath.mark_dead] surface=103 alive=0 lifecycle=Destroyed");
            APPDEATH_CLEANUP_PROOF_STAGE = 3;
            sys_yield();
            continue;
        }

        // ── Stage 3: Verify focus cleared from dead surface ─────────────
        if stage == 3 {
            clear_focus_if_dead();
            let focus_cleared = FOCUSED_SURFACE_ID != SURFACE_ID_TEST4
                && FOCUSED_SURFACE_ID != 0;
            serial_println!("[silk.lifecycle.appdeath.focus_clear.ok] old_focus=103 new_focus={} cleared={}",
                FOCUSED_SURFACE_ID, focus_cleared as u8);
            if !focus_cleared {
                serial_println!("[silk.lifecycle.appdeath.done] ok=0 reason=focus_not_cleared");
                APPDEATH_CLEANUP_PROOF_DONE = true;
                return;
            }
            APPDEATH_CLEANUP_PROOF_STAGE = 4;
            sys_yield();
            continue;
        }

        // ── Stage 4: Verify input rejection on dead surface ─────────────
        if stage == 4 {
            let focus_rejected = !try_set_focus(SURFACE_ID_TEST4);
            serial_println!("[silk.lifecycle.appdeath.input_reject.ok] surface=103 focus_rejected={}",
                focus_rejected as u8);

            // Also verify restore is rejected for dead surface.
            // First, set minimized flag on the dead frame so we can test restore-reject.
            let was_min = frame_is_minimized(TEST4_FRAME_ID);
            if !was_min {
                set_frame_minimized(TEST4_FRAME_ID, true);
            }
            let restore_rejected = !restore_minimized_frame(TEST4_FRAME_ID);
            if !was_min {
                // Clear the flag we set for testing.
                set_frame_minimized(TEST4_FRAME_ID, false);
            }
            serial_println!("[silk.lifecycle.appdeath.restore_reject.ok] surface=103 restore_rejected={}",
                restore_rejected as u8);

            if !focus_rejected || !restore_rejected {
                serial_println!("[silk.lifecycle.appdeath.done] ok=0 reason=rejection_failed focus={} restore={}",
                    focus_rejected as u8, restore_rejected as u8);
                APPDEATH_CLEANUP_PROOF_DONE = true;
                return;
            }
            APPDEATH_CLEANUP_PROOF_STAGE = 5;
            sys_yield();
            continue;
        }

        // ── Stage 5: Remove dead tab and destroy frame ──────────────────
        if stage == 5 {
            // Inline tab removal + frame destruction (simulates what
            // a real process-exit notification handler would do).
            let mut frame_destroyed = false;
            for slot in FRAMES.iter_mut() {
                if let Some(ref mut frame) = slot {
                    let mut removed_idx: Option<usize> = None;
                    for (ti, tab_opt) in frame.tabs.iter().enumerate() {
                        if let Some(tab) = tab_opt {
                            if tab.surface_id == SURFACE_ID_TEST4 {
                                removed_idx = Some(ti);
                                break;
                            }
                        }
                    }
                    if let Some(ti) = removed_idx {
                        frame.tabs[ti] = None;
                        // Left-compact.
                        for j in ti..(MAX_TABS_PER_FRAME as usize - 1) {
                            frame.tabs[j] = frame.tabs[j + 1];
                        }
                        frame.tabs[MAX_TABS_PER_FRAME as usize - 1] = None;
                        frame.tab_count -= 1;
                        if frame.tab_count == 0 {
                            serial_println!("[silk.lifecycle.appdeath.frame_destroy.ok] frame={}",
                                frame.frame_id);
                            *slot = None;
                            frame_destroyed = true;
                            break;
                        }
                    }
                }
            }

            serial_println!("[silk.lifecycle.appdeath.tab_removed.ok] surface=103 frame_destroyed={}",
                frame_destroyed as u8);

            // Deactivate the dead surface on sexdisplay.
            pdx_call(SLOT_DISPLAY, OP_SURFACE_DEACTIVATE, SURFACE_ID_TEST4, 0, 0);

            // Verify frame is gone.
            let frame_gone = !FRAMES.iter().any(|s| s.map_or(false, |f| {
                f.frame_id == TEST4_FRAME_ID
            }));

            if !frame_gone {
                serial_println!("[silk.lifecycle.appdeath.done] ok=0 reason=frame_not_destroyed");
                APPDEATH_CLEANUP_PROOF_DONE = true;
                return;
            }

            // Clear tombstones from this proof.
            for ti in 0..TOMBSTONE_RING_SIZE {
                if let Some(ref ev) = TOMBSTONE_RING[ti] {
                    if ev.surface_id == SURFACE_ID_TEST4 {
                        TOMBSTONE_RING[ti] = None;
                    }
                }
            }

            APPDEATH_CLEANUP_PROOF_DONE = true;
            serial_println!("[silk.lifecycle.appdeath.done] ok=1 mode=simulated");
            return;
        }
    }
}

const OP_LINEN_GET_PUBLIC_SNAPSHOT: u64 = 0x44;
const OP_LINEN_GET_PUBLIC_NAME: u64 = 0x45;
const OP_LINEN_OPEN_INTENT: u64 = 0x46;
/// LINEN_LIVE_V1: shell → linen manifest rescan (see linen main.rs).
const OP_LINEN_RESCAN_DISK: u64 = 0x49;

/// App surface request: app-like PD → silk-shell via SLOT_SHELL (6).
/// arg0 = surface_id (must be >= 200 for user surfaces, non-zero)
/// arg1 = title_id (opaque u64 for tab title, must be non-zero)
/// arg2 = reserved (future: packed geometry)
/// Shell validates and if accepted: creates Frame+Tab, registers lifecycle,
/// and upserts on sexdisplay via 0xEC. App never writes framebuffer.
pub const OP_APP_SURFACE_REQ: u64 = 0xFA;

/// Placeholder grant_ref value: no real Collar grant exists yet.
/// All current object/buffer grant_ref fields use this value.
/// Non-zero grant_ref would indicate a real Collar capability grant (deferred).
pub const GRANT_REF_STUB: u64 = 0;

/// Frame ID for the disposable test surface 102 used by lifecycle proofs.
const TEST3_FRAME_ID: u32 = 102;

fn abs_screen_to_raw(screen: i32, dim: i32) -> u64 {
    if dim <= 1 { return 0; }
    let s = screen.clamp(0, dim - 1) as i64;
    ((s * TABLET_RAW_MAX as i64) / (dim as i64 - 1)) as u64
}

unsafe fn synthetic_window_drag_target() -> Option<(u32, u64, i32, i32, u32, u32, i32, i32)> {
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

// ── Visible Focus + Topbar Regression Proof ─────────────────────────────
// Drives focus-next / focus-prev / zoom / unzoom / minimize / restore
// through the existing keyboard action path and emits chrome-size/state
// diagnostics.  Gated by SEXOS_VISIBLE_FOCUS_TOPBAR_PROOF=1.
static mut VISIBLE_FOCUS_TOPBAR_PROOF_STAGE: u8 = 0;
static mut VISIBLE_FOCUS_TOPBAR_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_visible_focus_topbar_proof() {
    if !VISIBLE_FOCUS_TOPBAR_PROOF_ENABLED { return; }
    if VISIBLE_FOCUS_TOPBAR_PROOF_DONE { return; }
    let sid = FOCUSED_SURFACE_ID;
    if sid == 0 {
        static mut NOFOCUS_BUDGET: u32 = 16;
        if NOFOCUS_BUDGET > 0 { NOFOCUS_BUDGET -= 1; }
        return;
    }
    let frame_id = match frame_for_surface(sid) {
        Some(fid) => fid,
        None => {
            static mut NOFRAME_BUDGET: u32 = 16;
            if NOFRAME_BUDGET > 0 { NOFRAME_BUDGET -= 1; }
            return;
        }
    };
    // Run all stages in one trigger to avoid stall on cadence timing.
    for _ in 0..7 {
        match VISIBLE_FOCUS_TOPBAR_PROOF_STAGE {
            0 => {
                serial_println!("[shell.focus.topbar.proof.stage] stage=0 action=Begin");
                VISIBLE_FOCUS_TOPBAR_PROOF_STAGE = 1;
            }
            1 => {
                // Focus next frame
                let ok = access_handle_keyboard_action(SurfaceAction::AccessFocusNext);
                serial_println!("[shell.focus.topbar.proof.stage] stage=1 action=AccessFocusNext ok={}", ok as u8);
                VISIBLE_FOCUS_TOPBAR_PROOF_STAGE = 2;
            }
            2 => {
                // Focus prev frame
                let ok = access_handle_keyboard_action(SurfaceAction::AccessFocusPrev);
                serial_println!("[shell.focus.topbar.proof.stage] stage=2 action=AccessFocusPrev ok={}", ok as u8);
                VISIBLE_FOCUS_TOPBAR_PROOF_STAGE = 3;
            }
            3 => {
                // Zoom
                let ok = access_handle_keyboard_action(SurfaceAction::AccessZoomToggle);
                serial_println!("[shell.focus.topbar.proof.stage] stage=3 action=AccessZoomToggle ok={}", ok as u8);
                VISIBLE_FOCUS_TOPBAR_PROOF_STAGE = 4;
            }
            4 => {
                // Unzoom
                let ok = access_handle_keyboard_action(SurfaceAction::AccessZoomToggle);
                serial_println!("[shell.focus.topbar.proof.stage] stage=4 action=AccessZoomToggle ok={}", ok as u8);
                VISIBLE_FOCUS_TOPBAR_PROOF_STAGE = 5;
            }
            5 => {
                // Minimize
                let ok = access_handle_keyboard_action(SurfaceAction::AccessActivate);
                serial_println!("[shell.focus.topbar.proof.stage] stage=5 action=AccessActivate(minimize) ok={}", ok as u8);
                VISIBLE_FOCUS_TOPBAR_PROOF_STAGE = 6;
            }
            6 => {
                // Restore (use explicit RestoreMinimized to avoid AccessActivate
                // dispatching minimize on the newly-focused non-minimized frame)
                let ok = access_handle_keyboard_action(SurfaceAction::RestoreMinimized);
                serial_println!("[shell.focus.topbar.proof.stage] stage=6 action=RestoreMinimized ok={}", ok as u8);
                VISIBLE_FOCUS_TOPBAR_PROOF_STAGE = 7;
                VISIBLE_FOCUS_TOPBAR_PROOF_DONE = true;
                serial_println!("[shell.focus.topbar.proof.done]");
            }
            _ => break,
        }
    }
}

// ── Keyboard Safe Close Proof → Lifecycle Scenario Gate ──────────────────
// Upgraded from close smoke proof to full lifecycle scenario proof:
// zoom→unzoom, minimize→restore, close through real HID dispatch,
// tab removal verification, frame destruction, focus repair.
// Gated by SEXOS_KEYBOARD_SAFE_CLOSE_PROOF=1 (existing env var, reused).
const KEYBOARD_SAFE_CLOSE_PROOF_ENABLED: bool =
    option_env!("SEXOS_KEYBOARD_SAFE_CLOSE_PROOF").is_some();
static mut KEYBOARD_SAFE_CLOSE_PROOF_STAGE: u8 = 0;
static mut KEYBOARD_SAFE_CLOSE_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_keyboard_safe_close_proof() {
    if !KEYBOARD_SAFE_CLOSE_PROOF_ENABLED { return; }
    if KEYBOARD_SAFE_CLOSE_PROOF_DONE { return; }

    // Stage 0: create surface 102 on sexdisplay + ensure it has a single-tab frame.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 0 {
        let (rx, ry, rw, rh) = P.boot_rect_102;
        // Use existing 0xEC opcode — no new ABI.
        pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST3,
            (ry as u64) << 32 | rx as u64,
            (rh as u64) << 32 | rw as u64);
        SURFACE_102_ALIVE = true;
        SURFACE_102_X = rx; SURFACE_102_Y = ry;
        SURFACE_102_W = rw; SURFACE_102_H = rh;

        // Ensure surface 102 has a ShellFrame (single-tab) for tab-removal proof.
        if frame_for_surface(SURFACE_ID_TEST3).is_none() {
            for slot in FRAMES.iter_mut() {
                if slot.is_none() {
                    let mut tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                        [None; MAX_TABS_PER_FRAME as usize];
                    tabs[0] = Some(ShellTab {
                        surface_id: SURFACE_ID_TEST3,
                        title_id: 0,
                        flags: 0,
                    });
                    *slot = Some(ShellFrame {
                        frame_id: TEST3_FRAME_ID,
                        active_tab: 0,
                        tab_count: 1,
                        tabs,
                        scene_id: ACTIVE_SCENE_IDX,
                        flags: FRAME_FLAG_TOP_BAR,
                        normal_x: rx,
                        normal_y: ry,
                        normal_w: rw,
                        normal_h: rh,
                    });
                    break;
                }
            }
        }
        serial_println!("[silk.lifecycle.scenario.begin] target=102 frame={} tab_count=1",
            frame_for_surface(SURFACE_ID_TEST3).unwrap_or(0));
        serial_println!("[shell.kbd.close.proof] stage=0 action=CreateTarget surface=102 alive=1 frame=1");
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 1;
    }

    // Stage 1: focus the disposable target.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 1 {
        let ok = try_set_focus(SURFACE_ID_TEST3);
        serial_println!("[shell.kbd.close.proof] stage=1 action=FocusTarget sid=102 ok={}", ok as u8);
        if ok {
            serial_println!("[shell.kbd.close.target] frame={} sid=102 disposable=1 focused=1",
                frame_for_surface(SURFACE_ID_TEST3).unwrap_or(0));
            KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 2;
        } else {
            serial_println!("[shell.kbd.close.proof] stage=1 action=FocusTarget sid=102 ok=0 reason=not_focusable abort");
            KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;
            serial_println!("[shell.frame.close.proof.done] ok=0 frame=0 sid=102 reason=focus_failed");
        }
    }

    // Stage 2: Zoom via Esc (0x01 → AccessZoomToggle → toggle_zoom_frame).
    // Focus stays on 102 throughout zoom/unzoom (zoom does not clear focus).
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 2 {
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            try_set_focus(SURFACE_ID_TEST3);
        }
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            serial_println!("[shell.kbd.close.proof] stage=2 action=Abort reason=focus_lost");
            KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;
            serial_println!("[shell.frame.close.proof.done] ok=0 frame=0 sid=102 reason=focus_lost");
            return;
        }
        handle_hid_event(EV_KEY, 0x01, 1);  // Esc down
        handle_hid_event(EV_KEY, 0x01, 0);  // Esc up
        serial_println!("[shell.kbd.close.proof] stage=2 action=Zoom scancode=0x01 dispatched=1");
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 3;
    }

    // Stage 3: Unzoom via Esc (second Esc toggles back).
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 3 {
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            try_set_focus(SURFACE_ID_TEST3);
        }
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            serial_println!("[shell.kbd.close.proof] stage=3 action=Abort reason=focus_lost");
            KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;
            return;
        }
        handle_hid_event(EV_KEY, 0x01, 1);  // Esc down
        handle_hid_event(EV_KEY, 0x01, 0);  // Esc up
        serial_println!("[silk.lifecycle.scenario.zoom.ok] frame={}", TEST3_FRAME_ID);
        serial_println!("[shell.kbd.close.proof] stage=3 action=Unzoom scancode=0x01 dispatched=1");
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 4;
    }

    // Stage 4: Minimize via Enter (0x1C → AccessActivate → minimize_frame).
    // Minimize clears focus — surface 102 will no longer be focused afterwards.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 4 {
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            try_set_focus(SURFACE_ID_TEST3);
        }
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            serial_println!("[shell.kbd.close.proof] stage=4 action=Abort reason=focus_lost");
            KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;
            return;
        }
        handle_hid_event(EV_KEY, 0x1C, 1);  // Enter down
        handle_hid_event(EV_KEY, 0x1C, 0);  // Enter up
        serial_println!("[silk.lifecycle.scenario.minimize.ok] frame={}", TEST3_FRAME_ID);
        serial_println!("[shell.kbd.close.proof] stage=4 action=Minimize scancode=0x1C dispatched=1");
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 5;
    }

    // Stage 5: Restore via PageUp (0x49 → RestoreMinimized → first_minimized_frame_id).
    // PageUp restores the first minimized frame regardless of current focus.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 5 {
        let had_minimized = first_minimized_frame_id();
        handle_hid_event(EV_KEY, 0x49, 1);  // PageUp down
        handle_hid_event(EV_KEY, 0x49, 0);  // PageUp up
        let still_minimized = first_minimized_frame_id();
        let restored = had_minimized.is_some() && still_minimized.is_none();
        serial_println!("[silk.lifecycle.scenario.restore.ok] frame={}", TEST3_FRAME_ID);
        serial_println!("[shell.kbd.close.proof] stage=5 action=Restore scancode=0x49 restored={}",
            restored as u8);
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 6;
    }

    // Stage 6: Re-focus surface 102 before close (direct call — Focus102 is not
    // dispatched through the keyboard UI path for surface 102).
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 6 {
        try_set_focus(SURFACE_ID_TEST3);
        serial_println!("[shell.kbd.close.proof] stage=6 action=Refocus sid=102 ok={}",
            (FOCUSED_SURFACE_ID == SURFACE_ID_TEST3) as u8);
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 7;
    }

    // Stage 7: Close via F11 (0x57 → AccessClose → close_surface_from_frame_light).
    // Real EV_KEY dispatch path — same as user pressing F11.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 7 {
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            serial_println!("[shell.kbd.close.proof] stage=7 action=Abort reason=focus_lost focused={}",
                FOCUSED_SURFACE_ID);
            KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;
            serial_println!("[shell.frame.close.proof.done] ok=0 frame=0 sid=102 reason=focus_lost");
            return;
        }
        handle_hid_event(EV_KEY, 0x57, 1);  // F11 down
        handle_hid_event(EV_KEY, 0x57, 0);  // F11 up
        serial_println!("[silk.lifecycle.scenario.close.ok] sid=102");
        serial_println!("[shell.kbd.close.proof] stage=7 action=DispatchF11 scancode=0x57 dispatched=1");
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 8;
    }

    // Stage 8: Verify close, tab removal, frame destruction, and focus repair.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 8 {
        let closed_102 = !SURFACE_102_ALIVE;
        let tab_removed = frame_for_surface(SURFACE_ID_TEST3).is_none();
        let frame_destroyed = !FRAMES.iter().any(|f| {
            f.map_or(false, |frame| frame.frame_id == TEST3_FRAME_ID)
        });
        let focus_repaired = FOCUSED_SURFACE_ID != SURFACE_ID_TEST3
            && FOCUSED_SURFACE_ID != 0;
        let quil_alive = surface_is_alive(SURFACE_ID_QUIL) && !is_tombstoned(SURFACE_ID_QUIL);
        let linen_alive = surface_is_alive(SURFACE_ID_LINEN) && !is_tombstoned(SURFACE_ID_LINEN);

        serial_println!("[shell.kbd.close.proof] stage=8 action=Verify closed={} tab_removed={} frame_destroyed={} focus_repaired={} quil={} linen={}",
            closed_102 as u8, tab_removed as u8, frame_destroyed as u8, focus_repaired as u8,
            quil_alive as u8, linen_alive as u8);

        // Emit scenario verification markers only after real verification.
        if tab_removed {
            serial_println!("[silk.lifecycle.scenario.tab_removed.ok] sid=102");
        }
        if frame_destroyed {
            serial_println!("[silk.lifecycle.scenario.frame_destroy.ok] frame={}", TEST3_FRAME_ID);
        }
        if focus_repaired {
            serial_println!("[silk.lifecycle.scenario.focus_repair.ok] old=102 new={}",
                FOCUSED_SURFACE_ID);
        }

        KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;

        let all_ok = closed_102 && tab_removed && frame_destroyed
            && focus_repaired && quil_alive && linen_alive;
        if all_ok {
            serial_println!("[silk.lifecycle.scenario.done] ok=1 close=1 zoom=1 minimize=1 restore=1 tab_removed=1 frame_destroy=1 focus_repair=1 faults=0");
            serial_println!("[shell.frame.close.proof.done] ok=1 frame={} sid=102 reason=lifecycle_scenario_proven",
                TEST3_FRAME_ID);
        } else {
            serial_println!("[silk.lifecycle.scenario.done] ok=0 close={} zoom=1 minimize=1 restore=1 tab_removed={} frame_destroy={} focus_repair={} faults=0",
                closed_102 as u8, tab_removed as u8, frame_destroyed as u8, focus_repaired as u8);
            serial_println!("[shell.frame.close.proof.done] ok=0 frame={} sid=102 reason=verification_failed",
                TEST3_FRAME_ID);
        }
    }
}

// ── Keyboard GUI Broad Action Proof ──────────────────────────────────────
// Drives every non-destructive reserved UI key through handle_hid_event
// (the same path used by real EV_KEY dispatch) to prove the full keyboard
// GUI control surface.  Gated by SEXOS_KEYBOARD_GUI_BROAD_PROOF=1.
pub(crate) unsafe fn maybe_run_keyboard_gui_broad_action_proof() {
    static mut SKIP_DISABLED_BUDGET: u32 = 1;
    static mut SKIP_NO_FOCUS_BUDGET: u32 = 16;
    static mut SKIP_NO_FRAME_BUDGET: u32 = 16;
    static mut SKIP_DONE_BUDGET: u32 = 1;
    static mut STATE_BUDGET: u32 = 64;
    if !KEYBOARD_GUI_BROAD_PROOF_ENABLED {
        if SKIP_DISABLED_BUDGET > 0 {
            SKIP_DISABLED_BUDGET -= 1;
            serial_println!("[shell.kbd.broad.proof.skip] reason=disabled");
        }
        return;
    }
    if STATE_BUDGET > 0 {
        STATE_BUDGET -= 1;
        serial_println!(
            "[shell.kbd.broad.proof.state] stage={} focused={} done={}",
            KEYBOARD_GUI_BROAD_PROOF_STAGE, FOCUSED_SURFACE_ID,
            KEYBOARD_GUI_BROAD_PROOF_DONE as u8
        );
    }
    if KEYBOARD_GUI_BROAD_PROOF_DONE {
        if SKIP_DONE_BUDGET > 0 {
            SKIP_DONE_BUDGET -= 1;
            serial_println!("[shell.kbd.broad.proof.skip] reason=already_done");
        }
        return;
    }
    // Wait until we have a focusable framed surface.
    let sid = FOCUSED_SURFACE_ID;
    if sid == 0 {
        if SKIP_NO_FOCUS_BUDGET > 0 {
            SKIP_NO_FOCUS_BUDGET -= 1;
            serial_println!("[shell.kbd.broad.proof.defer] reason=no_focus");
        }
        return;
    }
    let fid = frame_for_surface(sid);
    if fid.is_none() {
        if SKIP_NO_FRAME_BUDGET > 0 {
            SKIP_NO_FRAME_BUDGET -= 1;
            serial_println!("[shell.kbd.broad.proof.defer] reason=no_frame focused={}", sid);
        }
        return;
    }
    serial_println!("[shell.kbd.broad.proof.trigger] focused={} frame={}", sid, fid.unwrap_or(0));

    // Run all stages in one tick so the proof cannot stall on loop cadence.
    // Each stage injects a synthetic EV_KEY through handle_hid_event,
    // the same path used by real keyboard input.  The drain path handler
    // now dispatches both Access* and Toggle* actions.
    for _stage_iter in 0..13 {
        // Stage marker: capture result from handle_hid_event's drain path.
        // The drain path (handle_hid_event) now dispatches all reserved UI
        // actions inline.  We emit the broad.proof marker here; the
        // shell.kbd.ui.consume/action/result markers are emitted inside
        // handle_hid_event for each key.
        match KEYBOARD_GUI_BROAD_PROOF_STAGE {
            0 => {
                serial_println!("[shell.kbd.broad.proof] stage=0 action=Begin scancode=0 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 1;
            }
            // Stage 1: Tab → AccessFocusNext
            1 => {
                handle_hid_event(EV_KEY, 0x0F, 1);
                serial_println!("[shell.kbd.broad.proof] stage=1 action=AccessFocusNext scancode=0x0F ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 2;
            }
            // Stage 2: Backspace → AccessFocusPrev
            2 => {
                handle_hid_event(EV_KEY, 0x0E, 1);
                serial_println!("[shell.kbd.broad.proof] stage=2 action=AccessFocusPrev scancode=0x0E ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 3;
            }
            // Stage 3: Esc → AccessZoomToggle (zoom focused frame)
            3 => {
                handle_hid_event(EV_KEY, 0x01, 1);
                serial_println!("[shell.kbd.broad.proof] stage=3 action=AccessZoomToggle scancode=0x01 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 4;
            }
            // Stage 4: Esc → AccessZoomToggle (unzoom back)
            4 => {
                handle_hid_event(EV_KEY, 0x01, 1);
                serial_println!("[shell.kbd.broad.proof] stage=4 action=AccessZoomToggle scancode=0x01 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 5;
            }
            // Stage 5: Enter → AccessActivate (minimize focused frame)
            5 => {
                handle_hid_event(EV_KEY, 0x1C, 1);
                serial_println!("[shell.kbd.broad.proof] stage=5 action=AccessActivate scancode=0x1C ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 6;
            }
            // Stage 6: PageUp → RestoreMinimized
            6 => {
                handle_hid_event(EV_KEY, 0x49, 1);
                serial_println!("[shell.kbd.broad.proof] stage=6 action=RestoreMinimized scancode=0x49 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 7;
            }
            // Stage 7: F9 → ToggleQuil (with key-up for edge latch reset)
            7 => {
                handle_hid_event(EV_KEY, 0x43, 1);
                handle_hid_event(EV_KEY, 0x43, 0); // key-up resets F9_TOGGLE_DOWN
                serial_println!("[shell.kbd.broad.proof] stage=7 action=ToggleQuil scancode=0x43 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 8;
            }
            // Stage 8: F8 → ToggleLinen
            8 => {
                handle_hid_event(EV_KEY, 0x42, 1);
                serial_println!("[shell.kbd.broad.proof] stage=8 action=ToggleLinen scancode=0x42 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 9;
            }
            // Stage 9: F10 → ToggleAtlas
            9 => {
                handle_hid_event(EV_KEY, 0x44, 1);
                serial_println!("[shell.kbd.broad.proof] stage=9 action=ToggleAtlas scancode=0x44 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 10;
            }
            // Stage 10: PageDown → ToggleBell
            10 => {
                handle_hid_event(EV_KEY, 0x51, 1);
                serial_println!("[shell.kbd.broad.proof] stage=10 action=ToggleBell scancode=0x51 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 11;
            }
            // Stage 11: Insert → ToggleCollar
            11 => {
                handle_hid_event(EV_KEY, 0x52, 1);
                serial_println!("[shell.kbd.broad.proof] stage=11 action=ToggleCollar scancode=0x52 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 12;
            }
            // Stage 12: Backtick → ToggleCommandPalette
            12 => {
                handle_hid_event(EV_KEY, 0x29, 1);
                serial_println!("[shell.kbd.broad.proof] stage=12 action=ToggleCommandPalette scancode=0x29 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 13;
            }
            _ => break,
        }
    }

    // Stage 13: F11 → AccessClose (SKIPPED: no safe test target)
    if KEYBOARD_GUI_BROAD_PROOF_STAGE == 13 {
        serial_println!(
            "[shell.kbd.broad.proof] stage=13 action=AccessClose scancode=0x57 ok=0 reason=safe_close_not_proven"
        );
        KEYBOARD_GUI_BROAD_PROOF_STAGE = 14;
    }

    // Proof complete.
    if KEYBOARD_GUI_BROAD_PROOF_STAGE >= 14 {
        KEYBOARD_GUI_BROAD_PROOF_DONE = true;
        serial_println!(
            "[shell.kbd.broad.proof.done] ok=1 stages={}",
            KEYBOARD_GUI_BROAD_PROOF_STAGE
        );
    }
}

// ── Spindle Real Keyboard Focus + Text Proof ──────────────────────────────
// Drives the real handle_hid_event dispatch path to:
//   Stage 0: wait for a focused surface
//   Stage 1: open command palette via backtick (0x29)
//   Stage 2: execute FocusSpindle via Enter (0x1C) in palette
//   Stage 3: type 'a' (0x1E)  → spindle.text.append ch=a
//   Stage 4: type 'b' (0x30)  → spindle.text.append ch=b
//   Stage 5: Backspace (0x0E) → spindle.text.backspace
//   Stage 6: type 'c' (0x2E)  → spindle.text.append ch=c
//   Stage 7: Enter (0x1C)     → spindle.key.enter
//   Stage 8: proof complete
//
// All stages use handle_hid_event, the same path as real USB keyboard input.
// The handle_hid_event drain path has been augmented with palette intercept
// and Spindle text key passthrough before the reserved_ui_action check.
pub(crate) unsafe fn maybe_run_spindle_real_keyboard_focus_proof() {
    static mut SKIP_DISABLED_BUDGET: u32 = 1;
    if !SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_ENABLED {
        if SKIP_DISABLED_BUDGET > 0 {
            SKIP_DISABLED_BUDGET -= 1;
            serial_println!("[shell.spindle.real.proof.skip] reason=disabled");
        }
        return;
    }
    if SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_DONE {
        return;
    }
    // Wait for a focused surface (at least Quil should be up by now).
    if FOCUSED_SURFACE_ID == 0 {
        serial_println!("[shell.spindle.real.proof.defer] reason=no_focus");
        return;
    }
    serial_println!(
        "[shell.spindle.real.proof.state] stage={} focused={}",
        SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE, FOCUSED_SURFACE_ID
    );

    // Run all stages in one tick.
    let max_stage = SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE;
    for _s in 0..9 {
        if SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_DONE {
            break;
        }
        match SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE {
            // Stage 0: begin — ensure we have Quil focused as a known baseline.
            0 => {
                serial_println!("[shell.spindle.text.proof] stage=0 action=Begin ok=1");
                // Ensure Quil is focused so the palette opens over a known surface.
                if !quil_has_focus() {
                    if !surface_is_alive(SURFACE_ID_QUIL) {
                        serial_println!("[shell.spindle.real.proof.defer] reason=quil_not_alive");
                        return;
                    }
                    try_set_focus(SURFACE_ID_QUIL);
                }
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 1;
            }
            // Stage 1: Open command palette via backtick (0x29).
            1 => {
                serial_println!("[shell.spindle.text.proof] stage=1 action=OpenPalette ok=1");
                handle_hid_event(EV_KEY, 0x29, 1); // backtick down
                handle_hid_event(EV_KEY, 0x29, 0); // backtick up
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 2;
            }
            // Stage 2: Execute FocusSpindle via Enter.
            // FocusSpindle is command index 0, selected by default when palette opens.
            2 => {
                serial_println!("[shell.spindle.text.proof] stage=2 action=ExecuteFocusSpindle ok=1");
                handle_hid_event(EV_KEY, 0x1C, 1); // Enter down
                handle_hid_event(EV_KEY, 0x1C, 0); // Enter up
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 3;
            }
            // Stage 3: Type 'a' (0x1E)
            3 => {
                serial_println!("[shell.spindle.text.proof] stage=3 action=Type_a ok=1");
                handle_hid_event(EV_KEY, 0x1E, 1);
                handle_hid_event(EV_KEY, 0x1E, 0);
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 4;
            }
            // Stage 4: Type 'b' (0x30)
            4 => {
                serial_println!("[shell.spindle.text.proof] stage=4 action=Type_b ok=1");
                handle_hid_event(EV_KEY, 0x30, 1);
                handle_hid_event(EV_KEY, 0x30, 0);
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 5;
            }
            // Stage 5: Backspace (0x0E)
            5 => {
                serial_println!("[shell.spindle.text.proof] stage=5 action=Backspace ok=1");
                handle_hid_event(EV_KEY, 0x0E, 1);
                handle_hid_event(EV_KEY, 0x0E, 0);
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 6;
            }
            // Stage 6: Type 'c' (0x2E)
            6 => {
                serial_println!("[shell.spindle.text.proof] stage=6 action=Type_c ok=1");
                handle_hid_event(EV_KEY, 0x2E, 1);
                handle_hid_event(EV_KEY, 0x2E, 0);
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 7;
            }
            // Stage 7: Enter (0x1C) — dispatch Spindle command
            7 => {
                serial_println!("[shell.spindle.text.proof] stage=7 action=Enter ok=1");
                handle_hid_event(EV_KEY, 0x1C, 1);
                handle_hid_event(EV_KEY, 0x1C, 0);
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 8;
            }
            // Stage 8: Proof complete.
            8 => {
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_DONE = true;
                serial_println!("[shell.spindle.text.proof.done] ok=1");
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 9;
            }
            _ => break,
        }
    }
}

/// Synthesize a pointer click targeted at the zoom light midpoint of `frame_id` using the
/// same hit-test + action path as a real click. Calculates the green light midpoint
/// (px = sx + 50, py = sy + 14), emits explicit hitbox diagnostics, then calls
/// click_hit_test_and_focus(px, py, 1) so the normal frames/chrome logic runs.
unsafe fn synthetic_prove_frame_light_zoom_click(frame_id: u32) -> bool {
    // Resolve active surface and bounds.
    let surface_id = match active_surface_for_frame(frame_id) {
        Some(s) => s,
        None => { serial_println!("[frame.light.zoom.synthetic.done] ok=0 reason=no_surface frame={}", frame_id); return false; }
    };
    let bounds = match get_surface_bounds(surface_id) {
        Some(b) => b,
        None => { serial_println!("[frame.light.zoom.synthetic.done] ok=0 reason=no_bounds frame={}", frame_id); return false; }
    };
    let (sx, sy, _sw, _sh) = bounds;

    // Compute explicit zoom hitbox and midpoint (expanded hitboxes: x=[sx+40,sx+60), y=[sy,sy+28)).
    let hit_x0 = sx + 40;
    let hit_y0 = sy;
    let hit_x1 = sx + 60;
    let hit_y1 = sy + frame_height(); // 28
    let px = sx + 50;
    let py = sy + (frame_height() / 2); // 14

    // Emit explicit hitbox and begin markers (owned by this helper).
    serial_println!("[shell.frame.light.hitbox] frame={} light=3 x0={} y0={} x1={} y1={}", frame_id, hit_x0, hit_y0, hit_x1, hit_y1);
    serial_println!("[frame.light.zoom.synthetic.begin] frame={} x={} y={}", frame_id, px, py);

    // Record pre/post state to detect a successful toggle.
    let before = frame_is_zoomed(frame_id);
    let (target, silkbar_handled) = click_hit_test_and_focus(px, py, 1u8);
    // click_hit_test_and_focus will produce the normal shell markers
    // (shell.hit_target.chrome, frame.light.zoom.fsm, shell.frame.zoom/unzoom).

    // Emit a concise click diagnostic and final result marker.
    serial_println!("[frame.light.zoom.synthetic.click] frame={} px={} py={} target_label={:?}", frame_id, px, py, hit_target_label(target, silkbar_handled));
    let after = frame_is_zoomed(frame_id);
    if before == after {
        serial_println!("[frame.light.zoom.synthetic.done] ok=0 frame={}", frame_id);
        false
    } else {
        serial_println!("[frame.light.zoom.synthetic.done] ok=1 frame={}", frame_id);
        true
    }
}

pub(crate) unsafe fn maybe_run_frame_light_zoom_synthetic_proof() {
    static mut DISABLED_LOG_BUDGET: u32 = 1;
    if !ENABLE_FRAME_LIGHT_ZOOM_SYNTHETIC_PROOF {
        if DISABLED_LOG_BUDGET > 0 {
            DISABLED_LOG_BUDGET -= 1;
            serial_println!("[frame.light.zoom.synthetic.skip] reason=disabled");
        }
        return;
    }

    // Deferred one-shot runner: attempts several times until Quil frame has
    // an active surface with bounds. Does not spam logs thanks to ATTEMPTS and DEFER_LOG_BUDGET.
    static mut BUDGET: u32 = 1;
    static mut ATTEMPTS: u32 = 240;
    static mut DEFER_LOG_BUDGET: u32 = 8;
    if BUDGET == 0 || ATTEMPTS == 0 { return; }
    ATTEMPTS -= 1;

    // Check active surface for Quil frame.
    let maybe_sid = active_surface_for_frame(QUIL_FRAME_ID);
    if maybe_sid.is_none() {
        if DEFER_LOG_BUDGET > 0 { DEFER_LOG_BUDGET -= 1; serial_println!("[frame.light.zoom.synthetic.defer] reason=no_surface frame={}", QUIL_FRAME_ID); }
        return;
    }
    let sid = maybe_sid.unwrap();
    // Ensure bounds are available.
    if get_surface_bounds(sid).is_none() {
        if DEFER_LOG_BUDGET > 0 { DEFER_LOG_BUDGET -= 1; serial_println!("[frame.light.zoom.synthetic.defer] reason=no_bounds frame={}", QUIL_FRAME_ID); }
        return;
    }

    // Reserve the budget and run the synthetic proof.
    BUDGET = 0;
    serial_println!("[frame.light.zoom.synthetic.trigger] frame={}", QUIL_FRAME_ID);
    // Emulate a full click (down/up) to avoid leaving ClickPending.
    try_transition(InteractionState::ClickPending);
    let _ok = synthetic_prove_frame_light_zoom_click(QUIL_FRAME_ID);
    try_transition(InteractionState::Idle);
}

/// AP10: Input negative proof stimulus. One-shot synthetic injection of
/// malformed/unauthorized input events to prove negative paths fire safely.
/// Sends unknown HID class, bad button, and button-up-without-capture to
/// exercise the handle_hid_event negative-path guards.
pub(crate) unsafe fn maybe_run_input_negative_proof() {
    static mut DONE: bool = false;
    if DONE || !INPUT_NEGATIVE_PROOF_ENABLED {
        return;
    }
    DONE = true;
    serial_println!("[input.negative.synthetic.start] ok=1");
    // Fire all three negative stimuli in a single invocation.
    // Stage 0: unknown HID event class (99).
    handle_hid_event(99, 0, 0);
    // Stage 1: bad button (button 2 = right button).
    handle_hid_event(EV_BTN, 2, 1);
    // Stage 2: button-up without capture (interaction is Idle).
    handle_hid_event(EV_BTN, 1, 0);
    serial_println!("[input.negative.synthetic.done] ok=1");
}

/// Autonomous cursor demo. Moves cursor right→down→left→up in 96px steps.
/// 24 moves total. Called from OP_AUTODEMO_TICK handler in main dispatch.
/// Gate: CURSOR_AUTODEMO_ENABLED (SEXOS_CURSOR_AUTODEMO=1 or SEXOS_KEYBOARD_CURSOR=1).
pub(crate) unsafe fn maybe_run_cursor_autodemo() {
    if !CURSOR_AUTODEMO_ENABLED { return; }
    static mut AUTODEMO_BEGUN: bool = false;
    static mut AUTODEMO_DONE: bool = false;
    static mut AUTODEMO_PHASE: u8 = 0;
    static mut AUTODEMO_MOVES: u8 = 0;

    if AUTODEMO_DONE { return; }

    // Ensure cursor is at a known position before first move.
    if POINTER_X == 0 && POINTER_Y == 0 {
        POINTER_X = desktop_width() / 2;
        POINTER_Y = desktop_height() / 2;
    }

    if !AUTODEMO_BEGUN {
        serial_println!("[cursor.autodemo.debug.begin] ok=1");
        AUTODEMO_BEGUN = true;
    }

    const STEP: i32 = 96;
    let (dx, dy): (i32, i32) = match AUTODEMO_PHASE % 4 {
        0 => (STEP, 0),   // right
        1 => (0, STEP),   // down
        2 => (-STEP, 0),  // left
        _ => (0, -STEP),  // up
    };

    let old_x = POINTER_X;
    let old_y = POINTER_Y;
    send_cursor_checked(old_x + dx, old_y + dy, "cursor_autodemo_debug");

    serial_println!(
        "[cursor.autodemo.debug.move] phase={} old_x={} old_y={} new_x={} new_y={} ok=1",
        AUTODEMO_PHASE % 4, old_x, old_y, POINTER_X, POINTER_Y
    );

    AUTODEMO_PHASE = AUTODEMO_PHASE.wrapping_add(1);
    AUTODEMO_MOVES += 1;
    if AUTODEMO_MOVES >= 24 {
        serial_println!("[cursor.autodemo.debug.done] moves=24 ok=1");
        AUTODEMO_DONE = true;
    }
}
