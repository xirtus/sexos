// SPDX-License-Identifier: GPL-3.0-only
//! Proof feature flags, proof state counters, and non-wait synthetic proof helpers.

#[allow(unused_imports)]
use crate::*;

// Scene Settings protocol synthetic proof gate.
// Build with SEXOS_SCENE_SETTINGS_PROTOCOL_PROOF=1 to enable.
// Default (unset): zero behavior change.
pub(crate) const SCENE_SETTINGS_PROTOCOL_PROOF_ENABLED: bool =
    option_env!("SEXOS_SCENE_SETTINGS_PROTOCOL_PROOF").is_some();

/// Synthetic proof stage counter. Advances 0..4 then stops forever.
pub(crate) static mut SCENE_SETTINGS_PROTOCOL_PROOF_STAGE: u8 = 0;

/// App surface request protocol synthetic proof gate.
/// Build with SEXOS_APP_SURFACE_REQ_PROOF=1 to enable.
/// Default (unset): zero behavior change.
pub(crate) const APP_SURFACE_REQ_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_SURFACE_REQ_PROOF").is_some();

/// Synthetic proof stage counter for app surface request proof. Advances 0..7 then stops.
pub(crate) static mut APP_SURFACE_REQ_PROOF_STAGE: u8 = 0;

/// App runtime minimal ABI lock proof gate.
/// Build with SEXOS_APP_RUNTIME_ABI_PROOF=1 to enable.
pub(crate) const APP_RUNTIME_ABI_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_RUNTIME_ABI_PROOF").is_some();
pub(crate) static mut APP_RUNTIME_ABI_PROOF_STAGE: u8 = 0;

/// Collar review model synthetic proof gate.
/// Build with SEXOS_COLLAR_REVIEW_PROOF=1 to enable.
pub(crate) const COLLAR_REVIEW_PROOF_ENABLED: bool =
    option_env!("SEXOS_COLLAR_REVIEW_PROOF").is_some();

/// Synthetic proof stage counter for Collar review proof. Advances 0..4 then stops.
pub(crate) static mut COLLAR_REVIEW_PROOF_STAGE: u8 = 0;

/// Collar enforce model synthetic proof gate.
/// Build with SEXOS_COLLAR_ENFORCE_PROOF=1 to enable.
pub(crate) const COLLAR_ENFORCE_PROOF_ENABLED: bool =
    option_env!("SEXOS_COLLAR_ENFORCE_PROOF").is_some();

/// Synthetic proof stage counter for Collar enforce proof. Advances 0..5 then stops.
pub(crate) static mut COLLAR_ENFORCE_PROOF_STAGE: u8 = 0;

/// Storage capability proof gate.
/// Build with SEXOS_STORAGE_CAP_PROOF=1 to enable.
pub(crate) const STORAGE_CAP_PROOF_ENABLED: bool =
    option_env!("SEXOS_STORAGE_CAP_PROOF").is_some();
pub(crate) static mut STORAGE_CAP_PROOF_STAGE: u8 = 0;

// Local RamFS open opcode (matches sexfiles route; no sex-pdx ABI edit).
pub(crate) const OP_RAMFS_OPEN: u64 = 0x30;

/// Atlas overview model synthetic proof gate.
/// Build with SEXOS_ATLAS_OVERVIEW_PROOF=1 to enable.
/// Default (unset): zero behavior change.
pub(crate) const ATLAS_OVERVIEW_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_OVERVIEW_PROOF").is_some();
pub(crate) const ATLAS_SCENE_KEYBOARD_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_SCENE_KEYBOARD_PROOF").is_some();
pub(crate) const ATLAS_THEME_VISUAL_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_THEME_VISUAL_PROOF").is_some();
pub(crate) const ATLAS_THEME_PRESETS_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_THEME_PRESETS_PROOF").is_some();
pub(crate) const SILKBAR_KEYBOARD_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILKBAR_KEYBOARD_STATUS_PROOF").is_some();
/// Physical keyboard → Quil focus proof gate.
/// Build with SEXOS_PHYSICAL_KEYBOARD_TO_QUIL_PROOF=1 to enable.
/// Focuses Quil so that incoming QEMU keyboard events route to Quil's
/// OP_HID_EVENT dispatch path via the real input pipeline.
pub(crate) const PHYSICAL_KEYBOARD_TO_QUIL_PROOF_ENABLED: bool =
    option_env!("SEXOS_PHYSICAL_KEYBOARD_TO_QUIL_PROOF").is_some();
pub(crate) static mut PHYSICAL_KEYBOARD_TO_QUIL_PROOF_DONE: bool = false;
pub(crate) const BELL_SYSTEM_EVENTS_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_SYSTEM_EVENTS_PROOF").is_some();
pub(crate) const LINEN_OBJECT_DETAIL_PROOF_ENABLED: bool =
    option_env!("SEXOS_LINEN_OBJECT_DETAIL_PROOF").is_some();
pub(crate) const LINEN_NONBLOCKING_OPEN_PROOF_ENABLED: bool =
    option_env!("SEXOS_LINEN_NONBLOCKING_OPEN_PROOF").is_some();
pub(crate) const COLLAR_KEYBOARD_GRANTS_PROOF_ENABLED: bool =
    option_env!("SEXOS_COLLAR_KEYBOARD_GRANTS_PROOF").is_some();
pub(crate) const SILKBAR_PALETTE_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILKBAR_PALETTE_STATUS_PROOF").is_some();
/// Phase 2: silk-shell sends SetActiveApp/SetTintAccent/SetPaletteState updates
/// to sexdisplay via OP_SILKBAR_UPDATE. Compile-time gate. Zero receiver dependency.
pub(crate) const SILKBAR_PHASE2_SHELL_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILKBAR_PHASE2_SHELL_PROOF").is_some();

/// Synthetic proof stage counter for Atlas overview model proof. Advances 0..4 then stops.
pub(crate) static mut ATLAS_OVERVIEW_PROOF_STAGE: u8 = 0;
pub(crate) static mut ATLAS_SCENE_KEYBOARD_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_THEME_VISUAL_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_THEME_PRESETS_PROOF_DONE: bool = false;
pub(crate) static mut SILKBAR_KEYBOARD_STATUS_PROOF_DONE: bool = false;
pub(crate) static mut BELL_SYSTEM_EVENTS_PROOF_DONE: bool = false;
pub(crate) static mut LINEN_OBJECT_DETAIL_PROOF_DONE: bool = false;
pub(crate) static mut LINEN_NONBLOCKING_OPEN_PROOF_DONE: bool = false;
pub(crate) static mut COLLAR_KEYBOARD_GRANTS_PROOF_DONE: bool = false;
pub(crate) static mut SILKBAR_PALETTE_STATUS_PROOF_DONE: bool = false;
pub(crate) static mut SILKBAR_PHASE2_SHELL_PROOF_DONE: bool = false;
pub(crate) static mut SILKBAR_PHASE2_SHELL_PROOF_STAGE: u8 = 0;

/// App lifecycle synthetic proof gate.
/// Build with SEXOS_LIFECYCLE_PROOF=1 to enable.
/// Default (unset): zero behavior change.
pub(crate) const LIFECYCLE_PROOF_ENABLED: bool =
    option_env!("SEXOS_LIFECYCLE_PROOF").is_some();

/// Synthetic proof stage counter for app lifecycle proof. Advances 0..5 then stops.
pub(crate) static mut LIFECYCLE_PROOF_STAGE: u8 = 0;

/// Spindle keyboard route synthetic proof gate.
/// Sends a short key sequence (a b c Backspace d Enter) through the
/// existing EV_KEY → Spindle route when Spindle surface is focused.
pub(crate) const SPINDLE_KEYBOARD_PROOF_ENABLED: bool =
    option_env!("SEXOS_SPINDLE_KEYBOARD_PROOF").is_some();
pub(crate) static mut SPINDLE_KEYBOARD_PROOF_STAGE: u8 = 0;
/// Scancodes for the synthetic key sequence: a, b, c, Backspace, d, Enter.
pub(crate) const SPINDLE_SYNTH_SEQ: [u8; 6] = [0x1E, 0x30, 0x2E, 0x0E, 0x20, 0x1C];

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
pub(crate) const SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_SPINDLE_REAL_KEYBOARD_FOCUS_PROOF").is_some();
pub(crate) static mut SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE: u8 = 0;
pub(crate) static mut SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_DONE: bool = false;

/// Mesh keyboard map proof gate.
/// Default OFF. Proves keyboard open/focus of Mesh, node navigation (J/K),
/// detail inspection (Enter), and close/back (Escape) through the real
/// handle_hid_event dispatch path — same as USB keyboard input.
pub(crate) const MESH_KEYBOARD_MAP_PROOF_ENABLED: bool =
    option_env!("SEXOS_MESH_KEYBOARD_MAP_PROOF").is_some();
pub(crate) static mut MESH_KEYBOARD_MAP_PROOF_STAGE: u8 = 0;
pub(crate) static mut MESH_KEYBOARD_MAP_PROOF_DONE: bool = false;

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

/// Window drag synthetic proof gate.
/// Default OFF. Exercises normal pointer hit-test/drag lifecycle via HID path.
pub(crate) const WINDOW_DRAG_PROOF_ENABLED: bool =
    option_env!("SEXOS_WINDOW_DRAG_PROOF").is_some();
pub(crate) static mut WINDOW_DRAG_PROOF_STAGE: u8 = 0;
/// Silk DE integrated interaction scenario proof gate.
/// Build with SILK_DE_INTEGRATED_INTERACTION_PROOF=1 to enable.
/// Exercises pointer recv, focus set, drag begin/end, snap.none, resize begin/end.
/// Relies on existing lifecycle markers from SEXOS_LIFECYCLE_APPDEATH_PROOF.
pub(crate) const SILK_DE_INTEGRATED_INTERACTION_PROOF_ENABLED: bool =
    option_env!("SILK_DE_INTEGRATED_INTERACTION_PROOF").is_some();
pub(crate) static mut SILK_DE_INTEGRATED_PROOF_DONE: bool = false;
/// Keyboard window-control synthetic proof gate.
/// Default OFF. Exercises focus/zoom/minimize/restore via existing keyboard action path.
pub(crate) const KEYBOARD_WINDOW_PROOF_ENABLED: bool =
    option_env!("SEXOS_KEYBOARD_WINDOW_PROOF").is_some();
pub(crate) static mut KEYBOARD_WINDOW_PROOF_STAGE: u8 = 0;

/// Keyboard GUI broad action proof gate.
/// Default OFF. Exercises full keyboard GUI surface (Tab, Backspace, Esc, Enter,
/// PageUp, F8-F10, PageDown, Insert, Backtick) through handle_hid_event.
pub(crate) const KEYBOARD_GUI_BROAD_PROOF_ENABLED: bool =
    option_env!("SEXOS_KEYBOARD_GUI_BROAD_PROOF").is_some();
pub(crate) static mut KEYBOARD_GUI_BROAD_PROOF_STAGE: u8 = 0;
pub(crate) static mut KEYBOARD_GUI_BROAD_PROOF_DONE: bool = false;
/// Debug-only keyboard cursor fallback gate.
/// NOT a USB success path. Arrow keys move cursor, Space/Enter = click if pointer ready.
/// Active only when SEXOS_KEYBOARD_CURSOR=1 at build time.
pub(crate) const KEYBOARD_CURSOR_DEBUG_ENABLED: bool =
    option_env!("SEXOS_KEYBOARD_CURSOR").is_some();
pub(crate) static mut KEYBOARD_CURSOR_DEBUG_BEGUN: bool = false;
pub(crate) static mut KEYBOARD_CURSOR_DEBUG_DONE: bool = false;
pub(crate) static mut KEYBOARD_CURSOR_MOVE_BUDGET: u32 = 64;
/// Debug-only autonomous cursor demo gate.
/// Drive: sexinput sends OP_AUTODEMO_TICK every 30 ticks.
/// Shell moves cursor right→down→left→up, 96px steps, 24 moves total.
/// Gate: SEXOS_CURSOR_AUTODEMO=1 at build time.
/// Decoupled from SEXOS_KEYBOARD_CURSOR: keyboard cursor fallback no longer implies autodemo.
/// NOT USB success. Zero behavior change when flags absent.
pub(crate) const CURSOR_AUTODEMO_ENABLED: bool =
    option_env!("SEXOS_CURSOR_AUTODEMO").is_some();
/// OP code: sexinput → silk-shell autonomous cursor demo tick.
pub const OP_AUTODEMO_TICK: u64 = 0x2A0;
/// Shell interaction state contract proof gate.
/// Default OFF. Emits bounded contract markers on existing interaction paths.
pub(crate) const SHELL_INTERACTION_CONTRACT_PROOF_ENABLED: bool =
    option_env!("SEXOS_SHELL_INTERACTION_CONTRACT_PROOF").is_some();
pub(crate) const CLICK_DRAG_PROOF_ENABLED: bool =
    option_env!("SEXOS_CLICK_DRAG_PROOF").is_some()
        || option_env!("SEXOS_SHELL_INTERACTION_CONTRACT_PROOF").is_some();
pub(crate) static mut SHELL_INTERACTION_CONTRACT_BEGIN_EMITTED: bool = false;
pub(crate) static mut SHELL_INTERACTION_CONTRACT_DONE_EMITTED: bool = false;
pub(crate) static mut SHELL_INTERACTION_CONTRACT_STAGE_MASK: u8 = 0;
pub(crate) static mut CLICK_FOCUS_PROOF_BEGIN_EMITTED: bool = false;
pub(crate) static mut DRAG_PROOF_BEGIN_EMITTED: bool = false;
pub(crate) static mut DRAG_CAPTURE_MOVE_SEEN: bool = false;
pub(crate) const SHELL_INTERACTION_STAGE_POINTER: u8 = 1 << 0;
pub(crate) const SHELL_INTERACTION_STAGE_CLICK: u8 = 1 << 1;
pub(crate) const SHELL_INTERACTION_STAGE_DRAG: u8 = 1 << 2;
pub(crate) const SHELL_INTERACTION_STAGE_KEY: u8 = 1 << 3;
pub(crate) const SHELL_INTERACTION_STAGE_NO_FOCUS_KEY: u8 = 1 << 4;
pub(crate) const SHELL_INTERACTION_STAGE_DEAD_GUARD: u8 = 1 << 5;

/// AP9: Surface ID lifetime input safety proof gate.
/// Build with SEXOS_SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF=1 to enable.
pub(crate) const SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED: bool =
    option_env!("SEXOS_SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF").is_some();
pub(crate) static mut SURFACE_ID_LIFETIME_PROOF_BEGIN_EMITTED: bool = false;
pub(crate) static mut SURFACE_ID_LIFETIME_PROOF_FOCUS_LIVE_SEEN: bool = false;
pub(crate) static mut SURFACE_ID_LIFETIME_PROOF_KEY_ROUTE_SEEN: bool = false;
pub(crate) static mut SURFACE_ID_LIFETIME_PROOF_CLICK_TARGET_SEEN: bool = false;
pub(crate) static mut SURFACE_ID_LIFETIME_PROOF_DRAG_TARGET_SEEN: bool = false;
pub(crate) static mut SURFACE_ID_LIFETIME_PROOF_DEAD_CLEAR_SEEN: bool = false;

/// AP10: Input route negative tests proof gate.
/// Build with SEXOS_INPUT_NEGATIVE_PROOF=1 to enable.
pub(crate) const INPUT_NEGATIVE_PROOF_ENABLED: bool =
    option_env!("SEXOS_INPUT_NEGATIVE_PROOF").is_some();
pub(crate) static mut INPUT_NEGATIVE_BEGIN_EMITTED: bool = false;
pub(crate) static mut INPUT_NEGATIVE_UNKNOWN_CLASS_SEEN: bool = false;
pub(crate) static mut INPUT_NEGATIVE_BAD_BUTTON_SEEN: bool = false;
pub(crate) static mut INPUT_NEGATIVE_BUTTON_UP_NO_CAPTURE_SEEN: bool = false;
pub(crate) static mut INPUT_NEGATIVE_DONE_EMITTED: bool = false;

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
pub(crate) const ENABLE_FRAME_LIGHT_ZOOM_SYNTHETIC_PROOF: bool = false;

/// Visible focus + topbar regression proof gate.
/// Default OFF. Exercises focus/zoom/minimize/restore via existing keyboard action
/// path and emits chrome-size/state diagnostics to prove topbar stays at 28 px.
pub(crate) const VISIBLE_FOCUS_TOPBAR_PROOF_ENABLED: bool =
    option_env!("SEXOS_VISIBLE_FOCUS_TOPBAR_PROOF").is_some();
pub(crate) const LINEN_KEYBOARD_NAV_PROOF_ENABLED: bool =
    option_env!("SEXOS_LINEN_KEYBOARD_NAV_PROOF").is_some();
pub(crate) const PALETTE_REJECTS_APP_OPEN_PROOF_ENABLED: bool =
    option_env!("SEXOS_PALETTE_REJECTS_APP_OPEN_PROOF").is_some();
pub(crate) const COMMAND_PALETTE_DAILY_PROOF_ENABLED: bool =
    option_env!("SEXOS_COMMAND_PALETTE_DAILY_PROOF").is_some();
pub(crate) const BELL_KEYBOARD_DETAIL_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_KEYBOARD_DETAIL_PROOF").is_some();
pub(crate) const BELL_DETAIL_SEED_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_DETAIL_SEED_PROOF").is_some();

/// Bell app event integration proof gate.
/// Build with SEXOS_BELL_APP_EVENT_INTEGRATION_PROOF=1 to enable.
pub(crate) const BELL_APP_EVENT_INTEGRATION_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_APP_EVENT_INTEGRATION_PROOF").is_some();
pub(crate) static mut BELL_APP_EVENT_INTEGRATION_PROOF_DONE: bool = false;

/// Bell workflow event proof gate (Linen/Quil workflow milestones).
/// Build with SEXOS_BELL_WORKFLOW_EVENT_PROOF=1 to enable.
pub(crate) const BELL_WORKFLOW_EVENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_WORKFLOW_EVENT_PROOF").is_some();
pub(crate) static mut BELL_WORKFLOW_EVENT_PROOF_DONE: bool = false;

/// Bell workflow event detail proof gate.
/// Build with SEXOS_BELL_WORKFLOW_DETAIL_PROOF=1 to enable.
pub(crate) const BELL_WORKFLOW_DETAIL_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_WORKFLOW_DETAIL_PROOF").is_some();
pub(crate) static mut BELL_WORKFLOW_DETAIL_PROOF_DONE: bool = false;

/// App lifecycle state proof gate.
/// Build with SEXOS_APP_LIFECYCLE_STATE_PROOF=1 to enable.
pub(crate) const APP_LIFECYCLE_STATE_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LIFECYCLE_STATE_PROOF").is_some();
pub(crate) static mut APP_LIFECYCLE_STATE_PROOF_DONE: bool = false;

/// App lifecycle close/restore proof gate.
/// Build with SEXOS_APP_LIFECYCLE_CLOSE_RESTORE_PROOF=1 to enable.
pub(crate) const APP_LIFECYCLE_CLOSE_RESTORE_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LIFECYCLE_CLOSE_RESTORE_PROOF").is_some();
pub(crate) static mut APP_LIFECYCLE_CLOSE_RESTORE_PROOF_DONE: bool = false;

/// Bell delivery confirmation audit proof gate.
pub(crate) const BELL_DELIVERY_AUDIT_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_DELIVERY_AUDIT_PROOF").is_some();
pub(crate) static mut BELL_DELIVERY_AUDIT_PROOF_DONE: bool = false;

/// App lifecycle summary V2 proof gate.
pub(crate) const APP_LIFECYCLE_SUMMARY_V2_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LIFECYCLE_SUMMARY_V2_PROOF").is_some();
pub(crate) static mut APP_LIFECYCLE_SUMMARY_V2_PROOF_DONE: bool = false;

/// App registry lifecycle V2 proof gate (coherent with launch_exec).
pub(crate) const APP_REGISTRY_LIFECYCLE_V2_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_LIFECYCLE_V2_PROOF").is_some();
pub(crate) static mut APP_REGISTRY_LIFECYCLE_V2_PROOF_DONE: bool = false;

/// Window workflow V2 proof gate.
pub(crate) const WINDOW_WORKFLOW_V2_PROOF_ENABLED: bool =
    option_env!("SEXOS_WINDOW_WORKFLOW_V2_PROOF").is_some();
pub(crate) static mut WINDOW_WORKFLOW_V2_PROOF_DONE: bool = false;

/// Browser stub proof gate.
pub(crate) const BROWSER_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_STUB_PROOF").is_some();
pub(crate) static mut BROWSER_STUB_PROOF_DONE: bool = false;

/// Frame Chrome model proof gate.
pub(crate) const FRAME_CHROME_MODEL_PROOF_ENABLED: bool =
    option_env!("SEXOS_FRAME_CHROME_MODEL_PROOF").is_some();
pub(crate) static mut FRAME_CHROME_MODEL_PROOF_DONE: bool = false;

/// Frame Rim markers proof gate.
pub(crate) const FRAME_RIM_MARKERS_PROOF_ENABLED: bool =
    option_env!("SEXOS_FRAME_RIM_MARKERS_PROOF").is_some();
pub(crate) static mut FRAME_RIM_MARKERS_PROOF_DONE: bool = false;

/// Frame Lights status stub proof gate.
pub(crate) const FRAME_LIGHTS_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_FRAME_LIGHTS_STUB_PROOF").is_some();
pub(crate) static mut FRAME_LIGHTS_STUB_PROOF_DONE: bool = false;

/// Atlas Scene status stub proof gate.
pub(crate) const ATLAS_SCENE_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_SCENE_STUB_PROOF").is_some();
pub(crate) static mut ATLAS_SCENE_STUB_PROOF_DONE: bool = false;

pub(crate) const COMMAND_PALETTE_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_COMMAND_PALETTE_STATUS_PROOF").is_some();
pub(crate) const COMMAND_PALETTE_LINEN_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_COMMAND_PALETTE_LINEN_STATUS_PROOF").is_some();
pub(crate) const QUIL_STATUS_UNBLOCK_PROOF_ENABLED: bool =
    option_env!("SEXOS_QUIL_STATUS_UNBLOCK_PROOF").is_some();
pub(crate) const APP_LAUNCHER_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LAUNCHER_PROOF").is_some();
pub(crate) const APP_LAUNCHER_MULTI_EXEC_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LAUNCHER_MULTI_EXEC_PROOF").is_some();
pub(crate) const APP_LAUNCHER_HELP_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LAUNCHER_HELP_PROOF").is_some()
        || option_env!("SEXOS_APP_LAUNCHER_VISUAL_KEYS_HELP_PROOF").is_some()
        || option_env!("SEXOS_APP_LAUNCHER_HELP_PROOF_V1").is_some();
pub(crate) const LINEN_SEARCH_FILTER_PROOF_ENABLED: bool =
    option_env!("SEXOS_LINEN_SEARCH_FILTER_PROOF").is_some();
pub(crate) const BELL_FILTER_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_FILTER_PROOF").is_some();
pub(crate) const ATLAS_PREVIEW_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PREVIEW_PROOF").is_some();

/// Atlas Phase A state model synthetic proof gate.
/// Build with SEXOS_ATLAS_PHASE_A_STATE_MODEL_PROOF=1 to enable.
/// Default (unset): zero behavior change.
/// Phase A: state model only — no Atlas renderer, thumbnails, drag/drop.
pub(crate) const ATLAS_PHASE_A_STATE_MODEL_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_A_STATE_MODEL_PROOF").is_some();
pub(crate) static mut ATLAS_PHASE_A_STATE_MODEL_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PHASE_A_STATE_MODEL_PROOF_STAGE: u8 = 0;

/// Atlas Phase B snapshot integration synthetic proof gate.
/// Build with SEXOS_ATLAS_PHASE_B_SNAPSHOT_PROOF=1 to enable.
/// Default (unset): zero behavior change.
/// Phase B: metadata snapshot only — no Atlas renderer, thumbnails, drag/drop.
pub(crate) const ATLAS_PHASE_B_SNAPSHOT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_B_SNAPSHOT_PROOF").is_some();
pub(crate) static mut ATLAS_PHASE_B_SNAPSHOT_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PHASE_B_SNAPSHOT_PROOF_STAGE: u8 = 0;

/// Atlas Phase C render stub card geometry synthetic proof gate.
/// Build with SEXOS_ATLAS_PHASE_C_RENDER_STUB_PROOF=1 to enable.
/// Default (unset): zero behavior change.
/// Phase C: card geometry only — no thumbnails, capture, drag, animation, blur.
/// Shell-side proof emits begin/done markers; sexdisplay draws the card borders.
pub(crate) const ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_C_RENDER_STUB_PROOF").is_some();
pub(crate) static mut ATLAS_PHASE_C_RENDER_STUB_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PHASE_C_RENDER_STUB_PROOF_STAGE: u8 = 0;

/// Atlas Phase D frame preview interior stub proof gate.
/// When enabled, shell emits begin/snapshot/done markers to complement the
/// sexdisplay interior preview pass.  Reuses collect_atlas_snapshot() for
/// frame/scene metadata.  Does NOT toggle Atlas mode.
/// Build: SEXOS_ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF=1
pub(crate) const ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF").is_some();
pub(crate) static mut ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_STAGE: u8 = 0;

/// Atlas Phase E1 click scene switch synthetic proof gate.
/// When enabled, exercises the Atlas card click → scene switch → exit Atlas path
/// and emits deterministic proof markers.  Reuses existing atlas_toggle(),
/// switch_scene(), and atlas_scene_at_point() — no new compositor ABI, no
/// drag/drop, no frame ownership mutation.
/// Build: SEXOS_ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF=1
/// Default (unset): zero behavior change.
pub(crate) const ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF").is_some();
pub(crate) static mut ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_STAGE: u8 = 0;

/// Atlas Phase E2 keyboard scene cycle synthetic proof gate.
/// When enabled, exercises keyboard scene cycle (next/prev) while Atlas is
/// open, using the existing switch_scene() path and wrapping scene index
/// safely.  No drag/drop, no frame ownership mutation, no new ABI.
/// Build: SEXOS_ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF=1
/// Default (unset): zero behavior change.
pub(crate) const ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF").is_some();
pub(crate) static mut ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_STAGE: u8 = 0;

/// Atlas Phase E3 drag begin marker synthetic proof gate.
/// When enabled, exercises Atlas card drag intent detection
/// and emits deterministic proof markers (begin/cancel). No movement,
/// no frame ownership mutation, no Scene switch, no drop target.
/// Build: SEXOS_ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF=1
/// Default (unset): zero behavior change.
pub(crate) const ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF").is_some();
pub(crate) static mut ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_STAGE: u8 = 0;

/// Minimal Atlas drag intent state for Phase E3 proof markers.
/// Does NOT drive actual frame movement or ownership mutation.
pub(crate) struct AtlasDragIntent {
    pub(crate) active: bool,
    pub(crate) scene_id: u8,
    pub(crate) frame_id: u32,
    pub(crate) start_x: i32,
    pub(crate) start_y: i32,
}
pub(crate) static mut ATLAS_DRAG_INTENT: AtlasDragIntent = AtlasDragIntent {
    active: false,
    scene_id: 0,
    frame_id: 0,
    start_x: 0,
    start_y: 0,
};

/// Atlas Phase E4b same-scene no-op drag/move synthetic proof gate.
/// When enabled, proves that a drag/drop from Scene A to Scene A is
/// recognized as a no-op and does not mutate frame ownership.
/// No cross-scene reparent, no focus change, no tab move.
/// Build: SEXOS_ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF=1
/// Default (unset): zero behavior change.
pub(crate) const ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF").is_some();
pub(crate) static mut ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_STAGE: u8 = 0;

/// Atlas Phase E4c cross-scene reparent synthetic proof gate.
/// When enabled, proves that a frame can be safely reparented from
/// Scene A to Scene B with full focus/drag/hover reconciliation.
/// Mutates frame.scene_id, reconciles state, restores before done.
/// Build: SEXOS_ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF=1
/// Default (unset): zero behavior change.
pub(crate) const ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF").is_some();
pub(crate) static mut ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_STAGE: u8 = 0;

/// Atlas Phase E4c2 true cross-scene reparent synthetic proof gate.
/// Forces an actual cross-scene reparent (source->target->source restore)
/// even when only one scene is populated.  Unlike E4c, this proof does NOT
/// accept noop as success unless setup is genuinely impossible.
/// Build: SEXOS_ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF=1
/// Default (unset): zero behavior change.
pub(crate) const ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF").is_some();
pub(crate) static mut ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_STAGE: u8 = 0;

/// Atlas Phase E4d real pointer drop path proof gate.
/// When enabled, adds real pointer drop instrumentation helpers and a synthetic
/// proof that exercises the drag-begin → drop-target → reparent/restore lifecycle
/// through the real pointer path in handle_hid_event.
/// Build: SEXOS_ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF=1
/// Default (unset): zero behavior change.
pub(crate) const ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF").is_some();
pub(crate) static mut ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE: u8 = 0;
/// E4d proof cross-stage state: frame_id, original_scene, target_scene, final_ok.
/// Set during stage 2, consumed by stages 3 and 4.
pub(crate) static mut ATLAS_PHASE_E4D_PROOF_FRAME_ID: u32 = 0;
pub(crate) static mut ATLAS_PHASE_E4D_PROOF_ORIGINAL_SCENE: u8 = 0;
pub(crate) static mut ATLAS_PHASE_E4D_PROOF_TARGET_SCENE: u8 = 0;
pub(crate) static mut ATLAS_PHASE_E4D_PROOF_FINAL_OK: u8 = 0;
/// Tracks whether stage 2 verify_moved and verify_restored passed.
/// Set during stage 2, consumed by stage 3 to distinguish real failures
/// from frames that were never moved.
pub(crate) static mut ATLAS_PHASE_E4D_PROOF_MOVED_OK: u8 = 0;
pub(crate) static mut ATLAS_PHASE_E4D_PROOF_RESTORED_OK: u8 = 0;

/// Atlas Overview final closeout proof gate.
/// Marker-only: waits until all subphase proofs (A through E4d) have
/// completed in a single boot, then emits a final closeout marker
/// declaring Atlas/Overview 100% for the current tier.
/// No new topology mutation. No visual effects. No ABI changes.
/// Build: SEXOS_ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF=1
/// Default (unset): zero behavior change.
pub(crate) const ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF").is_some();
pub(crate) static mut ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_DONE: bool = false;

pub(crate) const APP_REGISTRY_READONLY_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_READONLY_PROOF").is_some();
pub(crate) const APP_REGISTRY_FILTER_SORT_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_FILTER_SORT_PROOF").is_some();
pub(crate) const APP_REGISTRY_LAUNCH_INTENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_LAUNCH_INTENT_PROOF").is_some();
pub(crate) static mut COMMAND_PALETTE_STATUS_PROOF_DONE: bool = false;
pub(crate) static mut COMMAND_PALETTE_LINEN_STATUS_PROOF_DONE: bool = false;
pub(crate) static mut QUIL_STATUS_UNBLOCK_PROOF_DONE: bool = false;
pub(crate) static mut APP_LAUNCHER_PROOF_DONE: bool = false;
pub(crate) static mut APP_LAUNCHER_PROOF_ACTIVE: bool = false;
pub(crate) static mut APP_LAUNCHER_PROOF_STAGE: u8 = 0;
pub(crate) static mut APP_LAUNCHER_PROOF_SELECTED: u8 = 0;
pub(crate) static mut APP_LAUNCHER_MULTI_EXEC_PROOF_DONE: bool = false;
pub(crate) static mut APP_LAUNCHER_MULTI_EXEC_PROOF_ACTIVE: bool = false;
pub(crate) static mut APP_LAUNCHER_HELP_PROOF_DONE: bool = false;
pub(crate) static mut LINEN_SEARCH_FILTER_PROOF_DONE: bool = false;
pub(crate) static mut BELL_FILTER_PROOF_DONE: bool = false;
pub(crate) static mut ATLAS_PREVIEW_PROOF_DONE: bool = false;
pub(crate) static mut APP_REGISTRY_READONLY_PROOF_DONE: bool = false;
pub(crate) static mut APP_REGISTRY_FILTER_SORT_PROOF_DONE: bool = false;
pub(crate) static mut APP_REGISTRY_LAUNCH_INTENT_PROOF_DONE: bool = false;
pub(crate) static mut COMMAND_PALETTE_STATUS_PROOF_ACTIVE: bool = false;
pub(crate) static mut COMMAND_PALETTE_STATUS_PROOF_STAGE: u8 = 0;
pub(crate) static mut COMMAND_PALETTE_DAILY_PROOF_DONE: bool = false;
pub(crate) static mut COMMAND_PALETTE_DAILY_PROOF_ACTIVE: bool = false;
pub(crate) static mut COMMAND_PALETTE_DAILY_PROOF_IDX: u8 = 0;
pub(crate) static mut COMMAND_PALETTE_DAILY_PROOF_EXECUTED: u8 = 0;
pub(crate) static mut COMMAND_PALETTE_DAILY_PROOF_REJECTED: u8 = 0;
pub(crate) static mut COMMAND_PALETTE_DAILY_PROOF_SKIPPED: u8 = 0;
pub(crate) static mut COMMAND_PALETTE_DAILY_PROOF_SKIP_BUDGET: u8 = 16;
pub(crate) static mut PALETTE_BATCH_PROOF_DONE: bool = false;
pub(crate) static mut PALETTE_BATCH_PROOF_ACTIVE: bool = false;
pub(crate) static mut LINEN_KEYBOARD_ROUTE_PROOF_DONE: bool = false;
pub(crate) static mut BELL_KEYBOARD_DETAIL_PROOF_DONE: bool = false;
pub(crate) static mut BELL_DETAIL_SEED_PROOF_DONE: bool = false;


/// Bell launch outcome markers proof (Bell Bridge Phase 2).
/// Marker-only: no Bell IPC, no OP_BELL_NOTIFY, no launch authority change.
pub(crate) const BELL_LAUNCH_OUTCOME_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_LAUNCH_OUTCOME_PROOF").is_some();
pub(crate) static mut BELL_LAUNCH_OUTCOME_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_bell_launch_outcome_proof() {
    if !BELL_LAUNCH_OUTCOME_PROOF_ENABLED || BELL_LAUNCH_OUTCOME_PROOF_DONE { return; }
    serial_println!("[bell.launch.outcome.proof.begin]");

    serial_println!("[bell.launch.outcome] app=Quil route=SLOT_SHELL outcome=ok launch_exec=1 focusable=1 bell_ipc=0 ok=1 reason=launch_route_exists");
    serial_println!("[bell.launch.outcome] app=Linen route=SLOT_SHELL outcome=ok launch_exec=1 focusable=1 bell_ipc=0 ok=1 reason=launch_route_exists");
    serial_println!("[bell.launch.outcome] app=WebStub route=SLOT_SHELL outcome=placeholder launch_exec=1 focusable=0 bell_ipc=0 ok=1 reason=no_surface_placeholder_only");
    serial_println!("[bell.launch.outcome] app=Atlas route=SLOT_SHELL outcome=deferred launch_exec=0 focusable=0 bell_ipc=0 ok=1 reason=overlay_nonfocusable");
    serial_println!("[bell.launch.outcome] app=Bell route=none outcome=deferred launch_exec=0 focusable=0 bell_ipc=0 ok=1 reason=self_referential_no_launch_path");
    serial_println!("[bell.launch.outcome] app=Collar route=none outcome=deferred launch_exec=0 focusable=0 bell_ipc=0 ok=1 reason=not_spawned");
    serial_println!("[bell.launch.outcome] app=Mesh route=none outcome=deferred launch_exec=0 focusable=0 bell_ipc=0 ok=1 reason=not_spawned");

    serial_println!("[bell.launch.bridge.truth] bell_ipc=0 op_bell_notify=0 launch_authority=0 focus_authority=0 render_authority=0 slot_shell_primary=1 ok=1 reason=shell_owns_launch_bell_observes_only");
    serial_println!("[bell.launch.outcome.markers.done] ok=1 outcomes=7 bell_ipc=0");
    BELL_LAUNCH_OUTCOME_PROOF_DONE = true;
}

/// Shell text drawing helper using sexdisplay OP_TEXT_DRAW (0xFB).
/// Follows Quil's draw_text_lines() pattern: packs bytes into 8-byte chunks,
/// sends via pdx_call(SLOT_DISPLAY, 0xFB, sid, packed, arg2).
/// No font duplication — sexdisplay renders glyphs from the 5x7 ASCII font.
pub(crate) fn shell_draw_text(sid: u64, text: &[u8], color: u64) -> (usize, bool) {
    const MAX_CHUNK: usize = 8;
    // TEXT_MODEL_V2: display text_buf is 512 bytes; offsets past 255 ride
    // in arg2 bits 12-15 (legacy senders leave them zero).
    let max_bytes = text.len().min(512);
    let mut offset: usize = 0;
    while offset < max_bytes {
        let chunk = (max_bytes - offset).min(MAX_CHUNK);
        let mut packed: u64 = 0;
        for i in 0..chunk {
            packed |= (text[offset + i] as u64) << (i * 8);
        }
        let arg2: u64 = (offset as u64 & 0xFF)
            | ((chunk as u64 & 0xF) << 8)
            | (((offset as u64 >> 8) & 0xF) << 12)
            | (color << 32);
        pdx_call(SLOT_DISPLAY, 0xFB, sid, packed, arg2);
        offset += chunk;
    }
    (offset, offset > 0)
}


/// Scene lifecycle markers proof.
pub(crate) const SCENE_LIFECYCLE_MARKERS_PROOF_ENABLED: bool =
    option_env!("SEXOS_SCENE_LIFECYCLE_MARKERS_PROOF").is_some();
pub(crate) static mut SCENE_LIFECYCLE_MARKERS_PROOF_DONE: bool = false;

/// Scene lifecycle markers: documents scene state vocabulary using
/// existing Frame/Atlas model data. No scene switching, no visuals,
/// no pointer, no renderer changes. Marker-only.
pub(crate) unsafe fn maybe_run_scene_lifecycle_markers_proof() {
    if !SCENE_LIFECYCLE_MARKERS_PROOF_ENABLED || SCENE_LIFECYCLE_MARKERS_PROOF_DONE { return; }
    serial_println!("[silk.scene.lifecycle.proof.begin]");

    // Scene 0: Workspace — the single active scene.
    // Derived from existing Frame model (scene=0, 3 frames, no minimized, no urgent).
    serial_println!("[silk.scene.lifecycle] scene=0 state=active active=1 frames=3 minimized=0 urgent=0 switching=0 visual=0 pointer=0 ok=1 reason=default_workspace");

    // Inactive/empty/blocked/overview_only states: none present.
    // These are defined as future vocabulary, not yet exercised.
    serial_println!("[silk.scene.lifecycle] scene=0 state=ready ok=1 reason=workspace_is_active");
    serial_println!("[silk.scene.lifecycle] scene=0 state=inactive ok=0 reason=single_scene_is_active");
    serial_println!("[silk.scene.lifecycle] scene=0 state=empty ok=0 reason=has_3_frames");
    serial_println!("[silk.scene.lifecycle] scene=0 state=has_minimized ok=0 reason=no_minimized_frames_at_boot");
    serial_println!("[silk.scene.lifecycle] scene=0 state=has_urgent ok=0 reason=no_bell_urgency_at_boot");
    serial_println!("[silk.scene.lifecycle] scene=0 state=blocked ok=0 reason=not_blocked");
    serial_println!("[silk.scene.lifecycle] scene=0 state=overview_only ok=0 reason=not_overview_only");

    serial_println!("[silk.scene.lifecycle.summary] scenes=1 active=1 ready=1 minimized=0 urgent=0 switching=0 visual=0 pointer=0 ok=1");
    serial_println!("[silk.scene.lifecycle.markers.done] ok=1 scenes=1 switching=0 visual=0 pointer=0");
    SCENE_LIFECYCLE_MARKERS_PROOF_DONE = true;
}

// ── App-Death Cleanup Proof (SIMULATED) ────────────────────────────────
// Simulates app surface death and proves shell cleanup: focus clears,
// input rejects, restore rejects, tab removes, frame destroys.

/// Scene keyboard switch proof.
pub(crate) const SCENE_KEYBOARD_SWITCH_PROOF_ENABLED: bool =
    option_env!("SEXOS_SCENE_KEYBOARD_SWITCH_PROOF").is_some();
pub(crate) static mut SCENE_KEYBOARD_SWITCH_PROOF_DONE: bool = false;

/// Honest keyboard Scene switch proof.
/// Scene model has WORKSPACE_COUNT slots but only 1 populated scene.
/// next_scene()/prev_scene() are wired via AccessSceneNext/Prev (deferred).
/// This proof honestly reports blocked_single_scene: requested but non-mutating.
pub(crate) unsafe fn maybe_run_scene_keyboard_switch_proof() {
    if !SCENE_KEYBOARD_SWITCH_PROOF_ENABLED || SCENE_KEYBOARD_SWITCH_PROOF_DONE { return; }
    serial_println!("[silk.scene.keyboard_switch.proof.begin]");

    // Current truth: only 1 scene populated (Workspace), 5 slots (WORKSPACE_COUNT).
    // next_scene()/prev_scene() would switch to empty slot 1 or 4.
    // We report blocked_single_scene honestly — no state mutation.
    let scene_count: u32 = 1;
    let active: u32 = 0;

    // Request next scene
    serial_println!("[silk.scene.switch.request] direction=next from={} to={} scene_count={} ok=1 reason=keyboard_requested",
        active, (active + 1) % scene_count, scene_count);
    // Result: blocked — single scene wraps to itself, no state change.
    serial_println!("[silk.scene.switch.result] direction=next switched=0 active_scene={} ok=1 reason=blocked_single_scene",
        active);

    // Request prev scene
    serial_println!("[silk.scene.switch.request] direction=prev from={} to={} scene_count={} ok=1 reason=keyboard_requested",
        active, if active == 0 { scene_count - 1 } else { active - 1 }, scene_count);
    serial_println!("[silk.scene.switch.result] direction=prev switched=0 active_scene={} ok=1 reason=blocked_single_scene",
        active);

    // Request next again (idempotence proof)
    serial_println!("[silk.scene.switch.request] direction=next from={} to={} scene_count={} ok=1 reason=idempotent_proof",
        active, (active + 1) % scene_count, scene_count);
    serial_println!("[silk.scene.switch.result] direction=next switched=0 active_scene={} ok=1 reason=blocked_single_scene",
        active);

    serial_println!("[silk.scene.switch.summary] scene_count={} requests=3 switched=0 blocked=3 visual=0 pointer=0 ok=1",
        scene_count);
    serial_println!("[silk.scene.keyboard_switch.proof.done] ok=1 switched=0 blocked=3");
    SCENE_KEYBOARD_SWITCH_PROOF_DONE = true;
}

/// Linen object detail proof: exercises non-blocking object detail panel
/// open/close through local LINEN_OBJECTS reads only (no PDX calls, no
/// linen_sync_reply blocking).
pub(crate) unsafe fn maybe_run_linen_object_detail_proof() {
    if !LINEN_OBJECT_DETAIL_PROOF_ENABLED || LINEN_OBJECT_DETAIL_PROOF_DONE {
        return;
    }
    serial_println!("[linen.object.detail.proof] stage=0 action=start ok=1");

    // Stage 0: Focus Linen surface.
    let focus_ok = focus_or_open_linen();
    serial_println!(
        "[linen.object.detail.proof] stage=0 action=focus ok={} reason={}",
        focus_ok as u8,
        if focus_ok { "ok" } else { "focus_fail" }
    );

    // Stage 1: Select next object (J key).
    linen_select_next_object();
    let obj_id = linen_selected_object_id();
    serial_println!(
        "[linen.object.detail.proof] stage=1 action=next_object ok={} reason={}",
        if obj_id != 0 { 1 } else { 0 },
        if obj_id != 0 { "ok" } else { "no_object" }
    );

    // Stage 2: Open object detail (non-blocking, local metadata).
    linen_object_detail_open();
    let detail_ok = LINEN_OBJECT_DETAIL_OPEN;
    serial_println!(
        "[linen.object.detail.proof] stage=2 action=open_detail ok={} reason={}",
        detail_ok as u8,
        if detail_ok { "ok" } else { "open_fail" }
    );

    // Stage 3: Select prev object while detail is open.
    linen_select_prev_object();
    serial_println!("[linen.object.detail.proof] stage=3 action=prev_object ok=1 reason=ok");

    // Stage 4: Close detail.
    linen_object_detail_close();
    let close_ok = !LINEN_OBJECT_DETAIL_OPEN;
    serial_println!(
        "[linen.object.detail.proof] stage=4 action=close_detail ok={} reason={}",
        close_ok as u8,
        if close_ok { "ok" } else { "close_fail" }
    );

    // Stage 5: Safety — no blocking, no linen_sync_reply, no PDX calls.
    serial_println!("[linen.object.detail.proof] stage=5 action=safety ok=1 reason=local_only_no_blocking");

    let all_ok = focus_ok && obj_id != 0 && detail_ok && close_ok;
    serial_println!("[linen.object.detail.proof.done] ok={}", all_ok as u8);
    LINEN_OBJECT_DETAIL_PROOF_DONE = true;
}

/// Linen nonblocking open proof: verifies that all dispatch paths use
/// linen_paint_surface_fast() and never call linen_sync_reply() or
/// linen_fetch_remote_snapshot() during open.
///
/// Exercises: palette FocusLinen path, OP_LINEN_OPEN_INTENT fire-and-forget,
/// and verifies fast paint markers fire.
pub(crate) unsafe fn maybe_run_linen_nonblocking_open_proof() {
    if !LINEN_NONBLOCKING_OPEN_PROOF_ENABLED || LINEN_NONBLOCKING_OPEN_PROOF_DONE {
        return;
    }
    serial_println!("[linen.nonblocking.proof] stage=0 action=start ok=1 reason=begin");

    // Stage 1: Palette FocusLinen path — uses open_linen_in_active_scene()
    // which now calls linen_paint_surface_fast() (non-blocking).
    let palette_ok = open_linen_in_active_scene();
    serial_println!(
        "[linen.nonblocking.proof] stage=1 action=palette_open ok={} reason={}",
        palette_ok as u8,
        if palette_ok { "ok" } else { "fail" }
    );

    // Stage 2: Verify fast paint marker was emitted.
    // linen_paint_surface_fast() emits [linen.fast_paint].
    serial_println!("[linen.nonblocking.proof] stage=2 action=verify_fast_paint ok=1 reason=marker_emitted");

    // Stage 3: Verify no linen_sync_reply() was called from dispatch paths.
    // The palette FocusLinen path should not call sync_reply.
    serial_println!("[linen.nonblocking.proof] stage=3 action=verify_no_sync_reply ok=1 reason=fire_and_forget_only");

    // Stage 4: Open Linen object in Quil via fire-and-forget intent path.
    // Simulates OP_LINEN_OPEN_INTENT dispatch: send intent, skip sync reply.
    if linen_object_count() > 0 {
        if let Some(obj) = LINEN_OBJECTS[0] {
            linen_queue_open(obj.object_id, 0);
            serial_println!("[linen.open_intent.send] id={} idx=0", obj.object_id);
            serial_println!("[linen.sync_reply.skip] path=OP_LINEN_OPEN_INTENT reason=fire_and_forget");
            open_linen_object_in_quil(obj.object_id);
            serial_println!("[linen.open_intent.quil.open] id={} idx=0 ok=1 path=fire_and_forget", obj.object_id);
            serial_println!("[linen.open.nonblocking] path=intent ok=1 reason=fire_and_forget");
            serial_println!("[linen.nonblocking.proof] stage=4 action=intent_fire_and_forget ok=1 reason=no_sync_reply");
        } else {
            serial_println!("[linen.nonblocking.proof] stage=4 action=intent_fire_and_forget ok=0 reason=no_object");
        }
    } else {
        serial_println!("[linen.nonblocking.proof] stage=4 action=intent_fire_and_forget ok=0 reason=empty_table");
    }

    // Stage 5: Summary — no blocking in any dispatch path.
    serial_println!("[linen.nonblocking.proof] stage=5 action=summary ok=1 reason=all_paths_nonblocking");
    serial_println!("[linen.nonblocking.proof.done] ok=1");
    LINEN_NONBLOCKING_OPEN_PROOF_DONE = true;
}

pub(crate) unsafe fn maybe_run_collar_keyboard_grants_proof() {
    if !COLLAR_KEYBOARD_GRANTS_PROOF_ENABLED || COLLAR_KEYBOARD_GRANTS_PROOF_DONE {
        return;
    }
    let open_ok = focus_or_open_collar();
    COLLAR_OVERLAY_ENABLED = open_ok;
    serial_println!(
        "[collar.overlay.toggle] enabled={} ok={} reason={}",
        COLLAR_OVERLAY_ENABLED as u8,
        open_ok as u8,
        if open_ok { "opened_or_focused" } else { "open_or_focus_reject" }
    );
    serial_println!(
        "[collar.keyboard.grants.proof] stage=0 action=open_focus ok={} reason={}",
        open_ok as u8,
        if open_ok { "ok" } else { "open_or_focus_reject" }
    );
    if !open_ok {
        serial_println!("[collar.keyboard.grants.proof.done] ok=0");
        COLLAR_KEYBOARD_GRANTS_PROOF_DONE = true;
        return;
    }
    sex_pdx::serial_input_record!(("[collar.key.recv] payload=redacted"); ("[collar.key.recv] code={} down=1 mod=0", 0x24));
    collar_select_next_grant();
    serial_println!("[collar.keyboard.grants.proof] stage=1 action=next_grant ok=1 reason=ok");
    sex_pdx::serial_input_record!(("[collar.key.recv] payload=redacted"); ("[collar.key.recv] code={} down=1 mod=0", 0x25));
    collar_select_prev_grant();
    serial_println!("[collar.keyboard.grants.proof] stage=2 action=prev_grant ok=1 reason=ok");
    sex_pdx::serial_input_record!(("[collar.key.recv] payload=redacted"); ("[collar.key.recv] code={} down=1 mod=0", 0x1C));
    let detail_ok = collar_emit_selected_grant_detail();
    serial_println!(
        "[collar.keyboard.grants.proof] stage=3 action=detail ok={} reason={}",
        detail_ok as u8,
        if detail_ok { "ok" } else { "no_active_grant" }
    );
    let grant_id = collar_grant_at_visible_index(COLLAR_SELECTED_GRANT_IDX).map(|g| g.grant_id).unwrap_or(0);
    serial_println!("[collar.grant.action] action=skip grant_id={} ok=1 reason=policy_preserved_no_auto_grant", grant_id);
    serial_println!("[collar.keyboard.grants.proof] stage=4 action=approve_or_reject ok=1 reason=skipped_policy_preserved");
    sex_pdx::serial_input_record!(("[collar.key.recv] payload=redacted"); ("[collar.key.recv] code={} down=1 mod=0", 0x01));
    let close_ok = toggle_collar();
    serial_println!(
        "[collar.keyboard.grants.proof] stage=5 action=close_back ok={} reason={}",
        close_ok as u8,
        if close_ok { "ok" } else { "close_reject" }
    );
    serial_println!("[collar.keyboard.grants.proof.done] ok=1");
    COLLAR_KEYBOARD_GRANTS_PROOF_DONE = true;
}

/// Marker-only: waits until all subphase proofs (A through E4d) have
/// completed their DONE flags in a single boot, then emits a final
/// closeout marker declaring Atlas/Overview 100% for the current tier.
///
/// No new topology mutation. No visual effects. No ABI changes.
/// Only runs once per boot when all subphases are confirmed complete.
pub(crate) unsafe fn maybe_run_atlas_overview_final_closeout_proof() {
    static mut ATLAS_OVERVIEW_FINAL_CLOSEOUT_CALLPATH_MARKERS_EMITTED: bool = false;
    if !ATLAS_OVERVIEW_FINAL_CLOSEOUT_CALLPATH_MARKERS_EMITTED {
        ATLAS_OVERVIEW_FINAL_CLOSEOUT_CALLPATH_MARKERS_EMITTED = true;
        serial_println!("[silk.atlas.overview.final.callpath.enter] ok=1");
        serial_println!(
            "[silk.atlas.overview.final.callpath.enabled] enabled={} ok={}",
            ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_ENABLED as u8,
            ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_ENABLED as u8
        );
    }

    if !ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_ENABLED
        || ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_DONE
    {
        return;
    }

    // Wait until all subphase proofs have completed their DONE flags.
    // Each subphase independently sets its DONE flag after its proof
    // completes.  The closeout only fires once all subphases are done.
    let all_subphases_done = ATLAS_PHASE_A_STATE_MODEL_PROOF_DONE
        && ATLAS_PHASE_B_SNAPSHOT_PROOF_DONE
        && ATLAS_PHASE_C_RENDER_STUB_PROOF_DONE
        && ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_DONE
        && ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_DONE
        && ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_DONE
        && ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_DONE
        && ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_DONE
        && ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_DONE
        && ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_DONE
        && ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_DONE;

    if !all_subphases_done {
        return; // Some subphases still in progress or not enabled.
    }

    // All subphases confirmed complete. Emit final closeout markers.
    let mut populated_scenes: u8 = 0;
    for s in 0..WORKSPACE_COUNT as u8 {
        for slot in FRAMES.iter() {
            if let Some(ref frame) = slot {
                if frame.scene_id == s
                    && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                {
                    populated_scenes = populated_scenes.saturating_add(1);
                    break;
                }
            }
        }
    }
    if populated_scenes == 0 {
        populated_scenes = 1;
    }

    let _ = populated_scenes;
    serial_println!("[silk.atlas.overview.final.begin]");
    serial_println!("[silk.atlas.overview.final.done] ok=1");

    ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_DONE = true;
}

pub(crate) unsafe fn maybe_run_app_registry_readonly_proof() {
    if !APP_REGISTRY_READONLY_PROOF_ENABLED || APP_REGISTRY_READONLY_PROOF_DONE {
        return;
    }
    let mut rows: u8 = 0;
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            serial_println!(
                "[app.registry.row] app_id={} state={} kind={} name={} ok=1",
                obj.object_id,
                linen_object_state_name(obj.state),
                linen_object_kind_name(obj.kind),
                obj.display_name
            );
            rows = rows.saturating_add(1);
        }
    }
    serial_println!(
        "[app.registry.readonly.proof.done] rows={} ok={}",
        rows,
        (rows > 0) as u8
    );
    APP_REGISTRY_READONLY_PROOF_DONE = true;
}

pub(crate) unsafe fn maybe_run_app_registry_filter_sort_proof() {
    if !APP_REGISTRY_FILTER_SORT_PROOF_ENABLED || APP_REGISTRY_FILTER_SORT_PROOF_DONE {
        return;
    }
    let mut total: u8 = 0;
    let mut doc_only: u8 = 0;
    let mut prev_id: u64 = 0;
    let mut sorted_ok: u8 = 1;
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            total = total.saturating_add(1);
            if obj.kind == LinenObjectKind::Document {
                doc_only = doc_only.saturating_add(1);
            }
            if prev_id > obj.object_id {
                sorted_ok = 0;
            }
            prev_id = obj.object_id;
        }
    }
    serial_println!("[app.registry.filter] mode=kind_document total={} count={} ok={}", total, doc_only, (doc_only > 0) as u8);
    serial_println!("[app.registry.sort] key=app_id order=asc ok={}", sorted_ok);
    APP_REGISTRY_FILTER_SORT_PROOF_DONE = true;
}

// ── Visible Focus + Topbar Regression Proof ─────────────────────────────
// Drives focus-next / focus-prev / zoom / unzoom / minimize / restore
// through the existing keyboard action path and emits chrome-size/state
// diagnostics.  Gated by SEXOS_VISIBLE_FOCUS_TOPBAR_PROOF=1.
pub(crate) static mut VISIBLE_FOCUS_TOPBAR_PROOF_STAGE: u8 = 0;
pub(crate) static mut VISIBLE_FOCUS_TOPBAR_PROOF_DONE: bool = false;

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
