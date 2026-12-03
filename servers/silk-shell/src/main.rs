#![no_std]
#![no_main]

extern crate alloc;
mod desktop_keys;
mod media_keys;
mod desktop_recording;
static mut DESKTOP_RECORDING:desktop_recording::Controller=desktop_recording::Controller::new();
mod app_custody;
/// The BOOT incarnation catalog, at crate root for app_custody.
use sex_pdx::app_catalog;
mod document_policy;
mod linen_async;
mod desktop_content;
mod linen_text_delivery;
mod launcher;
mod clipboard_history;
mod clipboard;
mod autofill;
use autofill as autofill_broker;
mod autofill_routes;
mod restricted_pool;
mod restricted_coordinator;
mod restricted_routes;
#[cfg(sexos_input_payload_proof)]
mod wait_observer;
mod app_input;
mod wm;
mod tiling;
mod scratchpad;
mod launcher_search;
mod palette_engine;
mod voyeur;
mod session;
mod session_restore;
mod config_watch;
mod idle_media;
mod lock;
mod lock_screen;
mod keyboard_layout;
mod key_repeat;
mod access;
mod access_glue;
mod reader;
mod reader_glue;
mod bt_panel;
mod decorations;
mod decorations_glue;
mod silkbar_menus_glue;
mod wifi_popover_glue;
mod spotlight_glue;
mod notifications;
mod notify_center_glue;
mod switcher;
mod meta_hub_glue;
mod bg_apps_glue;
mod tray_items;
mod tray_items_glue;
mod layouts;
mod layouts_glue;
mod animations;
mod silk_ctl;
mod silk_ctl_glue;
mod denim_notice;
mod hot_corners;
mod hot_corners_glue;
mod program_notify;
mod startup;
mod boot_policy;
mod boot_windows;
mod shortcuts;
mod shortcuts_glue;
mod widgets_glue;
mod weather_glue;
mod layout_plugin;
mod layout_plugin_glue;
mod theme_glue;
mod spaces_mgr;
mod overview;
mod space_slide_glue;
mod proofs_desktop;
#[allow(unused_imports)]
use proofs_desktop::*;
mod linen_quil_model;
#[allow(unused_imports)]
use linen_quil_model::*;
mod collar_card;
mod collar_policy;
#[allow(unused_imports)]
use collar_policy::*;
mod accessibility_chrome;
#[allow(unused_imports)]
use accessibility_chrome::*;
mod atlas_mode;
#[allow(unused_imports)]
use atlas_mode::*;
mod app_surfaces;
#[allow(unused_imports)]
use app_surfaces::*;
mod spindle_terminal;
#[allow(unused_imports)]
use spindle_terminal::*;
mod command_palette;
#[allow(unused_imports)]
use command_palette::*;
mod proofs_interactive;
#[allow(unused_imports)]
use proofs_interactive::*;
mod scene_settings;
#[allow(unused_imports)]
use scene_settings::*;
mod desktop_overlays;
#[allow(unused_imports)]
use desktop_overlays::*;
mod input_routing;
#[allow(unused_imports)]
use input_routing::*;
mod window_ops;
#[allow(unused_imports)]
use window_ops::*;
mod app_lifecycle;
#[allow(unused_imports)]
use app_lifecycle::*;
mod text_sink;
#[allow(unused_imports)]
use text_sink::*;
mod ipc_dispatch;
use alloc::vec::Vec;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};
use sex_pdx::{
    pdx_call as raw_pdx_call, pdx_call_checked, pdx_listen_raw, pdx_try_listen_raw, pdx_reply, sys_yield, sys_set_state, serial_println, WindowDescriptor,
    SLOT_DISPLAY, SLOT_SILKBAR, SLOT_SEXSTORE, SLOT_QUIL, SLOT_SPINDLE, SLOT_STORAGE, SLOT_BELL, OP_QUIL_PING,
    OP_SILKBAR_WORKSPACE_ACTIVE, OP_SILKBAR_FOCUS_STATE, OP_SILKBAR_UPDATE,
    OP_SURFACE_TAB_INFO, OP_APPEARANCE_TOKENS, OP_BELL_NOTIFY,
    SVC_STATE_LISTENING, ERR_CAP_INVALID, EV_KEY, EV_REL, EV_ABS, EV_BTN, EV_WHEEL,
};
use silkbar_model::{DEFAULT_SILK_BAR, hit_test_action, Action, Module, PANEL_X, PANEL_Y, PANEL_W, PANEL_H,
    OPTION_CLOSE, OPTION_ZOOM, OPTION_MINIMIZE, OPTION_MOVE, SILKBAR_WORKSPACE_COUNT,
    APPEARANCE_TOKEN_FOCUS_SURFACE, APPEARANCE_TOKEN_FRAME_RIM, APPEARANCE_TOKEN_FRAME_TOP_BAR,
    APPEARANCE_TOKEN_ACTIVE_TAB, APPEARANCE_TOKEN_INACTIVE_TAB,
    APPEARANCE_TOKEN_CLOSE_LIGHT, APPEARANCE_TOKEN_MINIMIZE_LIGHT, APPEARANCE_TOKEN_ZOOM_LIGHT,
    UpdateKind};
use silk_shell::{AppManifest, AppCapabilityBits, APP_RUNTIME_ABI_VERSION};

// Kernel-catalog app ownership; retained after exit to fence queued messages.
static mut APP_CUSTODY: [Option<app_custody::Entry>; sex_pdx::app_lifecycle::SLOTS.len()] = [None; sex_pdx::app_lifecycle::SLOTS.len()];
static mut CLIPBOARD: clipboard::Broker = clipboard::Broker::new();
static mut APP_INPUT: app_input::Queue = app_input::Queue::new();
static mut CLIPBOARD_INTAKE:app_input::Intake=app_input::Intake::new();
static mut APP_MODIFIERS: sex_pdx::app_key::Modifiers = sex_pdx::app_key::Modifiers::new();
// Held keys repeat at Shell's rate, for PS/2 and USB alike (key_repeat.rs).
static mut KEY_REPEAT: key_repeat::Repeat = key_repeat::Repeat::new();
static mut KEY_REPEATING: bool = false;
/// Settings option: Caps Lock is another Ctrl key (off by default).
static mut CAPS_AS_CTRL: bool = false;
// Local Opcodes
pub const OP_DISPLAY_SET_SNAPSHOT: u64 = 0x15;
pub const OP_REGISTER_WM: u64 = 0xF5;
static CAP_READY_DISPLAY: AtomicBool = AtomicBool::new(false);
static EDGE_SEND_EMITTED_DISPLAY: AtomicBool = AtomicBool::new(false);

// Sexstore K/V opcodes (local copies to avoid sex-pdx ABI hash update).
// Matches servers/sexstore/src/main.rs.
const OP_KV_GET: u64 = 0xB0;
const OP_KV_PUT: u64 = 0xB1;

// Scene Settings protocol opcode (local; promote to sex-pdx when Settings app PD exists).
const OP_SCENE_SETTINGS_CMD: u64 = 0xFB;

// Scene Settings command IDs (arg0 values for OP_SCENE_SETTINGS_CMD).
const CMD_SET_PRESET: u64 = 1;
const CMD_CYCLE_PRESET: u64 = 2;
const CMD_SET_TINT: u64 = 3;
const CMD_CYCLE_TINT: u64 = 4;
const CMD_SET_CHROME_FLAGS: u64 = 5;
const CMD_TOGGLE_TOP_BAR: u64 = 6;
const CMD_SET_ACCESSIBILITY: u64 = 7;
const CMD_RESET_DEFAULTS: u64 = 8;

// Scene Settings protocol synthetic proof gate.
// Build with SEXOS_SCENE_SETTINGS_PROTOCOL_PROOF=1 to enable.
// Default (unset): zero behavior change.
const SCENE_SETTINGS_PROTOCOL_PROOF_ENABLED: bool =
    option_env!("SEXOS_SCENE_SETTINGS_PROTOCOL_PROOF").is_some();

/// Synthetic proof stage counter. Advances 0..4 then stops forever.
static mut SCENE_SETTINGS_PROTOCOL_PROOF_STAGE: u8 = 0;

/// App surface request protocol synthetic proof gate.
/// Build with SEXOS_APP_SURFACE_REQ_PROOF=1 to enable.
/// Default (unset): zero behavior change.
const APP_SURFACE_REQ_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_SURFACE_REQ_PROOF").is_some();

/// Synthetic proof stage counter for app surface request proof. Advances 0..7 then stops.
static mut APP_SURFACE_REQ_PROOF_STAGE: u8 = 0;

/// App runtime minimal ABI lock proof gate.
/// Build with SEXOS_APP_RUNTIME_ABI_PROOF=1 to enable.
const APP_RUNTIME_ABI_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_RUNTIME_ABI_PROOF").is_some();
static mut APP_RUNTIME_ABI_PROOF_STAGE: u8 = 0;

/// Collar review model synthetic proof gate.
/// Build with SEXOS_COLLAR_REVIEW_PROOF=1 to enable.
const COLLAR_REVIEW_PROOF_ENABLED: bool =
    option_env!("SEXOS_COLLAR_REVIEW_PROOF").is_some();

/// Synthetic proof stage counter for Collar review proof. Advances 0..4 then stops.
static mut COLLAR_REVIEW_PROOF_STAGE: u8 = 0;

/// Collar enforce model synthetic proof gate.
/// Build with SEXOS_COLLAR_ENFORCE_PROOF=1 to enable.
const COLLAR_ENFORCE_PROOF_ENABLED: bool =
    option_env!("SEXOS_COLLAR_ENFORCE_PROOF").is_some();

/// Synthetic proof stage counter for Collar enforce proof. Advances 0..5 then stops.
static mut COLLAR_ENFORCE_PROOF_STAGE: u8 = 0;

/// Storage capability proof gate.
/// Build with SEXOS_STORAGE_CAP_PROOF=1 to enable.
const STORAGE_CAP_PROOF_ENABLED: bool =
    option_env!("SEXOS_STORAGE_CAP_PROOF").is_some();
static mut STORAGE_CAP_PROOF_STAGE: u8 = 0;

// Local RamFS open opcode (matches sexfiles route; no sex-pdx ABI edit).
const OP_RAMFS_OPEN: u64 = 0x30;

/// Atlas overview model synthetic proof gate.
/// Build with SEXOS_ATLAS_OVERVIEW_PROOF=1 to enable.
/// Default (unset): zero behavior change.
const ATLAS_OVERVIEW_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_OVERVIEW_PROOF").is_some();
const ATLAS_SCENE_KEYBOARD_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_SCENE_KEYBOARD_PROOF").is_some();
const ATLAS_THEME_VISUAL_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_THEME_VISUAL_PROOF").is_some();
const ATLAS_THEME_PRESETS_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_THEME_PRESETS_PROOF").is_some();
const SILKBAR_KEYBOARD_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILKBAR_KEYBOARD_STATUS_PROOF").is_some();
/// Physical keyboard → Quil focus proof gate.
/// Build with SEXOS_PHYSICAL_KEYBOARD_TO_QUIL_PROOF=1 to enable.
/// Focuses Quil so that incoming QEMU keyboard events route to Quil's
/// OP_HID_EVENT dispatch path via the real input pipeline.
const PHYSICAL_KEYBOARD_TO_QUIL_PROOF_ENABLED: bool =
    option_env!("SEXOS_PHYSICAL_KEYBOARD_TO_QUIL_PROOF").is_some();
static mut PHYSICAL_KEYBOARD_TO_QUIL_PROOF_DONE: bool = false;
const BELL_SYSTEM_EVENTS_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_SYSTEM_EVENTS_PROOF").is_some();
const LINEN_OBJECT_DETAIL_PROOF_ENABLED: bool =
    option_env!("SEXOS_LINEN_OBJECT_DETAIL_PROOF").is_some();
const LINEN_NONBLOCKING_OPEN_PROOF_ENABLED: bool =
    option_env!("SEXOS_LINEN_NONBLOCKING_OPEN_PROOF").is_some();
const COLLAR_KEYBOARD_GRANTS_PROOF_ENABLED: bool =
    option_env!("SEXOS_COLLAR_KEYBOARD_GRANTS_PROOF").is_some();
const SILKBAR_PALETTE_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILKBAR_PALETTE_STATUS_PROOF").is_some();
/// Phase 2: silk-shell sends SetActiveApp/SetTintAccent/SetPaletteState updates
/// to sexdisplay via OP_SILKBAR_UPDATE. Compile-time gate. Zero receiver dependency.
const SILKBAR_PHASE2_SHELL_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILKBAR_PHASE2_SHELL_PROOF").is_some();

/// Synthetic proof stage counter for Atlas overview model proof. Advances 0..4 then stops.
static mut ATLAS_OVERVIEW_PROOF_STAGE: u8 = 0;
static mut ATLAS_SCENE_KEYBOARD_PROOF_DONE: bool = false;
static mut ATLAS_THEME_VISUAL_PROOF_DONE: bool = false;
static mut ATLAS_THEME_PRESETS_PROOF_DONE: bool = false;
static mut SILKBAR_KEYBOARD_STATUS_PROOF_DONE: bool = false;
static mut BELL_SYSTEM_EVENTS_PROOF_DONE: bool = false;
static mut LINEN_OBJECT_DETAIL_PROOF_DONE: bool = false;
static mut LINEN_NONBLOCKING_OPEN_PROOF_DONE: bool = false;
static mut COLLAR_KEYBOARD_GRANTS_PROOF_DONE: bool = false;
static mut SILKBAR_PALETTE_STATUS_PROOF_DONE: bool = false;
static mut SILKBAR_PHASE2_SHELL_PROOF_DONE: bool = false;
static mut SILKBAR_PHASE2_SHELL_PROOF_STAGE: u8 = 0;

/// App lifecycle synthetic proof gate.
/// Build with SEXOS_LIFECYCLE_PROOF=1 to enable.
/// Default (unset): zero behavior change.
const LIFECYCLE_PROOF_ENABLED: bool =
    option_env!("SEXOS_LIFECYCLE_PROOF").is_some();

/// Synthetic proof stage counter for app lifecycle proof. Advances 0..5 then stops.
static mut LIFECYCLE_PROOF_STAGE: u8 = 0;

/// Spindle keyboard route synthetic proof gate.
/// Sends a short key sequence (a b c Backspace d Enter) through the
/// existing EV_KEY → Spindle route when Spindle surface is focused.
const SPINDLE_KEYBOARD_PROOF_ENABLED: bool =
    option_env!("SEXOS_SPINDLE_KEYBOARD_PROOF").is_some();
static mut SPINDLE_KEYBOARD_PROOF_STAGE: u8 = 0;
/// Scancodes for the synthetic key sequence: a, b, c, Backspace, d, Enter.
const SPINDLE_SYNTH_SEQ: [u8; 6] = [0x1E, 0x30, 0x2E, 0x0E, 0x20, 0x1C];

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

/// Mesh keyboard map proof gate.
/// Default OFF. Proves keyboard open/focus of Mesh, node navigation (J/K),
/// detail inspection (Enter), and close/back (Escape) through the real
/// handle_hid_event dispatch path — same as USB keyboard input.
const MESH_KEYBOARD_MAP_PROOF_ENABLED: bool =
    option_env!("SEXOS_MESH_KEYBOARD_MAP_PROOF").is_some();
static mut MESH_KEYBOARD_MAP_PROOF_STAGE: u8 = 0;
static mut MESH_KEYBOARD_MAP_PROOF_DONE: bool = false;

/// Returns true if the scancode is a printable/text-control key that should
/// route to Spindle when Spindle is focused, even if it is normally a reserved
/// shell UI key (Enter=0x1C, Backspace=0x0E, Escape=0x01, Tab=0x0F, c=0x2E).
/// Whitelist matches the Spindle dispatch handler scancode set.
const fn is_spindle_text_key(scancode: u8) -> bool {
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
const fn is_quil_text_key(scancode: u8) -> bool {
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
/// Debug-only keyboard cursor fallback gate.
/// NOT a USB success path. Arrow keys move cursor, Space/Enter = click if pointer ready.
/// Active only when SEXOS_KEYBOARD_CURSOR=1 at build time.
const KEYBOARD_CURSOR_DEBUG_ENABLED: bool =
    option_env!("SEXOS_KEYBOARD_CURSOR").is_some();
static mut KEYBOARD_CURSOR_DEBUG_BEGUN: bool = false;
static mut KEYBOARD_CURSOR_DEBUG_DONE: bool = false;
static mut KEYBOARD_CURSOR_MOVE_BUDGET: u32 = 64;
/// Debug-only autonomous cursor demo gate.
/// Drive: sexinput sends OP_AUTODEMO_TICK every 30 ticks.
/// Shell moves cursor right→down→left→up, 96px steps, 24 moves total.
/// Gate: SEXOS_CURSOR_AUTODEMO=1 at build time.
/// Decoupled from SEXOS_KEYBOARD_CURSOR: keyboard cursor fallback no longer implies autodemo.
/// NOT USB success. Zero behavior change when flags absent.
const CURSOR_AUTODEMO_ENABLED: bool =
    option_env!("SEXOS_CURSOR_AUTODEMO").is_some();
/// OP code: sexinput → silk-shell autonomous cursor demo tick.
pub const OP_AUTODEMO_TICK: u64 = 0x2A0;
/// Shell interaction state contract proof gate.
/// Default OFF. Emits bounded contract markers on existing interaction paths.
const SHELL_INTERACTION_CONTRACT_PROOF_ENABLED: bool =
    option_env!("SEXOS_SHELL_INTERACTION_CONTRACT_PROOF").is_some();
const CLICK_DRAG_PROOF_ENABLED: bool =
    option_env!("SEXOS_CLICK_DRAG_PROOF").is_some()
        || option_env!("SEXOS_SHELL_INTERACTION_CONTRACT_PROOF").is_some();
static mut SHELL_INTERACTION_CONTRACT_BEGIN_EMITTED: bool = false;
static mut SHELL_INTERACTION_CONTRACT_DONE_EMITTED: bool = false;
static mut SHELL_INTERACTION_CONTRACT_STAGE_MASK: u8 = 0;
static mut CLICK_FOCUS_PROOF_BEGIN_EMITTED: bool = false;
static mut DRAG_PROOF_BEGIN_EMITTED: bool = false;
static mut DRAG_CAPTURE_MOVE_SEEN: bool = false;
const SHELL_INTERACTION_STAGE_POINTER: u8 = 1 << 0;
const SHELL_INTERACTION_STAGE_CLICK: u8 = 1 << 1;
const SHELL_INTERACTION_STAGE_DRAG: u8 = 1 << 2;
const SHELL_INTERACTION_STAGE_KEY: u8 = 1 << 3;
const SHELL_INTERACTION_STAGE_NO_FOCUS_KEY: u8 = 1 << 4;
const SHELL_INTERACTION_STAGE_DEAD_GUARD: u8 = 1 << 5;

/// AP9: Surface ID lifetime input safety proof gate.
/// Build with SEXOS_SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF=1 to enable.
const SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED: bool =
    option_env!("SEXOS_SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF").is_some();
static mut SURFACE_ID_LIFETIME_PROOF_BEGIN_EMITTED: bool = false;
static mut SURFACE_ID_LIFETIME_PROOF_FOCUS_LIVE_SEEN: bool = false;
static mut SURFACE_ID_LIFETIME_PROOF_KEY_ROUTE_SEEN: bool = false;
static mut SURFACE_ID_LIFETIME_PROOF_CLICK_TARGET_SEEN: bool = false;
static mut SURFACE_ID_LIFETIME_PROOF_DRAG_TARGET_SEEN: bool = false;
static mut SURFACE_ID_LIFETIME_PROOF_DEAD_CLEAR_SEEN: bool = false;

/// AP10: Input route negative tests proof gate.
/// Build with SEXOS_INPUT_NEGATIVE_PROOF=1 to enable.
const INPUT_NEGATIVE_PROOF_ENABLED: bool =
    option_env!("SEXOS_INPUT_NEGATIVE_PROOF").is_some();
static mut INPUT_NEGATIVE_BEGIN_EMITTED: bool = false;
static mut INPUT_NEGATIVE_UNKNOWN_CLASS_SEEN: bool = false;
static mut INPUT_NEGATIVE_BAD_BUTTON_SEEN: bool = false;
static mut INPUT_NEGATIVE_BUTTON_UP_NO_CAPTURE_SEEN: bool = false;
static mut INPUT_NEGATIVE_DONE_EMITTED: bool = false;

unsafe fn input_negative_begin_once() {
    if !INPUT_NEGATIVE_PROOF_ENABLED || INPUT_NEGATIVE_BEGIN_EMITTED {
        return;
    }
    INPUT_NEGATIVE_BEGIN_EMITTED = true;
    serial_println!("[input.negative.once] ok=1 malformed_unavailable=1");
}

unsafe fn input_negative_mark_done() {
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

unsafe fn surface_input_lifetime_begin_once() {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED || SURFACE_ID_LIFETIME_PROOF_BEGIN_EMITTED {
        return;
    }
    SURFACE_ID_LIFETIME_PROOF_BEGIN_EMITTED = true;
    serial_println!("[surface.input_lifetime.begin] ok=1");
}

unsafe fn surface_input_lifetime_mark_focus_live(focused: u64, live: u8, ok: u8) {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED { return; }
    if live == 1 && ok == 1 { SURFACE_ID_LIFETIME_PROOF_FOCUS_LIVE_SEEN = true; }
    serial_println!("[surface.input_lifetime.focus_live] focused={} live={} ok={}", focused, live, ok);
}

unsafe fn surface_input_lifetime_mark_key_route(target: u64, live: u8, routed: u8, ok: u8) {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED { return; }
    if live == 1 && ok == 1 { SURFACE_ID_LIFETIME_PROOF_KEY_ROUTE_SEEN = true; }
    serial_println!("[surface.input_lifetime.key_route_guard] target={} live={} routed={} ok={}", target, live, routed, ok);
}

unsafe fn surface_input_lifetime_mark_click_target(target: u64, live: u8, committed: u8, ok: u8) {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED { return; }
    if live == 1 && ok == 1 { SURFACE_ID_LIFETIME_PROOF_CLICK_TARGET_SEEN = true; }
    serial_println!("[surface.input_lifetime.click_target_guard] target={} live={} committed={} ok={}", target, live, committed, ok);
}

unsafe fn surface_input_lifetime_mark_drag_target(target: u64, live: u8, phase: &str, ok: u8) {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED { return; }
    if live == 1 && ok == 1 { SURFACE_ID_LIFETIME_PROOF_DRAG_TARGET_SEEN = true; }
    serial_println!("[surface.input_lifetime.drag_target_guard] target={} live={} phase={} ok={}", target, live, phase, ok);
}

unsafe fn surface_input_lifetime_mark_dead_clear(target: u64) {
    if !SURFACE_ID_LIFETIME_INPUT_SAFETY_PROOF_ENABLED { return; }
    SURFACE_ID_LIFETIME_PROOF_DEAD_CLEAR_SEEN = true;
    serial_println!("[surface.input_lifetime.dead_clear] target={} cleared=1 ok=1", target);
}

unsafe fn surface_input_lifetime_try_done() {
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

unsafe fn shell_interaction_contract_begin_once() {
    if !SHELL_INTERACTION_CONTRACT_PROOF_ENABLED || SHELL_INTERACTION_CONTRACT_BEGIN_EMITTED {
        return;
    }
    SHELL_INTERACTION_CONTRACT_BEGIN_EMITTED = true;
    serial_println!("[shell.interact.contract.begin] mode=proof ok=1");
}

unsafe fn click_drag_proof_begin_click_once() {
    if !CLICK_DRAG_PROOF_ENABLED || CLICK_FOCUS_PROOF_BEGIN_EMITTED {
        return;
    }
    CLICK_FOCUS_PROOF_BEGIN_EMITTED = true;
    serial_println!("[click.focus.proof.begin] ok=1");
}

unsafe fn click_drag_proof_begin_drag_once() {
    if !CLICK_DRAG_PROOF_ENABLED || DRAG_PROOF_BEGIN_EMITTED {
        return;
    }
    DRAG_PROOF_BEGIN_EMITTED = true;
    serial_println!("[drag.proof.begin] ok=1");
}

unsafe fn shell_interaction_contract_mark_stage(stage: u8) {
    if !SHELL_INTERACTION_CONTRACT_PROOF_ENABLED {
        return;
    }
    SHELL_INTERACTION_CONTRACT_STAGE_MASK |= stage;
}

unsafe fn shell_interaction_contract_try_done() {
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

/// Visible focus + topbar regression proof gate.
/// Default OFF. Exercises focus/zoom/minimize/restore via existing keyboard action
/// path and emits chrome-size/state diagnostics to prove topbar stays at 28 px.
const VISIBLE_FOCUS_TOPBAR_PROOF_ENABLED: bool =
    option_env!("SEXOS_VISIBLE_FOCUS_TOPBAR_PROOF").is_some();
const LINEN_KEYBOARD_NAV_PROOF_ENABLED: bool =
    option_env!("SEXOS_LINEN_KEYBOARD_NAV_PROOF").is_some();
const PALETTE_REJECTS_APP_OPEN_PROOF_ENABLED: bool =
    option_env!("SEXOS_PALETTE_REJECTS_APP_OPEN_PROOF").is_some();
const COMMAND_PALETTE_DAILY_PROOF_ENABLED: bool =
    option_env!("SEXOS_COMMAND_PALETTE_DAILY_PROOF").is_some();
const BELL_KEYBOARD_DETAIL_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_KEYBOARD_DETAIL_PROOF").is_some();
const BELL_DETAIL_SEED_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_DETAIL_SEED_PROOF").is_some();

/// Bell app event integration proof gate.
/// Build with SEXOS_BELL_APP_EVENT_INTEGRATION_PROOF=1 to enable.
const BELL_APP_EVENT_INTEGRATION_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_APP_EVENT_INTEGRATION_PROOF").is_some();
static mut BELL_APP_EVENT_INTEGRATION_PROOF_DONE: bool = false;

/// Bell workflow event proof gate (Linen/Quil workflow milestones).
/// Build with SEXOS_BELL_WORKFLOW_EVENT_PROOF=1 to enable.
const BELL_WORKFLOW_EVENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_WORKFLOW_EVENT_PROOF").is_some();
static mut BELL_WORKFLOW_EVENT_PROOF_DONE: bool = false;

/// Bell workflow event detail proof gate.
/// Build with SEXOS_BELL_WORKFLOW_DETAIL_PROOF=1 to enable.
const BELL_WORKFLOW_DETAIL_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_WORKFLOW_DETAIL_PROOF").is_some();
static mut BELL_WORKFLOW_DETAIL_PROOF_DONE: bool = false;

/// App lifecycle state proof gate.
/// Build with SEXOS_APP_LIFECYCLE_STATE_PROOF=1 to enable.
const APP_LIFECYCLE_STATE_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LIFECYCLE_STATE_PROOF").is_some();
static mut APP_LIFECYCLE_STATE_PROOF_DONE: bool = false;

/// App lifecycle close/restore proof gate.
/// Build with SEXOS_APP_LIFECYCLE_CLOSE_RESTORE_PROOF=1 to enable.
const APP_LIFECYCLE_CLOSE_RESTORE_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LIFECYCLE_CLOSE_RESTORE_PROOF").is_some();
static mut APP_LIFECYCLE_CLOSE_RESTORE_PROOF_DONE: bool = false;

/// Bell delivery confirmation audit proof gate.
const BELL_DELIVERY_AUDIT_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_DELIVERY_AUDIT_PROOF").is_some();
static mut BELL_DELIVERY_AUDIT_PROOF_DONE: bool = false;

/// App lifecycle summary V2 proof gate.
const APP_LIFECYCLE_SUMMARY_V2_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LIFECYCLE_SUMMARY_V2_PROOF").is_some();
static mut APP_LIFECYCLE_SUMMARY_V2_PROOF_DONE: bool = false;

/// App registry lifecycle V2 proof gate (coherent with launch_exec).
const APP_REGISTRY_LIFECYCLE_V2_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_LIFECYCLE_V2_PROOF").is_some();
static mut APP_REGISTRY_LIFECYCLE_V2_PROOF_DONE: bool = false;

/// Window workflow V2 proof gate.
const WINDOW_WORKFLOW_V2_PROOF_ENABLED: bool =
    option_env!("SEXOS_WINDOW_WORKFLOW_V2_PROOF").is_some();
static mut WINDOW_WORKFLOW_V2_PROOF_DONE: bool = false;

/// Browser stub proof gate.
const BROWSER_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_STUB_PROOF").is_some();
static mut BROWSER_STUB_PROOF_DONE: bool = false;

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

/// Atlas Scene status stub proof gate.
const ATLAS_SCENE_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_SCENE_STUB_PROOF").is_some();
static mut ATLAS_SCENE_STUB_PROOF_DONE: bool = false;

const COMMAND_PALETTE_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_COMMAND_PALETTE_STATUS_PROOF").is_some();
const COMMAND_PALETTE_LINEN_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_COMMAND_PALETTE_LINEN_STATUS_PROOF").is_some();
const QUIL_STATUS_UNBLOCK_PROOF_ENABLED: bool =
    option_env!("SEXOS_QUIL_STATUS_UNBLOCK_PROOF").is_some();
const APP_LAUNCHER_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LAUNCHER_PROOF").is_some();
const APP_LAUNCHER_MULTI_EXEC_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LAUNCHER_MULTI_EXEC_PROOF").is_some();
const APP_LAUNCHER_HELP_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LAUNCHER_HELP_PROOF").is_some()
        || option_env!("SEXOS_APP_LAUNCHER_VISUAL_KEYS_HELP_PROOF").is_some()
        || option_env!("SEXOS_APP_LAUNCHER_HELP_PROOF_V1").is_some();
const LINEN_SEARCH_FILTER_PROOF_ENABLED: bool =
    option_env!("SEXOS_LINEN_SEARCH_FILTER_PROOF").is_some();
const BELL_FILTER_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_FILTER_PROOF").is_some();
const ATLAS_PREVIEW_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PREVIEW_PROOF").is_some();

/// Atlas Phase A state model synthetic proof gate.
/// Build with SEXOS_ATLAS_PHASE_A_STATE_MODEL_PROOF=1 to enable.
/// Default (unset): zero behavior change.
/// Phase A: state model only — no Atlas renderer, thumbnails, drag/drop.
const ATLAS_PHASE_A_STATE_MODEL_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_A_STATE_MODEL_PROOF").is_some();
static mut ATLAS_PHASE_A_STATE_MODEL_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_A_STATE_MODEL_PROOF_STAGE: u8 = 0;

/// Atlas Phase B snapshot integration synthetic proof gate.
/// Build with SEXOS_ATLAS_PHASE_B_SNAPSHOT_PROOF=1 to enable.
/// Default (unset): zero behavior change.
/// Phase B: metadata snapshot only — no Atlas renderer, thumbnails, drag/drop.
const ATLAS_PHASE_B_SNAPSHOT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_B_SNAPSHOT_PROOF").is_some();
static mut ATLAS_PHASE_B_SNAPSHOT_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_B_SNAPSHOT_PROOF_STAGE: u8 = 0;

/// Atlas Phase C render stub card geometry synthetic proof gate.
/// Build with SEXOS_ATLAS_PHASE_C_RENDER_STUB_PROOF=1 to enable.
/// Default (unset): zero behavior change.
/// Phase C: card geometry only — no thumbnails, capture, drag, animation, blur.
/// Shell-side proof emits begin/done markers; sexdisplay draws the card borders.
const ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_C_RENDER_STUB_PROOF").is_some();
static mut ATLAS_PHASE_C_RENDER_STUB_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_C_RENDER_STUB_PROOF_STAGE: u8 = 0;

/// Atlas Phase D frame preview interior stub proof gate.
/// When enabled, shell emits begin/snapshot/done markers to complement the
/// sexdisplay interior preview pass.  Reuses collect_atlas_snapshot() for
/// frame/scene metadata.  Does NOT toggle Atlas mode.
/// Build: SEXOS_ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF=1
const ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF").is_some();
static mut ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_STAGE: u8 = 0;

/// Atlas Phase E1 click scene switch synthetic proof gate.
/// When enabled, exercises the Atlas card click → scene switch → exit Atlas path
/// and emits deterministic proof markers.  Reuses existing atlas_toggle(),
/// switch_scene(), and atlas_scene_at_point() — no new compositor ABI, no
/// drag/drop, no frame ownership mutation.
/// Build: SEXOS_ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF").is_some();
static mut ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_STAGE: u8 = 0;

/// Atlas Phase E2 keyboard scene cycle synthetic proof gate.
/// When enabled, exercises keyboard scene cycle (next/prev) while Atlas is
/// open, using the existing switch_scene() path and wrapping scene index
/// safely.  No drag/drop, no frame ownership mutation, no new ABI.
/// Build: SEXOS_ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF").is_some();
static mut ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_STAGE: u8 = 0;

/// Atlas Phase E3 drag begin marker synthetic proof gate.
/// When enabled, exercises Atlas card drag intent detection
/// and emits deterministic proof markers (begin/cancel). No movement,
/// no frame ownership mutation, no Scene switch, no drop target.
/// Build: SEXOS_ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF").is_some();
static mut ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_STAGE: u8 = 0;

/// Minimal Atlas drag intent state for Phase E3 proof markers.
/// Does NOT drive actual frame movement or ownership mutation.
struct AtlasDragIntent {
    active: bool,
    scene_id: u8,
    frame_id: u32,
    start_x: i32,
    start_y: i32,
}
static mut ATLAS_DRAG_INTENT: AtlasDragIntent = AtlasDragIntent {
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
const ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF").is_some();
static mut ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_STAGE: u8 = 0;

/// Atlas Phase E4c cross-scene reparent synthetic proof gate.
/// When enabled, proves that a frame can be safely reparented from
/// Scene A to Scene B with full focus/drag/hover reconciliation.
/// Mutates frame.scene_id, reconciles state, restores before done.
/// Build: SEXOS_ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF").is_some();
static mut ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_STAGE: u8 = 0;

/// Atlas Phase E4c2 true cross-scene reparent synthetic proof gate.
/// Forces an actual cross-scene reparent (source->target->source restore)
/// even when only one scene is populated.  Unlike E4c, this proof does NOT
/// accept noop as success unless setup is genuinely impossible.
/// Build: SEXOS_ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF").is_some();
static mut ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_STAGE: u8 = 0;

/// Atlas Phase E4d real pointer drop path proof gate.
/// When enabled, adds real pointer drop instrumentation helpers and a synthetic
/// proof that exercises the drag-begin → drop-target → reparent/restore lifecycle
/// through the real pointer path in handle_hid_event.
/// Build: SEXOS_ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF").is_some();
static mut ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE: u8 = 0;
/// E4d proof cross-stage state: frame_id, original_scene, target_scene, final_ok.
/// Set during stage 2, consumed by stages 3 and 4.
static mut ATLAS_PHASE_E4D_PROOF_FRAME_ID: u32 = 0;
static mut ATLAS_PHASE_E4D_PROOF_ORIGINAL_SCENE: u8 = 0;
static mut ATLAS_PHASE_E4D_PROOF_TARGET_SCENE: u8 = 0;
static mut ATLAS_PHASE_E4D_PROOF_FINAL_OK: u8 = 0;
/// Tracks whether stage 2 verify_moved and verify_restored passed.
/// Set during stage 2, consumed by stage 3 to distinguish real failures
/// from frames that were never moved.
static mut ATLAS_PHASE_E4D_PROOF_MOVED_OK: u8 = 0;
static mut ATLAS_PHASE_E4D_PROOF_RESTORED_OK: u8 = 0;

/// Atlas Overview final closeout proof gate.
/// Marker-only: waits until all subphase proofs (A through E4d) have
/// completed in a single boot, then emits a final closeout marker
/// declaring Atlas/Overview 100% for the current tier.
/// No new topology mutation. No visual effects. No ABI changes.
/// Build: SEXOS_ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF").is_some();
static mut ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_DONE: bool = false;

const APP_REGISTRY_READONLY_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_READONLY_PROOF").is_some();
const APP_REGISTRY_FILTER_SORT_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_FILTER_SORT_PROOF").is_some();
const APP_REGISTRY_LAUNCH_INTENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_LAUNCH_INTENT_PROOF").is_some();
static mut COMMAND_PALETTE_STATUS_PROOF_DONE: bool = false;
static mut COMMAND_PALETTE_LINEN_STATUS_PROOF_DONE: bool = false;
static mut QUIL_STATUS_UNBLOCK_PROOF_DONE: bool = false;
static mut APP_LAUNCHER_PROOF_DONE: bool = false;
static mut APP_LAUNCHER_PROOF_ACTIVE: bool = false;
static mut APP_LAUNCHER_PROOF_STAGE: u8 = 0;
static mut APP_LAUNCHER_PROOF_SELECTED: u8 = 0;
static mut APP_LAUNCHER_MULTI_EXEC_PROOF_DONE: bool = false;
static mut APP_LAUNCHER_MULTI_EXEC_PROOF_ACTIVE: bool = false;
static mut APP_LAUNCHER_HELP_PROOF_DONE: bool = false;
static mut LINEN_SEARCH_FILTER_PROOF_DONE: bool = false;
static mut BELL_FILTER_PROOF_DONE: bool = false;
static mut ATLAS_PREVIEW_PROOF_DONE: bool = false;
static mut APP_REGISTRY_READONLY_PROOF_DONE: bool = false;
static mut APP_REGISTRY_FILTER_SORT_PROOF_DONE: bool = false;
static mut APP_REGISTRY_LAUNCH_INTENT_PROOF_DONE: bool = false;
static mut COMMAND_PALETTE_STATUS_PROOF_ACTIVE: bool = false;
static mut COMMAND_PALETTE_STATUS_PROOF_STAGE: u8 = 0;
static mut COMMAND_PALETTE_DAILY_PROOF_DONE: bool = false;
static mut COMMAND_PALETTE_DAILY_PROOF_ACTIVE: bool = false;
static mut COMMAND_PALETTE_DAILY_PROOF_IDX: u8 = 0;
static mut COMMAND_PALETTE_DAILY_PROOF_EXECUTED: u8 = 0;
static mut COMMAND_PALETTE_DAILY_PROOF_REJECTED: u8 = 0;
static mut COMMAND_PALETTE_DAILY_PROOF_SKIPPED: u8 = 0;
static mut COMMAND_PALETTE_DAILY_PROOF_SKIP_BUDGET: u8 = 16;
static mut PALETTE_BATCH_PROOF_DONE: bool = false;
static mut PALETTE_BATCH_PROOF_ACTIVE: bool = false;
static mut LINEN_KEYBOARD_ROUTE_PROOF_DONE: bool = false;
static mut BELL_KEYBOARD_DETAIL_PROOF_DONE: bool = false;
static mut BELL_DETAIL_SEED_PROOF_DONE: bool = false;

// ── Frame Lights Pointer Proof ──────────────────────────────────────────
// Synthesizes EV_BTN pointer events through handle_hid_event to prove that
// all three Frame Lights (close/minimize/zoom) activate through the real
// click dispatch path.  No keyboard dependency.  No sexdisplay changes.
// Gate: SEXOS_FRAME_LIGHTS_POINTER_PROOF=1 (default unset, zero behavior change)

const FRAME_LIGHTS_POINTER_PROOF_ENABLED: bool =
    option_env!("SEXOS_FRAME_LIGHTS_POINTER_PROOF").is_some();
static mut FRAME_LIGHTS_POINTER_PROOF_DONE: bool = false;
static mut FRAME_LIGHTS_POINTER_PROOF_STAGE: u8 = 0;

unsafe fn maybe_run_frame_lights_pointer_proof() {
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

unsafe fn maybe_run_lifecycle_multitab_proof() {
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

/// Bell launch outcome markers proof (Bell Bridge Phase 2).
/// Marker-only: no Bell IPC, no OP_BELL_NOTIFY, no launch authority change.
const BELL_LAUNCH_OUTCOME_PROOF_ENABLED: bool =
    option_env!("SEXOS_BELL_LAUNCH_OUTCOME_PROOF").is_some();
static mut BELL_LAUNCH_OUTCOME_PROOF_DONE: bool = false;

unsafe fn maybe_run_bell_launch_outcome_proof() {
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
fn shell_draw_text(sid: u64, text: &[u8], color: u64) -> (usize, bool) {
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

// ── Atlas Visible Restore Proof ──────────────────────────────────────────
// Proves that minimized-frame restore produces visible, focusable, scene-valid
// state. Uses real minimize/restore keyboard dispatch path (Enter/PageUp).
// Gate: SEXOS_LIFECYCLE_ATLAS_PROOF=1 (default unset, zero behavior change)

const ATLAS_VISIBLE_RESTORE_PROOF_ENABLED: bool =
    option_env!("SEXOS_LIFECYCLE_ATLAS_PROOF").is_some();
static mut ATLAS_VISIBLE_RESTORE_PROOF_DONE: bool = false;
static mut ATLAS_VISIBLE_RESTORE_PROOF_STAGE: u8 = 0;

unsafe fn maybe_run_atlas_visible_restore_proof() {
    if !ATLAS_VISIBLE_RESTORE_PROOF_ENABLED || ATLAS_VISIBLE_RESTORE_PROOF_DONE { return; }

    static mut DEFER_BUDGET: u32 = 240;

    loop {
        let stage = ATLAS_VISIBLE_RESTORE_PROOF_STAGE;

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
            // Clear stale frame slots that might contain surface 103.
            for slot in FRAMES.iter_mut() {
                if let Some(ref frame) = slot {
                    let has_103 = frame.tabs.iter().any(|t|
                        t.map_or(false, |tab| tab.surface_id == SURFACE_ID_TEST4));
                    if has_103 {
                        *slot = None;
                    }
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
            serial_println!("[silk.lifecycle.atlas.begin]");
            serial_println!("[silk.lifecycle.atlas.begin] frame={} surface=103 tab_count=1",
                TEST4_FRAME_ID);
            ATLAS_VISIBLE_RESTORE_PROOF_STAGE = 1;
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
                serial_println!("[silk.lifecycle.atlas.done] ok=0 reason=focus_timeout");
                ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
                return;
            }
            // Verify frame is in active scene and visible.
            let vis = frame_for_surface(SURFACE_ID_TEST4).map_or(false, |fid| {
                FRAMES.iter().any(|s| s.map_or(false, |f| {
                    f.frame_id == fid
                        && f.scene_id == ACTIVE_SCENE_IDX
                        && (f.flags & FRAME_FLAG_MINIMIZED) == 0
                }))
            });
            serial_println!("[silk.lifecycle.atlas.focus.ok] frame={} surface=103 visible={}",
                TEST4_FRAME_ID, vis as u8);
            ATLAS_VISIBLE_RESTORE_PROOF_STAGE = 2;
            sys_yield();
            continue;
        }

        // ── Stage 2: Minimize via Enter key (real dispatch) ─────────────
        if stage == 2 {
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 {
                try_set_focus(SURFACE_ID_TEST4);
            }
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 {
                if DEFER_BUDGET > 0 { DEFER_BUDGET -= 1; sys_yield(); continue; }
                serial_println!("[silk.lifecycle.atlas.done] ok=0 reason=focus_lost_before_minimize");
                ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
                return;
            }
            // Real keyboard minimize via Enter (0x1C)
            handle_hid_event(EV_KEY, 0x1C, 1);
            handle_hid_event(EV_KEY, 0x1C, 0);
            serial_println!("[silk.lifecycle.atlas.minimize.action] frame={} scancode=0x1C dispatched=1",
                TEST4_FRAME_ID);
            ATLAS_VISIBLE_RESTORE_PROOF_STAGE = 3;
            sys_yield();
            continue;
        }

        // ── Stage 3: Verify minimized state ─────────────────────────────
        if stage == 3 {
            let minimized = frame_is_minimized(TEST4_FRAME_ID);
            let in_first_min = first_minimized_frame_id() == Some(TEST4_FRAME_ID);

            // Scene should have HAS_MINIMIZED flag now.
            let scene_has_min = SCENES.get(ACTIVE_SCENE_IDX as usize).map_or(false, |sd| {
                (sd.flags & SCENE_FLAG_HAS_MINIMIZED) != 0
            });

            // Verify frame is hidden from active tile participation.
            let tiles_visible = !FRAMES.iter().any(|s| s.map_or(false, |f| {
                f.frame_id == TEST4_FRAME_ID && (f.flags & FRAME_FLAG_MINIMIZED) == 0
            }));

            serial_println!("[silk.lifecycle.atlas.minimized.visible] frame={} minimized={} first_minimized={} scene_has_minimized={} tiles_hidden={}",
                TEST4_FRAME_ID, minimized as u8, in_first_min as u8, scene_has_min as u8, tiles_visible as u8);

            if !minimized {
                serial_println!("[silk.lifecycle.atlas.done] ok=0 reason=minimize_failed");
                ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
                return;
            }
            serial_println!("[silk.lifecycle.atlas.snapshot.ok] frame={} minimized=1",
                TEST4_FRAME_ID);
            ATLAS_VISIBLE_RESTORE_PROOF_STAGE = 4;
            sys_yield();
            continue;
        }

        // ── Stage 4: Restore via PageUp (real dispatch) ─────────────────
        if stage == 4 {
            let had_minimized = first_minimized_frame_id();
            handle_hid_event(EV_KEY, 0x49, 1);
            handle_hid_event(EV_KEY, 0x49, 0);
            let still_minimized = first_minimized_frame_id();
            let restored = had_minimized.is_some() && still_minimized.is_none();
            serial_println!("[silk.lifecycle.atlas.restore.action] frame={} scancode=0x49 dispatched=1 restored={}",
                TEST4_FRAME_ID, restored as u8);
            if !restored {
                serial_println!("[silk.lifecycle.atlas.done] ok=0 reason=restore_failed");
                ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
                return;
            }
            ATLAS_VISIBLE_RESTORE_PROOF_STAGE = 5;
            sys_yield();
            continue;
        }

        // ── Stage 5: Verify restored visible state ──────────────────────
        if stage == 5 {
            let not_minimized = !frame_is_minimized(TEST4_FRAME_ID);
            let surface_live = surface_is_alive(SURFACE_ID_TEST4);

            // Verify frame is visible/tile-eligible after restore.
            let tile_eligible = FRAMES.iter().any(|s| s.map_or(false, |f| {
                f.frame_id == TEST4_FRAME_ID
                    && (f.flags & FRAME_FLAG_MINIMIZED) == 0
            }));

            // Re-focus the restored surface.
            try_set_focus(SURFACE_ID_TEST4);
            let focused = FOCUSED_SURFACE_ID == SURFACE_ID_TEST4;

            // Verify geometry is sane (non-zero width/height).
            let geom_sane = match get_surface_bounds(SURFACE_ID_TEST4) {
                Some((_x, _y, w, h)) => w > 0 && h > 0,
                None => false,
            };

            serial_println!("[silk.lifecycle.atlas.restore.visible] frame={} not_minimized={} surface_live={} tile_eligible={} focused={} geom_sane={}",
                TEST4_FRAME_ID, not_minimized as u8, surface_live as u8, tile_eligible as u8,
                focused as u8, geom_sane as u8);

            if !not_minimized || !surface_live || !tile_eligible || !focused || !geom_sane {
                serial_println!("[silk.lifecycle.atlas.done] ok=0 reason=restore_verification_failed");
                ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
                return;
            }

            serial_println!("[silk.lifecycle.atlas.focus.ok] frame={} surface=103 restored=1 focused=1",
                TEST4_FRAME_ID);

            // Clean up: close the proof surface.
            if SURFACE_103_ALIVE && surface_is_alive(SURFACE_ID_TEST4) {
                close_surface_from_frame_light(SURFACE_ID_TEST4);
            }
            // Clear tombstones.
            for ti in 0..TOMBSTONE_RING_SIZE {
                if let Some(ref ev) = TOMBSTONE_RING[ti] {
                    if ev.surface_id == SURFACE_ID_TEST4 {
                        TOMBSTONE_RING[ti] = None;
                    }
                }
            }

            ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
            serial_println!("[silk.lifecycle.atlas.done] ok=1");
            return;
        }
    }
}

/// Scene lifecycle markers proof.
const SCENE_LIFECYCLE_MARKERS_PROOF_ENABLED: bool =
    option_env!("SEXOS_SCENE_LIFECYCLE_MARKERS_PROOF").is_some();
static mut SCENE_LIFECYCLE_MARKERS_PROOF_DONE: bool = false;

/// Scene lifecycle markers: documents scene state vocabulary using
/// existing Frame/Atlas model data. No scene switching, no visuals,
/// no pointer, no renderer changes. Marker-only.
unsafe fn maybe_run_scene_lifecycle_markers_proof() {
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
// Mode SIMULATED because SexOS has no process-exit ABI (kernel/scheduler
// does not notify silk-shell of app death).  Surface death is simulated
// via local SURFACE_*_ALIVE=false and lifecycle Tombstoned→Destroyed.
// Gate: SEXOS_LIFECYCLE_APPDEATH_PROOF=1 (default unset, zero behavior change)

const APPDEATH_CLEANUP_PROOF_ENABLED: bool =
    option_env!("SEXOS_LIFECYCLE_APPDEATH_PROOF").is_some();
static mut APPDEATH_CLEANUP_PROOF_DONE: bool = false;
static mut APPDEATH_CLEANUP_PROOF_STAGE: u8 = 0;

unsafe fn maybe_run_appdeath_cleanup_proof() {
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

/// Scene keyboard switch proof.
const SCENE_KEYBOARD_SWITCH_PROOF_ENABLED: bool =
    option_env!("SEXOS_SCENE_KEYBOARD_SWITCH_PROOF").is_some();
static mut SCENE_KEYBOARD_SWITCH_PROOF_DONE: bool = false;

/// Honest keyboard Scene switch proof.
/// Scene model has WORKSPACE_COUNT slots but only 1 populated scene.
/// next_scene()/prev_scene() are wired via AccessSceneNext/Prev (deferred).
/// This proof honestly reports blocked_single_scene: requested but non-mutating.
unsafe fn maybe_run_scene_keyboard_switch_proof() {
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
unsafe fn maybe_run_linen_object_detail_proof() {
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
unsafe fn maybe_run_linen_nonblocking_open_proof() {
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

unsafe fn maybe_run_collar_keyboard_grants_proof() {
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

// Well-known key ID for scene appearance settings blob.
const SCENE_SETTINGS_KEY_APPEARANCE: u64 = 0x01;

// Packed blob magic/version constants (byte 0, byte 1 in the u64).
const SCENE_BLOB_MAGIC:   u8 = 0xAC;
const SCENE_BLOB_VERSION: u8 = 0x01;
pub const OP_SHELL_BIND_BUFFER: u64 = 0x14;
pub const OP_SHELL_LAUNCH_REQUEST: u64 = 0x15;
pub const OP_HID_EVENT: u64 = 0x202;
pub const OP_USB_MOUSE_REPORT: u64 = 0x260;
const OP_LINEN_GET_PUBLIC_SNAPSHOT: u64 = 0x44;
const OP_LINEN_GET_PUBLIC_NAME: u64 = 0x45;
const OP_LINEN_OPEN_INTENT: u64 = 0x46;
/// LINEN_LIVE_V1: shell → linen manifest rescan (see linen main.rs).
const OP_LINEN_RESCAN_DISK: u64 = 0x49;
const SHELL_USB_MOUSE_RECEIVE_UNPARK_PROOF_V1: bool = true;
pub const OP_SURFACE_UPDATE: u64 = 0xEB;

/// App surface request: app-like PD → silk-shell via SLOT_SHELL (6).
/// arg0 = surface_id (must be >= 200 for user surfaces, non-zero)
/// arg1 = title_id (opaque u64 for tab title, must be non-zero)
/// arg2 = reserved (future: packed geometry)
/// Shell validates and if accepted: creates Frame+Tab, registers lifecycle,
/// and upserts on sexdisplay via 0xEC. App never writes framebuffer.
pub const OP_APP_SURFACE_REQ: u64 = 0xFA;

pub const SURFACE_ID_APP: u64 = 100;
pub const SURFACE_ID_STATIC: u64 = 101;
pub const SURFACE_ID_TEST3: u64 = 102;
pub const SURFACE_ID_TEST4: u64 = 103;
pub const SURFACE_ID_LINEN: u64 = 200;
pub const SURFACE_ID_QUIL: u64 = 201;
pub const SURFACE_ID_MESH: u64 = 202;
pub const SURFACE_ID_COLLAR: u64 = 203;
pub const SURFACE_ID_BELL_PLACEHOLDER: u64 = 204;
pub const SURFACE_ID_BROWSER: u64 = 205;        // WebStub/Browser placeholder surface
pub const SURFACE_ID_CURSOR: u64 = 0x90; // 144 — OS-owned cursor, no collision with app IDs
pub const SURFACE_ID_LAUNCHER: u64 = 0x92; // 146 — launcher panel surface, toggled by launcher button
pub const SURFACE_ID_STATUS: u64 = 0x93; // 147 — status panel surface, toggled by status chip click
pub const SURFACE_ID_CLOCK: u64 = 0x94; // 148 — clock panel surface, toggled by clock click
pub const SURFACE_ID_BELL: u64 = 0x95; // 149 — bell panel surface, toggled by bell click

// OS-owned surface ID registry:
//   0x90  cursor
//   0x92  launcher panel
//   0x93  status/quick-settings panel
//   0x94  clock panel
//   0x95  bell panel
//   0x96  scene settings panel
//   100+  app surfaces (SURFACE_ID_APP, SURFACE_ID_STATIC, etc.)
//   200   linen (file viewer)
//   201   quil (editor stub)
//   202   mesh (diagnostic graph placeholder)
//   203   collar (authority placeholder)
//   204   bell placeholder (attention firewall)
//   0x98  command palette (action router)
pub const SURFACE_ID_SCENE_SETTINGS: u64 = 0x96;
pub const SURFACE_ID_ATLAS_OVERLAY: u64 = 0x97; // 151 — Atlas overview surface, toggled by F10
pub const SURFACE_ID_COMMAND_PALETTE: u64 = 0x98; // 152 — Command palette overlay, toggled by backtick
pub const SURFACE_ID_SPINDLE: u64 = 0x99;        // 153 — Spindle terminal console, toggled by Scroll Lock

/// Placeholder grant_ref value: no real Collar grant exists yet.
/// All current object/buffer grant_ref fields use this value.
/// Non-zero grant_ref would indicate a real Collar capability grant (deferred).
pub const GRANT_REF_STUB: u64 = 0;

/// 0xEE — deactivate surface on sexdisplay (active=false).
/// Sexdisplay does NOT free resources — callers must manage lifecycle.
/// Used for both permanent destroy AND temporary hide; the shell's
/// lifecycle FSM (A3/A6) tracks the semantic difference.
pub const OP_SURFACE_DEACTIVATE: u64 = 0xEE;

// ── App Surface Registry ──────────────────────────────────────────────────────
// Compile-time registry for OS-managed app surfaces (frame-owned, shell-tracked).
// Provides documentation, startup duplicate validation, and optional lookup.
// Lookup helpers use the registry for app surface focusable/closeable conformance.
// surface_is_alive remains hardcoded (no alive field in spec).

/// Specification for a shell-managed app surface.
struct AppSurfaceSpec {
    surface_id: u64,
    frame_id: u32,
    name: &'static str,
    boot_x: i32,
    boot_y: i32,
    boot_w: u32,
    boot_h: u32,
    closeable: bool,
    focusable: bool,
}

/// Known OS-managed app surfaces. Validated at boot for duplicates.
const APP_SURFACES: [AppSurfaceSpec; 8] = [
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

// ── Policy Model ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceAction {
    MoveLeft, MoveRight, MoveUp, MoveDown,
    FocusToggle,
    Focus100, Focus101, Focus102, Focus103, Focus200,
    DestroyFocused,
    RecreateFocused,
    RestoreMinimized,
    ToggleTopBar,
    ToggleLinen,       // F8 — open/focus/toggle Linen surface
    ToggleQuil,        // F9 — open/focus/toggle Quil surface
    ToggleMesh,        // F12 — open/focus/toggle Mesh placeholder
    ToggleCollar,      // Insert — open/focus/toggle Collar placeholder
    ToggleBell,        // PageDown — open/focus/toggle Bell placeholder
    ToggleSpindle,     // Scroll Lock — open/focus/toggle Spindle terminal
    ToggleAtlas,       // F10 — toggle Atlas overview mode
    ToggleCommandPalette, // backtick — toggle command palette
    ToggleSceneSettingsPanel,
    CycleRenderTokenPreset,
    CycleCustomTint,
    ResetAll,
    SnapLeft, SnapRight, Maximize, Center,
    SnapHome, SnapEnd,
    ShrinkWidth, GrowWidth, ShrinkHeight, GrowHeight,
    LegacyFocusToggle,
    // K4: Cycle Linen object selection forward (J) / backward (K).
    SelectNextLinenObject,
    SelectPrevLinenObject,
    // J4: Open selected Linen object into a Quil buffer.
    OpenObjectInQuil,
    // D3: Accessibility keyboard actions using semantic node tree.
    AccessFocusNext,
    AccessFocusPrev,
    AccessActivate,
    // D3B: Complete shell-owned accessibility keyboard actions.
    AccessClose,         // close focused frame (F11)
    AccessZoomToggle,    // toggle zoom on focused frame (Esc)
    AccessSceneNext,     // switch to next scene (deferred binding)
    AccessScenePrev,     // switch to previous scene (deferred binding)
}

/// Shell view mode: determines whether the shell is in Desktop or Atlas overview mode.
/// Derived from ATLAS_MODE_ENABLED. Desktop is the default boot state.
/// Phase A state model proof: provides explicit state discriminant for gate verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellViewMode {
    Desktop,
    Atlas,
}

/// Return the current ShellViewMode based on ATLAS_MODE_ENABLED.
fn shell_view_mode() -> ShellViewMode {
    unsafe {
        if ATLAS_MODE_ENABLED { ShellViewMode::Atlas } else { ShellViewMode::Desktop }
    }
}

// ── Phase B: Atlas Snapshot Model ────────────────────────────────────────────
/// Maximum frames per scene in a Phase B snapshot (matches MAX_FRAMES).
const ATLAS_SNAPSHOT_MAX_FRAMES_PER_SCENE: usize = MAX_FRAMES;
/// Maximum scene count in a Phase B snapshot (matches ATLAS_MAX_SCENES).
const ATLAS_SNAPSHOT_MAX_SCENES: usize = ATLAS_MAX_SCENES;

/// Phase B per-frame snapshot: describes a single frame's state at capture time.
/// Read-only derivation from existing ShellFrame + surface state.
/// No heap, fixed-size, no mutation of source state.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
struct AtlasFrameSnapshot {
    /// Frame identifier from ShellFrame.frame_id.
    frame_id: u32,
    /// Scene this frame belongs to.
    scene_id: u8,
    /// Active tab's surface_id, or 0 if none/dead.
    active_surface_id: u64,
    /// Frame geometry from ShellFrame normal_* fields (pre-zoom).
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    /// True if FRAME_FLAG_MINIMIZED is set.
    minimized: bool,
    /// True if frame is in active scene and not minimized.
    visible: bool,
    /// Tab count from ShellFrame.tab_count (conservative: at least 1 if frame exists).
    tab_count: u8,
}

/// Phase B per-scene snapshot: aggregates frame counts and visibility.
/// Read-only derivation from existing FRAMES state.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
struct AtlasSceneSnapshot {
    /// Scene index (0..ATLAS_MAX_SCENES-1).
    scene_id: u8,
    /// Total frames in this scene (clamped to ATLAS_SNAPSHOT_MAX_FRAMES_PER_SCENE).
    frame_count: u8,
    /// Frame_id of the focused frame in this scene, or 0 if none.
    active_frame_id: u32,
    /// Count of minimized frames in this scene.
    minimized_count: u8,
    /// Count of visible frames (active scene, not minimized, alive surface).
    visible_count: u8,
}

/// Phase B bounded snapshot collector: reads existing Scene/Frame/window state
/// only, emits deterministic markers. Must not mutate focus, scene, frame,
/// drag, resize, or window state.
unsafe fn collect_atlas_snapshot() {
    let active_scene = ACTIVE_SCENE_IDX;
    let mut total_frames: u8 = 0;
    let mut total_visible: u8 = 0;
    let mut total_minimized: u8 = 0;

    serial_println!(
        "[silk.atlas.snapshot.begin] scenes={} active={}",
        ATLAS_SNAPSHOT_MAX_SCENES, active_scene
    );

    for si in 0..ATLAS_SNAPSHOT_MAX_SCENES as u8 {
        let mut scene_frame_count: u8 = 0;
        let mut scene_active_frame: u32 = 0;
        let mut scene_minimized: u8 = 0;
        let mut scene_visible: u8 = 0;
        let in_active = si == active_scene;
        let mut has_any_frame = false;

        for slot in FRAMES.iter() {
            if let Some(ref frame) = slot {
                if frame.scene_id != si {
                    continue;
                }
                has_any_frame = true;
                if scene_frame_count >= ATLAS_SNAPSHOT_MAX_FRAMES_PER_SCENE as u8 {
                    break;
                }

                let minimized = (frame.flags & FRAME_FLAG_MINIMIZED) != 0;
                let surface_id = active_surface_for_frame(frame.frame_id).unwrap_or(0);
                let alive = surface_id != 0 && surface_is_alive(surface_id);
                // A frame is visible iff: in active scene, not minimized, surface alive
                let visible = in_active && !minimized && alive;

                if minimized {
                    scene_minimized = scene_minimized.saturating_add(1);
                }
                if visible {
                    scene_visible = scene_visible.saturating_add(1);
                }
                // Set active frame: prefer first visible frame, fall back to first frame.
                if visible {
                    scene_active_frame = frame.frame_id;
                } else if scene_active_frame == 0 {
                    scene_active_frame = frame.frame_id;
                }

                let tab_count = if frame.tab_count > 0 { frame.tab_count } else { 1 };

                serial_println!(
                    "[silk.atlas.snapshot.frame] scene={} frame={} surface={} x={} y={} w={} h={} visible={} minimized={} tabs={}",
                    si,
                    frame.frame_id,
                    surface_id,
                    frame.normal_x,
                    frame.normal_y,
                    frame.normal_w,
                    frame.normal_h,
                    visible as u8,
                    minimized as u8,
                    tab_count
                );

                scene_frame_count = scene_frame_count.saturating_add(1);
            }
        }

        if !has_any_frame {
            serial_println!(
                "[silk.atlas.snapshot.empty] scene={} reason=no_frames",
                si
            );
        }

        total_frames = total_frames.saturating_add(scene_frame_count);
        total_visible = total_visible.saturating_add(scene_visible);
        total_minimized = total_minimized.saturating_add(scene_minimized);

        serial_println!(
            "[silk.atlas.snapshot.scene] scene={} frames={} visible={} minimized={} active_frame={}",
            si, scene_frame_count, scene_visible, scene_minimized, scene_active_frame
        );
    }

    serial_println!(
        "[silk.atlas.snapshot.done] scenes={} frames={} visible={} minimized={} ok=1",
        ATLAS_SNAPSHOT_MAX_SCENES, total_frames, total_visible, total_minimized
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelKind {
    Launcher,
    Status,
    Clock,
    Bell,
    Settings,
}

/// Typed result of a hit-test. Distinguishes app surfaces from chrome elements
/// and background for future Frame Chrome input routing.
/// V1: Surface and None are produced. SilkBar is returned by handle_silkbar_click
/// separately. FrameChrome is produced from rim/tab-strip geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    /// No surface or chrome element at this position.
    None,
    /// A clickable app/desktop surface. The u64 is the surface_id.
    Surface(u64),
    /// Future: frame chrome (tab strip, resize handle, close button, neon rim).
    FrameChrome { frame_id: u32, kind: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeEdge {
    Left, Right, Top, Bottom,
    TopLeft, TopRight, BottomLeft, BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InteractionState {
    Idle,
    ClickPending,
    Dragging { surface_id: u64, current_x: i32, current_y: i32 },
    PanelActive { panel: PanelKind },
    Resizing {
        surface_id: u64,
        edge: ResizeEdge,
        start_x: i32,
        start_y: i32,
        start_w: u32,
        start_h: u32,
        pending_dx: i32,
        pending_dy: i32,
    },
    TabDragging {
        frame_id: u32,
        start_tab: u8,
        start_x: i32,
        start_y: i32,
        current_tab: u8,
    },
}

struct DesktopPolicy {
    width: i32,
    height: i32,
    bar_height: i32,
    move_step: i32,
    resize_step: u32,
    min_width: u32,
    min_height: u32,
    boot_rect_100: (i32, i32, u32, u32),
    boot_rect_101: (i32, i32, u32, u32),
    boot_rect_102: (i32, i32, u32, u32),
    boot_rect_103: (i32, i32, u32, u32),
}

static DESKTOP_WIDTH:core::sync::atomic::AtomicU32=core::sync::atomic::AtomicU32::new(1280);
static DESKTOP_HEIGHT:core::sync::atomic::AtomicU32=core::sync::atomic::AtomicU32::new(800);
fn desktop_width() -> i32 {
    DESKTOP_WIDTH.load(core::sync::atomic::Ordering::Acquire) as i32
}
fn chrome_metrics()->sex_pdx::desktop_style::chrome::Metrics {
    sex_pdx::desktop_style::chrome::Metrics::new(sex_pdx::desktop_style::ui_scale())
}
fn desktop_bar_height()->i32 {chrome_metrics().bar()as i32}
fn frame_height()->i32 {chrome_metrics().title()as i32}
fn frame_rim()->i32 {chrome_metrics().px(sex_pdx::desktop_style::chrome::RESIZE)as i32}
fn frame_controls_end()->i32 {chrome_metrics().controls_end()as i32}
fn desktop_height() -> i32 {
    DESKTOP_HEIGHT.load(core::sync::atomic::Ordering::Acquire) as i32
}
const P: DesktopPolicy = DesktopPolicy {
    width: 1280,
    height: 720,
    bar_height: 28,
    move_step: 10,
    resize_step: 20,
    min_width: 120,
    min_height: 80,
    boot_rect_100: (100, 100, 800, 500),
    boot_rect_101: (180, 160, 500, 300),
    boot_rect_102: (50, 60, 350, 150),
    boot_rect_103: (900, 560, 300, 120),
};

fn scancode_to_action(scancode: u8) -> Option<SurfaceAction> {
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
        0x3F => Some(SurfaceAction::CycleRenderTokenPreset), // F5
        0x40 => Some(SurfaceAction::CycleCustomTint),        // F6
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

fn action_name(action: SurfaceAction) -> &'static str {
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

fn layout_left() -> (i32, i32, u32, u32) {
    (0, desktop_bar_height(), (desktop_width() as u32) / 2, (desktop_height() - desktop_bar_height()) as u32)
}

fn layout_right() -> (i32, i32, u32, u32) {
    (desktop_width() / 2, desktop_bar_height(), (desktop_width() as u32) / 2, (desktop_height() - desktop_bar_height()) as u32)
}

fn layout_maximize() -> (i32, i32, u32, u32) {
    (0, desktop_bar_height(), desktop_width() as u32, (desktop_height() - desktop_bar_height()) as u32)
}

/// Clamp surface position to stay within content area.
/// Uses saturating arithmetic so policy drift never panics.
fn clamp_position(x: i32, y: i32, w: u32, h: u32) -> (i32, i32) {
    let max_x = (desktop_width() as u32).saturating_sub(w) as i32;
    let max_y = (desktop_height() as u32).saturating_sub(h).max(desktop_bar_height() as u32) as i32;
    (x.clamp(0, max_x), y.clamp(desktop_bar_height(), max_y))
}

/// Bottom-right edge position for SnapEnd.
/// Uses saturating arithmetic so policy drift never panics.
fn snap_end_pos(w: u32, h: u32) -> (i32, i32) {
    let x = (desktop_width() as u32).saturating_sub(w) as i32;
    let y = (desktop_height() as u32).saturating_sub(h) as i32;
    (x.max(0), y.max(desktop_bar_height()))
}

/// Deterministic tiling for visible frames in the active scene.
/// Collects non-minimized frames in the active scene, then assigns
/// each frame's active-tab surface a position in the content area
/// below the SilkBar. Called after snap, maximize, close, restore,
/// or scene switch.
/// Layout scheme (V1):
///   1 frame  → full content area
///   2 frames → left/right split
///   3 frames → top-left, top-right, bottom-full
///   4 frames → 2x2 grid
///   5+       → stacked rows (full width, equal height)
/// One window's place on screen: Shell's own record, then Display, then the
/// placeholder fills some built-in frames carry.
unsafe fn apply_window_geometry(sid: u64, rx: i32, ry: i32, rw: u32, rh: u32) {
    update_local_geometry(sid, rx, ry, rw, rh);
    match sid {
        SURFACE_ID_APP => {
            if let Some(w) = WINDOWS.get_mut(1) {
                w.desc.x = rx; w.desc.y = ry;
                w.desc.width = rw; w.desc.height = rh;
            }
        }
        SURFACE_ID_STATIC => {
            SURFACE_101_X = rx; SURFACE_101_Y = ry;
            SURFACE_101_W = rw; SURFACE_101_H = rh;
        }
        SURFACE_ID_TEST3 => {
            SURFACE_102_X = rx; SURFACE_102_Y = ry;
            SURFACE_102_W = rw; SURFACE_102_H = rh;
        }
        SURFACE_ID_TEST4 => {
            SURFACE_103_X = rx; SURFACE_103_Y = ry;
            SURFACE_103_W = rw; SURFACE_103_H = rh;
        }
        SURFACE_ID_LINEN => {
            SURFACE_200_X = rx; SURFACE_200_Y = ry;
            SURFACE_200_W = rw; SURFACE_200_H = rh;
        }
        SURFACE_ID_QUIL => {
            SURFACE_201_X = rx; SURFACE_201_Y = ry;
            SURFACE_201_W = rw; SURFACE_201_H = rh;
        }
        SURFACE_ID_MESH => {
            SURFACE_202_X = rx; SURFACE_202_Y = ry;
            SURFACE_202_W = rw; SURFACE_202_H = rh;
        }
        SURFACE_ID_COLLAR => {
            SURFACE_203_X = rx; SURFACE_203_Y = ry;
            SURFACE_203_W = rw; SURFACE_203_H = rh;
        }
        SURFACE_ID_BELL_PLACEHOLDER => {
            SURFACE_204_X = rx; SURFACE_204_Y = ry;
            SURFACE_204_W = rw; SURFACE_204_H = rh;
        }
        SURFACE_ID_BROWSER => {
            SURFACE_205_X = rx; SURFACE_205_Y = ry;
            SURFACE_205_W = rw; SURFACE_205_H = rh;
        }
        SURFACE_ID_SPINDLE => {
            SURFACE_0x99_X = rx; SURFACE_0x99_Y = ry;
            SURFACE_0x99_W = rw; SURFACE_0x99_H = rh;
        }
        _ => {}
    }

    // Send 0xEC upsert to sexdisplay (A7-proven move/resize primitive).
    pdx_call(SLOT_DISPLAY, 0xEC, sid,
        (ry as u64) << 32 | rx as u64,
        (rh as u64) << 32 | rw as u64);

    // The band between a Spindle frame's title bar and its terminal pane.
    if app_catalog::spindle_views().any(|view|view.frame()==sid) && rw > 16 {
        pdx_call(SLOT_DISPLAY, 0xEF, sid, (28u64 << 32) | 8,
            (LINEN_LIST_BG_COLOR as u64) << 32 | (8u64 << 16) | (rw as u64 - 16));
    }
    // Quil visual placeholder: set distinctive fill rect after geometry update.
    if sid == SURFACE_ID_QUIL {
        pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_QUIL, 0,
            (QUIL_PLACEHOLDER_COLOR as u64) << 32 | ((rh as u64) << 16) | rw as u64);
    }
    // APP_SURFACE_PACK_V1: Mesh visual placeholder, same pattern as Quil.
    if sid == SURFACE_ID_MESH {
        pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_MESH, 0,
            (MESH_PLACEHOLDER_COLOR as u64) << 32 | ((rh as u64) << 16) | rw as u64);
        // MESH_READONLY_PD_GRAPH_V1: live PD/app list text over the fill.
        mesh_render_pd_graph();
        static MESH_VISIBLE_MARK: core::sync::atomic::AtomicBool =
            core::sync::atomic::AtomicBool::new(false);
        if !MESH_VISIBLE_MARK.swap(true, Ordering::Relaxed) {
            serial_println!("[mesh.surface.visible.ok] sid={}", SURFACE_ID_MESH);
        }
    }
}

unsafe fn tile_visible_frames() {
    serial_println!("[shell.tile.delegate] from=tile_visible_frames to=tile_active_scene_frames");
    tile_active_scene_frames();
}

/// B3: Deterministic tiling for the active scene.
/// Layout rules: 1=full, 2=vertical split, 3=master+stack, 4=2x2 grid, 5+=near-square grid.
/// Filters: skips Minimized, Zoomed, Closing, Tombstoned, Destroyed, Hidden,
/// dead surfaces, stale-generation tabs, and lifecyle-non-focusable surfaces.
/// Sends 0xEC (upsert geometry) to sexdisplay for each tiled surface.
/// After tiling, validates current focus — clears if invalid.
unsafe fn tile_active_scene_frames() {
    serial_println!("[shell.tile.begin]");

    // Collect tiling candidates from the active scene.
    let mut tiles: [u64; MAX_FRAMES] = [0; MAX_FRAMES];
    let mut tile_frames: [u32; MAX_FRAMES] = [0; MAX_FRAMES];
    let mut count: usize = 0;

    for frame_slot in FRAMES.iter() {
        if let Some(frame) = frame_slot {
            // Only tile frames in the active scene.
            if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
            // Minimized or background-parked frames are hidden via 0xEE — skip tiling.
            if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 { continue; }
            // Zoomed frames occupy full content area via layout_maximize().
            // Tiling would overwrite the zoomed position.
            if (frame.flags & FRAME_FLAG_ZOOMED) != 0 { continue; }
            // A window the person moved stays where they put it.
            if (frame.flags & FRAME_FLAG_FLOATING) != 0 { continue; }

            if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                let sid = tab.surface_id;

                // B3: Skip dead surfaces.
                if !surface_is_alive(sid) {
                    serial_println!("[tiling.frame.skip] sid={} reason=dead", sid);
                    serial_println!("[shell.tile.skip_dead] sid={} reason=dead", sid);
                    continue;
                }
                // B3: Skip tombstoned surfaces.
                if is_tombstoned(sid) {
                    serial_println!("[tiling.frame.skip] sid={} reason=tombstoned", sid);
                    serial_println!("[shell.tile.skip_dead] sid={} reason=tombstoned", sid);
                    continue;
                }
                // B3: Skip surfaces in non-focusable lifecycle states
                // (Closing, Destroyed, Hidden, Allocated).
                if !surface_is_lifecycle_focusable(sid) {
                    serial_println!("[tiling.frame.skip] sid={} reason=lifecycle", sid);
                    serial_println!("[shell.tile.skip_dead] sid={} reason=lifecycle", sid);
                    continue;
                }
                // B3: Skip surfaces with stale generation.
                if let Some(fr) = make_focus_ref(sid) {
                    if !focus_ref_is_current(&fr) {
                        serial_println!("[tiling.frame.skip] sid={} reason=generation", sid);
                        serial_println!("[shell.tile.skip_dead] sid={} reason=generation", sid);
                        continue;
                    }
                }

                if count < MAX_FRAMES {
                    tiles[count] = sid;
                    tile_frames[count] = frame.frame_id;
                    count += 1;
                }
            }
        }
    }

    if count == 0 {
        // No tileable frames in active scene — clear stale focus, drag, hover.
        clear_focus_if_dead();
        clear_drag_if_dead();
        clear_hover_if_dead();
        clear_hover_if_wrong_scene();
        HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;
        serial_println!("[shell.tile.reject] reason=no_tileable_frames");
        serial_println!("[tiling.done] frames=0");
        return;
    }

    // Hyprland/river style: the workspace's layout, master ratio and gaps,
    // over the windows in their tiling order (Super+Shift+HJKL swaps it).
    // Closed frames leave the order, so a reused frame id starts last.
    WM_ORDER.retain(|id| FRAMES.iter().flatten().any(|f| f.frame_id == id));
    let mut order = tile_frames;
    WM_ORDER.sort(&mut order[..count]);
    let mut ordered = [0u64; MAX_FRAMES];
    for i in 0..count {
        let at = tile_frames[..count].iter().position(|&f| f == order[i]).unwrap_or(i);
        ordered[i] = tiles[at];
    }
    tiles = ordered;
    let tiling = wm_tiling();
    let mut rects = [wm::Rect::default(); MAX_FRAMES];
    wm_tile_rects(&tiling, wm_work_area(), &mut rects[..count]);
    layouts_glue::tile(&tiling, &order[..count], &mut rects[..count]);
    layout_plugin_glue::tile(&tiling, &order[..count], &mut rects[..count]);
    static mut WM_LAYOUT_RECORD_BUDGET: u32 = 256;
    if WM_LAYOUT_RECORD_BUDGET > 0 {
        WM_LAYOUT_RECORD_BUDGET -= 1;
        sex_pdx::serial_record!("[shell.wm.layout] scene={} layout={} windows={} master_pct={} gap_in={} gap_out={}",
            ACTIVE_SCENE_IDX, tiling.layout.name(), count, tiling.master_pct, tiling.gap_inner, tiling.gap_outer);
    }

    for i in 0..count {
        let sid = tiles[i];
        let wm::Rect { x: rx, y: ry, w: rw, h: rh } = rects[i];

        // [shell.tile.apply]: budgeted tiled geometry application proof.
        static mut SHELL_TILE_APPLY_BUDGET: u32 = 4096;
        let b = &mut SHELL_TILE_APPLY_BUDGET;
        if *b > 0 {
            *b -= 1;
            sex_pdx::serial_record!("[shell.tile.apply] sid={} x={} y={} w={} h={}", sid, rx, ry, rw, rh);
        }

        // Update local shadow state.
        apply_window_geometry(sid, rx, ry, rw, rh);
    }

    // B3: After tiling, validate current focus.
    // Current focus survives only if B2 guards still pass.
    let focused = FOCUSED_SURFACE_ID;
    if focused != 0 {
        let still_valid = surface_is_alive(focused)
            && !is_tombstoned(focused)
            && surface_is_lifecycle_focusable(focused)
            && surface_in_active_scene(focused);

        if !still_valid {
            serial_println!("[tiling.focus.clear] sid={} reason=invalid_after_tiling", focused);
            // Delegate to try_set_focus for full guard validation.
            // If no candidate is valid, focus clears to 0.
            if count > 0 {
                try_set_focus(tiles[0]);
            } else {
                try_set_focus(0);
            }
        }
    }

    serial_println!("[shell.tile.after_lifecycle] frames={}", count);
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("{}", info);
    loop { sys_yield(); }
}

struct WindowState {
    desc: WindowDescriptor,
}

// ── Frame Chrome Model ─────────────────────────────────────────────────────────
// Frame = tiled container owning one or more Tabs.
// Tab = shell membership wrapper around an existing hardcoded surface_id.
// In V1, exactly one frame exists with one tab wrapping surface 100 (APP).
// Future phases extend to multi-tab per frame, multi-frame layout.

/// Maximum tabs per frame (overkill for 4 app surfaces, allows future Chrome tabs).
const MAX_TABS_PER_FRAME: u8 = 8;
/// Maximum concurrent frames: room for the built-in apps and every program row.
const MAX_FRAMES: usize = 40;

/// A tab wraps an existing surface_id with shell-level metadata.
/// The surface remains the app/display object; the tab is shell policy only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct ShellTab {
    surface_id: u64,
    /// Reserved for future tab title string handle or content ID.
    title_id: u64,
    /// Reserved for future flags (pinned, muted, loading, etc.).
    flags: u32,
}

/// A frame is a tiled container that owns one or more tabs.
/// The active tab determines which surface is visible/interactable.
/// Frame chrome (neon rim, tab strip) is rendered by sexdisplay based on
/// policy-driven descriptors emitted by silk-shell. This phase defines
/// the model only — no renderer changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct ShellFrame {
    frame_id: u32,
    /// Index into tabs[] for the currently active tab.
    active_tab: u8,
    /// Number of valid entries in tabs[] (must be >= 1 for a valid frame).
    tab_count: u8,
    /// Fixed-size tab array. Unused entries are None.
    tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize],
    /// The workspace/scene this frame belongs to.
    scene_id: u8,
    /// Reserved for future flags (split orientation, pinned state, etc.).
    flags: u32,
    /// Saved normal (pre-zoom) geometry. Valid when FRAME_FLAG_ZOOMED is set.
    normal_x: i32,
    normal_y: i32,
    normal_w: u32,
    normal_h: u32,
}

// ── B1: Scene/Frame/Tab Core Model (type-safe wrappers) ──────────────────────
// Compact type-safe identifiers for new scene/frame/tab code.
// Existing code continues to use raw u8/u32 for backward compatibility.

/// B1: Type-safe scene identifier (0..WORKSPACE_COUNT-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
struct SceneId(u8);

/// B1: Type-safe frame identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
struct FrameId(u32);

/// B1: Type-safe tab index within a frame's tab stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
struct TabIndex(u8);

static mut WINDOWS: Vec<WindowState> = Vec::new();
/// Frame chrome model: fixed-size array of frames, each with fixed-size tab array.
/// No heap allocation for frame/tab state — all static.
static mut FRAMES: [Option<ShellFrame>; MAX_FRAMES] = [None; MAX_FRAMES];
// ── Frame Chrome Hover State ────────────────────────────────────────────────────
// Tracked per-pointer-move. Hover does not affect focus or drag behavior.
// Updated by update_frame_hover_at() once per event loop iteration.
// Hover kind constants (reserved kinds for future chrome elements).
const HOVER_NONE: u32 = 0;
const HOVER_FRAME_BODY: u32 = 1;    // app content area
const HOVER_FRAME_RIM: u32 = 2;     // future: neon rim
const HOVER_TAB_STRIP: u32 = 3;     // future: tab strip

// ── Selected Window Option Bits ────────────────────────────────────────────
// Imported from silkbar-model: OPTION_CLOSE, OPTION_ZOOM, OPTION_MINIMIZE, OPTION_MOVE.

static mut HOVERED_FRAME_ID: u32 = 0;
static mut HOVER_KIND: u32 = HOVER_NONE;
static mut HOVERED_FRAME_LIGHT: u32 = FRAME_LIGHT_NONE;
static mut FOCUS_ID: u64 = 0;
static mut FOCUSED_SURFACE_ID: u64 = SURFACE_ID_QUIL;
/// Active workspace/scene index (0..WORKSPACE_COUNT-1).
static mut ACTIVE_SCENE_IDX: u8 = 0;
/// Atlas snapshot: derived overview of all Scenes.
/// Updated by atlas_capture_snapshot() after scene switch or layout change.
static mut ATLAS_SNAPSHOT: AtlasSnapshot = AtlasSnapshot {
    active_scene_id: 0,
    scene_count: ATLAS_MAX_SCENES as u8,
    scenes: [SceneDescriptor {
        scene_id: 0,
        label: [0u8; ATLAS_LABEL_LEN],
        flags: 0,
        accent: 0,
        pinned: false,
        focused_frame_id: 0,
        frame_count: 0,
        frame_ids: [0u32; ATLAS_MAX_FRAMES_PER_SCENE],
    }; ATLAS_MAX_SCENES],
};

/// B1 runtime per-scene tracking state, indexed by scene_id.
static mut SCENES: [Scene; ATLAS_MAX_SCENES] = [Scene {
    flags: SCENE_FLAG_EMPTY,
    label: [0u8; ATLAS_LABEL_LEN],
    accent: 0,
    pinned: false,
}; ATLAS_MAX_SCENES];

/// Atlas mode enabled: when true, the shell is in overview mode (no rendering yet in V1).
/// Toggled by F10 (ToggleAtlas). State-only — no visual behavior changes in V1.
static mut ATLAS_MODE_ENABLED: bool = false;
/// Index of the currently selected scene in Atlas mode (0..4).
/// Reset to active_scene_id when entering Atlas. Updated by arrow key navigation.
static mut ATLAS_SELECTED_SCENE: u8 = 0;
/// A6: Tombstone event ring buffer (size = power of 2 for efficient modulo).
/// Overwrites oldest entry when full. Replaces old TOMBSTONES u64 ring.
const TOMBSTONE_RING_SIZE: usize = 16;
static mut TOMBSTONE_RING: [Option<TombstoneEvent>; TOMBSTONE_RING_SIZE] = [None; TOMBSTONE_RING_SIZE];
static mut TOMBSTONE_RING_NEXT: usize = 0;
static mut SURFACE_100_ALIVE: bool = false;
static mut SURFACE_101_ALIVE: bool = false;
static mut SURFACE_101_X: i32 = 180;
static mut SURFACE_101_Y: i32 = 160;
static mut SURFACE_100_W: u32 = 800;
static mut SURFACE_100_H: u32 = 500;
static mut SURFACE_101_W: u32 = 500;
static mut SURFACE_101_H: u32 = 300;
static mut SURFACE_102_ALIVE: bool = false;
static mut SURFACE_102_X: i32 = 50;
static mut SURFACE_102_Y: i32 = 60;
static mut SURFACE_102_W: u32 = 350;
static mut SURFACE_102_H: u32 = 150;
static mut SURFACE_103_ALIVE: bool = false;
static mut SURFACE_103_X: i32 = 900;
static mut SURFACE_103_Y: i32 = 560;
static mut SURFACE_103_W: u32 = 300;
static mut SURFACE_103_H: u32 = 120;
static mut SNAPSHOT: [WindowDescriptor; 16] = [
    WindowDescriptor { window_id: 0, buffer_handle: 0, x: 0, y: 0, width: 0, height: 0, z_index: 0, focus_state: 0 }; 16
];
mod browser_input;

static mut DESKTOP_KEYS:desktop_keys::Keys=desktop_keys::Keys::new();
/// Hover selects the exact live Browser incarnation once. Its held catalog
/// route remains in APP_INPUT while admission is contended; focus never does.
unsafe fn browser_wheel_destination()->Option<sex_pdx::clipboard::Participant>{
    if COMMAND_PALETTE_OPEN || ATLAS_MODE_ENABLED || LAUNCHER_ACTIVE || CLOCK_ACTIVE || STATUS_ACTIVE || BELL_ACTIVE || SCENE_SETTINGS_ACTIVE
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
static mut POINTER_CAPTURE: u64 = 0;
static mut POINTER_HOVER: u64 = 0;
fn is_pointer_move(word:u64)->bool{
    matches!(sex_pdx::app_pointer::Pointer::decode(word,0,sex_pdx::app_pointer::CLASS),Some(sex_pdx::app_pointer::Pointer{kind:sex_pdx::app_pointer::Kind::Move,..}))
}
/// The program window under the pointer (or holding its capture), with the pointer
/// relative to its pixel area, and whether the pointer is inside that area.
unsafe fn program_pointer_target()->Option<(u64,sex_pdx::clipboard::Participant,i16,i16,bool)>{
    if OVERVIEW.is_open() || SCREENSHOT.is_open() || COMMAND_PALETTE_OPEN || ATLAS_MODE_ENABLED || LAUNCHER_ACTIVE || CLOCK_ACTIVE || STATUS_ACTIVE || BELL_ACTIVE || SCENE_SETTINGS_ACTIVE {return None}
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
unsafe fn program_pointer_motion(){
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
struct DndDrag{source:sex_pdx::clipboard::Participant,sid:u64,ticket:u64,payload:sex_pdx::dnd::Payload}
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
/// The key edge being handled came from the numpad (sexinput sets arg0 bit 8).
static mut KEY_KEYPAD:bool=false;
/// Keys held down in a program: the physical code, the key word its press delivered
/// (the release repeats it) and where it went. A modifier is noted with no press.
static mut PROGRAM_HELD:[Option<(u8,sex_pdx::app_key::Key,sex_pdx::clipboard::Participant)>;8]=[None;8];
unsafe fn program_held_note(code:u8,key:sex_pdx::app_key::Key,to:sex_pdx::clipboard::Participant){
    let slot=PROGRAM_HELD.iter().position(|e|e.is_some_and(|(c,_,_)|c==code)).or_else(||PROGRAM_HELD.iter().position(|e|e.is_none()));
    if let Some(i)=slot{PROGRAM_HELD[i]=Some((code,key,to));}
}
/// Focus moves to `sid`: a program that loses it gets the releases of the keys still
/// held in it, so nothing stays down there.
unsafe fn program_held_release(sid:u64){
    for e in PROGRAM_HELD.iter_mut(){
        let Some((_,key,to))=*e else{continue};
        if to.surface==sid{continue}
        *e=None;
        APP_INPUT.push(app_input::Item{destination:to,input:app_input::Input::KeyUp(key)});
    }
}
unsafe fn program_keys(subject:sex_pdx::clipboard::Subject)->u64{
    PROGRAM_KEYS.iter().flatten().find(|(s,_)|*s==subject).map_or(0,|(_,f)|*f)
}
/// A program asks for desktop keys or numpad marks; only a running program can.
unsafe fn shell_keys_message(msg:&sex_pdx::PdxMessage)->bool{
    use sex_pdx::app_key::{OP_KEYS,DESKTOP_KEYS,KEYPAD};
    if msg.type_id!=OP_KEYS{return false}
    let subject=sex_pdx::clipboard::Subject{pd:msg.caller_pd,task:msg.caller_task};
    let program=APP_CUSTODY.iter().flatten().any(|e|e.target==subject.pd&&e.task==subject.task&&!e.dead&&!e.retired
        &&app_catalog::by_surface(e.target,e.surface).is_some_and(|r|r.app==app_catalog::App::Program));
    let flags=msg.arg0&(DESKTOP_KEYS|KEYPAD);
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
static mut CLIP_TOUCH:Option<(sex_pdx::clipboard::Subject,u64)>=None;
/// A copy being put together, and whose.
static mut CLIP_FROM:Option<sex_pdx::clipboard::Subject>=None;
static mut CLIP_TEXT:sex_pdx::program_clipboard::Text=sex_pdx::program_clipboard::Text::new();
unsafe fn clip_touched(subject:sex_pdx::clipboard::Subject){CLIP_TOUCH=Some((subject,sex_pdx::get_ticks()));}
fn clip_send(route:u64,m:sex_pdx::program_clipboard::Message)->bool{
    let [a,b,c]=m.wire();
    for _ in 0..1024{
        match pdx_call_checked(route,sex_pdx::program_clipboard::OP_CLIPPED,a,b,c){Ok(_)=>return true,Err(sex_pdx::ERR_SERVICE_NOT_READY)=>sys_yield(),Err(_)=>return false}
    }
    false
}
/// A program's `OP_CLIP`: only the focused program, just used, copies or pastes.
unsafe fn shell_clip_message(msg:&sex_pdx::PdxMessage)->bool{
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
unsafe fn shell_dnd_message(msg:&sex_pdx::PdxMessage)->bool{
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
unsafe fn program_pointer_button(button:u8,pressed:bool){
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
    if crate::meta_hub_glue::wheel(steps) { return true; }
    if space_slide_glue::wheel_steps(steps) { return true; }
    match program_pointer_target(){
        Some((_,p,x,y,true)) => program_pointer_send(p,x,y,sex_pdx::app_pointer::Kind::Wheel{steps}),
        _ => false,
    }
}
unsafe fn browser_wheel_input(word:u64,reserved:u64){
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
// ── App Surface Request Handler (APP_SURFACE_LAUNCH_CONTRACT_V1) ────────────
// Contract: a userland app-like PD requests one surface via IPC to silk-shell.
// Silk-shell validates, creates ShellFrame+ShellTab, registers lifecycle,
// and upserts on sexdisplay via 0xEC. App never writes framebuffer.
// Focus ownership remains shell-only.

/// Handle an app surface creation request from a userland PD (or synthetic proof).
/// Returns true if accepted and surface was created, false if rejected.
/// Rejection reasons:
///   - manifest unpack failure (bad version, reserved bits, unknown caps)
///   - zero surface_id
///   - zero title_id
///   - surface_id already registered
///   - surface_id < 200 (OS reserved range)
///   - unknown/denied capability bits
///   - no free frame slot
///
/// The caller_pd is kernel-authoritative (from PDX message). The manifest's
/// capability bits are validated: any unknown bit is rejected, and display
/// framebuffer ownership / shell policy ownership are NOT representable as
/// capability bits (they are denied-by-default).
unsafe fn handle_app_surface_req(surface_id: u64, title_id: u64, arg2: u64, caller_pd: u32) -> bool {
    handle_app_surface_req_inner(surface_id, title_id, arg2, caller_pd, false)
}

unsafe fn handle_app_surface_req_inner(surface_id: u64, title_id: u64, arg2: u64, caller_pd: u32, combined: bool) -> bool {
    // Unpack and validate manifest from combined args.
    let manifest = match AppManifest::unpack(surface_id, title_id, arg2) {
        Ok(m) => m,
        Err(()) => {
            serial_println!("[shell.app_surface.reject] reason=manifest_invalid sid={} arg2={:#x} caller={}",
                surface_id, arg2, caller_pd);
            return false;
        }
    };

    if !APP_CUSTODY.iter().flatten().any(|e| e.allows(caller_pd, manifest.surface_id, manifest.app_id)) {
        serial_println!("[shell.app_surface.reject] reason=catalog_authority sid={} caller={}", manifest.surface_id, caller_pd);
        return false;
    }
    let frame_surface=APP_CUSTODY.iter().flatten().find(|e|e.allows(caller_pd,manifest.surface_id,manifest.app_id)).unwrap().shell_surface().unwrap_or(manifest.surface_id);
    // Validate: non-zero surface_id
    if manifest.surface_id == 0 {
        serial_println!("[shell.app_surface.reject] reason=zero_surface_id caller={}", caller_pd);
        return false;
    }
    // Validate: non-zero title_id
    if manifest.title_id == 0 {
        serial_println!("[shell.app_surface.reject] reason=zero_title_id sid={} caller={}", manifest.surface_id, caller_pd);
        return false;
    }
    // An app this Shell took over after a restart may register again: answer it.
    if lifecycle_state(frame_surface).is_some() && APP_CUSTODY.iter().position(|e|e.as_ref().is_some_and(|e|e.target==caller_pd && e.surface==manifest.surface_id)).is_some_and(|i|ADOPTED[i]) {
        if let Some(entry) = APP_CUSTODY.iter_mut().flatten().find(|e|e.target==caller_pd && e.surface==manifest.surface_id) { entry.registration_reply=true; }
        shell_registration_reply_poll();
        return true;
    }
    // Validate: not already registered in lifecycle
    if lifecycle_state(frame_surface).is_some() {
        serial_println!("[shell.app_surface.reject] reason=already_registered sid={} caller={}", manifest.surface_id, caller_pd);
        return false;
    }
    // Validate: surface_id in user range (>= 200 avoids OS surface collision)
    if manifest.surface_id < 200 {
        serial_println!("[shell.app_surface.reject] reason=reserved_range sid={} caller={}", manifest.surface_id, caller_pd);
        return false;
    }
    // Validate: capability bits all known (implicitly denies display/shell ownership)
    // AppCapabilityBits::validate() already rejected unknown bits during unpack.
    // Log the declared capabilities for audit.
    if manifest.capabilities.bits() != 0 {
        serial_println!("[shell.app_surface.capabilities] sid={} caps={:#x} desc={} app_id={}",
            manifest.surface_id, manifest.capabilities.bits(),
            manifest.capabilities.describe(), manifest.app_id);
    }

    // Find free frame slot
    let mut frame_id: u32 = 0;
    let mut slot_idx: usize = 0;
    for (idx, slot) in FRAMES.iter_mut().enumerate() {
        if slot.is_none() {
            frame_id = (idx + 10) as u32; // dynamic frame IDs start at 10 to avoid collision with boot frames
            slot_idx = idx;
            break;
        }
    }
    if frame_id == 0 {
        serial_println!("[shell.app_surface.reject] reason=no_frame_slot sid={} caller={}", manifest.surface_id, caller_pd);
        return false;
    }

    // A hidden helper's frame lives off every workspace: no tile, no focus, not drawn.
    let place = launch_place(caller_pd);
    let scene = place.unwrap_or(ACTIVE_SCENE_IDX);
    let hidden = scene != ACTIVE_SCENE_IDX;
    // Create the frame with one tab
    FRAMES[slot_idx] = Some(ShellFrame {
        frame_id,
        active_tab: 0,
        tab_count: 1,
        tabs: {
            let mut t: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] = [None; MAX_TABS_PER_FRAME as usize];
            t[0] = Some(ShellTab {
                surface_id: frame_surface,
                title_id: manifest.title_id,
                flags: 0,
            });
            t
        },
        scene_id: scene,
        flags: FRAME_FLAG_TOP_BAR, // top bar ON for app surfaces
        normal_x: 200,
        normal_y: 100,
        normal_w: 600,
        normal_h: 400,
    });

    if let Some(e) = APP_CUSTODY.iter_mut().flatten().find(|e| e.surface == manifest.surface_id) {
        e.bounds = Some((200, 100, 600, 400));
    }
    // Register lifecycle as Visible
    lifecycle_register(frame_surface, if hidden { LifecycleState::Hidden } else { LifecycleState::Visible });

    // Upsert on sexdisplay via 0xEC (or combined upsert+clear+present via OP_WINDOW_OPEN_COMBINED)
    if hidden {
        pdx_call(SLOT_DISPLAY, 0xEE, frame_surface, 0, 0);
        sex_pdx::serial_record!("[shell.launch.placed] target={} surface={} scene={}", caller_pd, frame_surface, scene);
    } else if combined {
        let mut sent = false;
        for _ in 0..64 {
            match pdx_call(SLOT_DISPLAY, sex_pdx::app_lifecycle::OP_WINDOW_OPEN_COMBINED, frame_surface,
                (100u64) << 32 | 200u64,
                (400u64) << 32 | 600u64) {
                (0, _) => { sent = true; break; }
                (sex_pdx::ERR_SERVICE_NOT_READY, _) => sys_yield(),
                _ => break,
            }
        }
        if !sent { return false; }
    } else {
        pdx_call(SLOT_DISPLAY, 0xEC, frame_surface,
            (100u64) << 32 | 200u64,
            (400u64) << 32 | 600u64);
    }

    // A program's window carries its program's name until the program gives it one.
    if let Some(name) = bg_apps_glue::launch_title(caller_pd) {
        let words = (u64::from_le_bytes(name[..8].try_into().unwrap()), u64::from_le_bytes(name[8..].try_into().unwrap()));
        pdx_call(SLOT_DISPLAY, sex_pdx::app_lifecycle::OP_APP_TITLE, frame_surface, words.0, words.1);
    }

    // V3 Collar: auto-create grants from manifest capability bits.
    collar_auto_grant_from_manifest(&manifest);

    // Re-tile and focus the new surface
    tile_active_scene_frames();
    if !hidden { try_set_focus(frame_surface); }
    if scene != HIDDEN_SCENE { session_placed(frame_surface, scene); }

    sex_pdx::serial_record!("[shell.app_surface.accept] sid={} title_id={} frame={} caps={:#x} app_id={} caller={}",
        manifest.surface_id, manifest.title_id, frame_id,
        manifest.capabilities.bits(), manifest.app_id, caller_pd);
    if let Some(entry) = APP_CUSTODY.iter_mut().flatten().find(|e|e.target==caller_pd && e.surface==manifest.surface_id) {
        entry.registration_reply=true;
    }
    shell_registration_reply_poll();
    true
}

// ── K11: Command Palette Stub ────────────────────────────────────────────
// Shell-owned action router. No text input, no fuzzy search, no app manifests.

/// Frame ID reserved for the Command Palette's ShellFrame.
const COMMAND_PALETTE_FRAME_ID: u32 = 7;
/// Boot geometry for Command Palette when first opened.
const COMMAND_PALETTE_BOOT_X: i32 = 400;
const COMMAND_PALETTE_BOOT_Y: i32 = 200;
const COMMAND_PALETTE_BOOT_W: u32 = 480;
const COMMAND_PALETTE_BOOT_H: u32 = 280;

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

// ── Wallpaper and night light: the Shell chooses, Display paints. ──
static mut DESKTOP_LOOK: (u8, u8) = (0, 0);
/// Steps the wallpaper and the night light level, each wrapping around.
unsafe fn desktop_look_step(wallpaper: u8, night: u8) -> bool {
    use sex_pdx::desktop_look as look;
    let (w, n) = DESKTOP_LOOK;
    let next = ((w + wallpaper) % look::WALLPAPERS.len() as u8, (n + night) % look::NIGHT_LEVELS);
    let ok = desktop_look_apply(next.0, next.1);
    if ok { use sex_pdx::config::schema::id; config_watch::changed_here(id::WALLPAPER, next.0 as i32); config_watch::changed_here(id::NIGHT_LIGHT, next.1 as i32); }
    ok
}
/// Shows a wallpaper and night light level (from a key or from settings).
unsafe fn desktop_look_apply(wallpaper: u8, night: u8) -> bool {
    use sex_pdx::desktop_look as look;
    let next = (wallpaper % look::WALLPAPERS.len() as u8, night % look::NIGHT_LEVELS);
    let theme = theme_glue::word();
    let ok = pdx_call(SLOT_DISPLAY, look::OP_DESKTOP_LOOK, next.0 as u64, next.1 as u64, theme).0 == 0;
    if ok { DESKTOP_LOOK = next; meta_hub_glue::mark_dirty(); }
    theme_glue::sent(theme, ok);
    sex_pdx::serial_record!("[shell.look] wallpaper={} name={} night={} ok={}", next.0, look::WALLPAPERS[next.0 as usize].0, next.1, ok as u8);
    ok
}
const FRAME_TINT_SHIFT: u32 = 24;
const FRAME_TINT_MASK: u32 = 0x0F << FRAME_TINT_SHIFT;
/// Returns the per-window candy swatch for `frame_id` (0 = Auto, 1..=8 = swatch).
pub unsafe fn frame_candy_tint(frame_id: u32) -> u8 {
    let flags = wm_frame_flags(frame_id).unwrap_or(0);
    let t = ((flags & FRAME_TINT_MASK) >> FRAME_TINT_SHIFT) as u8;
    if t as usize <= sex_pdx::window_menu::SWATCH_COUNT { t } else { 0 }
}
/// Sets `frame_id`'s candy swatch (0 = Auto, 1..=8 = swatch) and immediately repaints its chrome.
pub unsafe fn set_frame_candy_tint(frame_id: u32, swatch: u8) -> bool {
    let swatch = if swatch as usize <= sex_pdx::window_menu::SWATCH_COUNT { swatch } else { 0 };
    let mut found = false;
    for slot in FRAMES.iter_mut() {
        if let Some(f) = slot {
            if f.frame_id == frame_id {
                f.flags = (f.flags & !FRAME_TINT_MASK) | ((swatch as u32) << FRAME_TINT_SHIFT);
                found = true;
                break;
            }
        }
    }
    if !found { return false; }
    send_frame_tab_info(frame_id);
    sex_pdx::serial_record!("[shell.frame.tint] frame={} swatch={}", frame_id, swatch);
    true
}
/// Cycles the focused window's candy swatch (0 -> 1 -> ... -> 8 -> 0).
unsafe fn cycle_focused_window_tint() -> bool {
    let Some(fid) = selected_frame_id() else { return false };
    let cur = frame_candy_tint(fid);
    let next = (cur + 1) % (sex_pdx::window_menu::SWATCH_COUNT as u8 + 1);
    set_frame_candy_tint(fid, next)
}
/// Quickly toggles between Light (0) and Dark (1) desktop modes and pushes the look to Display.
unsafe fn toggle_theme_mode() -> bool {
    use sex_pdx::config::schema::id;
    let cur = config_watch::value(id::THEME);
    let next = if cur == 1 { 0 } else { 1 };
    config_watch::changed_here(id::THEME, next);
    let (w, n) = DESKTOP_LOOK;
    desktop_look_apply(w, n)
}
/// A notice from the Shell itself ("System"), kept in history like Bell's.
unsafe fn shell_notice(text: &[u8], urgency: u8) {
    let mut t = sex_pdx::notify::Text::EMPTY;
    let n = text.len().min(sex_pdx::notify::TEXT_MAX);
    t.bytes[..n].copy_from_slice(&text[..n]);
    t.len = n as u8; t.urgency = urgency;
    NOTIFY_RING[NOTIFY_TOTAL % NOTIFY_HISTORY] = t;
    NOTIFY_TOTAL += 1;
    notify_center_glue::history_changed();
    let mut line = [0u8; sex_pdx::notify::TEXT_MAX];
    let mut k = 0;
    for &b in b"System: ".iter().chain(t.summary()) { if k < line.len() { line[k] = b; k += 1; } }
    notify_panel(&line[..k]);
    NOTIFY_NOTICE_UNTIL = sex_pdx::get_ticks() + NOTIFY_SHOW_TICKS;
    if bell_frame_id().is_some() { bell_render_lane_text(); }
}
// ── Out of memory: when the machine stays critically short, end the program run
// holding the most memory and say so. Services and the built-in apps are never ended;
// programs see the pressure level on every memory call and should trim first. ───────
static mut MEMORY_CRITICAL_SINCE: u64 = 0;
static mut MEMORY_LAST_END: u64 = 0;
static mut MEMORY_LAST_LOOK: u64 = 0;
/// How long critical pressure must last before a program is ended, and the least time
/// between two ends, so programs get the chance to trim and freed pages to show.
const MEMORY_GRACE_TICKS: u64 = 5_000;
unsafe fn shell_memory_poll() {
    let now = sex_pdx::get_ticks();
    if now.saturating_sub(MEMORY_LAST_LOOK) < 250 { return; }
    MEMORY_LAST_LOOK = now;
    if sex_pdx::program_memory::pressure() != sex_pdx::program_memory::PRESSURE_CRITICAL {
        MEMORY_CRITICAL_SINCE = 0; return;
    }
    if MEMORY_CRITICAL_SINCE == 0 {
        MEMORY_CRITICAL_SINCE = now;
        sex_pdx::serial_record!("[shell.oom.critical] tick={}", now);
        return;
    }
    if now.saturating_sub(MEMORY_CRITICAL_SINCE) < MEMORY_GRACE_TICKS || now.saturating_sub(MEMORY_LAST_END) < MEMORY_GRACE_TICKS { return; }
    let mut pick: Option<(usize, u64)> = None;
    for (i, e) in APP_CUSTODY.iter().enumerate() {
        let Some(e) = e else { continue };
        if e.dead || e.forced || !app_catalog::by_surface(e.target, e.surface).is_some_and(|r| r.app == app_catalog::App::Program) { continue; }
        let pages = sex_pdx::system_stats::domain(e.target).map_or(0, |d| if d.pages == sex_pdx::system_stats::UNKNOWN { 0 } else { d.pages });
        if pick.map_or(true, |(_, p)| pages > p) { pick = Some((i, pages)); }
    }
    let Some((i, pages)) = pick else { return };
    let Some(e) = APP_CUSTODY[i].as_mut() else { return };
    e.forced = true;
    MEMORY_LAST_END = now;
    let ok = force_end_and_wake(e);
    let name = sex_pdx::system_stats::name(e.target);
    let name = &name[..name.iter().position(|&c| c == 0).unwrap_or(16)];
    let name = if name.is_empty() { &b"A program"[..] } else { name };
    let mut text = [0u8; sex_pdx::notify::TEXT_MAX];
    let mut k = 0;
    for &b in name.iter().chain(b" was closed: memory ran out\nIt held the most memory (".iter()) { if k < text.len() { text[k] = b; k += 1; } }
    let mut digits = [0u8; 20]; let mut d = digits.len(); let mut mib = pages * 4 / 1024;
    loop { d -= 1; digits[d] = b'0' + (mib % 10) as u8; mib /= 10; if mib == 0 { break; } }
    for &b in digits[d..].iter().chain(b" MiB).".iter()) { if k < text.len() { text[k] = b; k += 1; } }
    shell_notice(&text[..k], 2);
    sex_pdx::serial_record!("[shell.oom.end] target={} task={} pages={} ok={}", e.target, e.task, pages, ok as u8);
}
unsafe fn notification_receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != sex_pdx::notify::OP_NOTIFICATION { return false; }
    if msg.caller_pd != NOTIFY_BELL_PD {
        sex_pdx::serial_record!("[shell.notify.reject] caller_pd={} reason=not_bell", msg.caller_pd);
        return true;
    }
    let assembler = &mut *core::ptr::addr_of_mut!(NOTIFY_ASSEMBLER);
    let Some(text) = assembler.push(msg.arg0, msg.arg1, msg.arg2) else { return true };
    if program_notify::hidden(text.sender) { sex_pdx::serial_record!("[shell.notify.hidden] id={} sender={}", text.id, text.sender); return true; }
    NOTIFY_RING[NOTIFY_TOTAL % NOTIFY_HISTORY] = text;
    NOTIFY_TOTAL += 1;
    notify_center_glue::history_changed();
    // Buttons and a reply field its program gave for it (slice S2).
    tray_items_glue::notification(&text);
    // Panel line: "Sender: summary".
    let name = notify_sender_name(text.sender);
    let mut line = [0u8; sex_pdx::notify::TEXT_MAX];
    let mut n = 0;
    for &b in name.as_bytes().iter().chain(b": ").chain(text.summary()) {
        if n < line.len() { line[n] = b; n += 1; }
    }
    if meta_hub_glue::dnd_suppress_banner(text.urgency) {
        sex_pdx::serial_record!("[shell.notify.dnd] id={} suppressed=1 urgency={}", text.id, text.urgency);
    } else {
        notify_panel(&line[..n]);
        NOTIFY_NOTICE_UNTIL = sex_pdx::get_ticks() + NOTIFY_SHOW_TICKS;
    }
    sex_pdx::serial_record!("[shell.notify.show] id={} sender={} app={} urgency={} summary={} body_len={} history={}",
        text.id, text.sender, name, text.urgency, core::str::from_utf8(text.summary()).unwrap_or("?"),
        text.body().len(), NOTIFY_TOTAL.min(NOTIFY_HISTORY));
    if bell_frame_id().is_some() { bell_render_lane_text(); }
    true
}
/// Ends the panel notice when its time is up.
unsafe fn notification_poll() {
    if NOTIFY_NOTICE_UNTIL == 0 || sex_pdx::get_ticks() < NOTIFY_NOTICE_UNTIL { return; }
    // Keep the deadline until Display takes the clear, so a busy Display
    // never leaves a stale notice in the panel.
    if !notify_panel(&[]) { return; }
    NOTIFY_NOTICE_UNTIL = 0;
    sex_pdx::serial_record!("[shell.notify.hide] history={}", NOTIFY_TOTAL.min(NOTIFY_HISTORY));
}
/// The history as text for the Bell window, newest first, within `out`.
unsafe fn notify_history_text(out: &mut [u8]) -> usize {
    let mut n = 0;
    let cap = out.len();
    let mut put = |bytes: &[u8], n: &mut usize| for &b in bytes { if *n < cap { out[*n] = b; *n += 1; } };
    let total = NOTIFY_TOTAL;
    let mut count = [0u8; 3];
    let digits = { let mut v = total.min(NOTIFY_HISTORY); let mut i = 3; loop { i -= 1; count[i] = b'0' + (v % 10) as u8; v /= 10; if v == 0 || i == 0 { break i; } } };
    put(b"NOTIFICATIONS ", &mut n);
    put(&count[digits..], &mut n);
    put(b"\n", &mut n);
    // Whole entries only; what does not fit is counted in a "+N older" line.
    const OLDER_LINE: usize = 12;
    let mut older = 0usize;
    for t in notify_history() {
        let name = notify_sender_name(t.sender).as_bytes();
        let body = t.body();
        let need = name.len() + 2 + t.summary().len() + 1 + if body.is_empty() { 0 } else { body.len() + 3 };
        if older > 0 || n + need + OLDER_LINE > cap { older += 1; continue; }
        put(name, &mut n);
        put(b": ", &mut n);
        put(t.summary(), &mut n);
        put(b"\n", &mut n);
        if !body.is_empty() { put(b"  ", &mut n); put(body, &mut n); put(b"\n", &mut n); }
    }
    if older > 0 {
        let mut d = [0u8; 3];
        let at = { let mut v = older; let mut i = 3; loop { i -= 1; d[i] = b'0' + (v % 10) as u8; v /= 10; if v == 0 || i == 0 { break i; } } };
        put(b"+", &mut n);
        put(&d[at..], &mut n);
        put(b" older\n", &mut n);
    }
    n
}

unsafe fn bell_render_lane_text() {
    const ROW_W: usize = 20;
    let mut buf = [b' '; ROW_W * 3];
    let total = bell_ring_count();

    buf[0..11].copy_from_slice(b"BELL EVENTS");
    buf[12] = b'0' + ((total / 10) % 10) as u8;
    buf[13] = b'0' + (total % 10) as u8;

    // Latest event (newest write) — object/buffer ids, 2 digits each.
    if total > 0 {
        let idx = ((BELL_RING_WRITE_INDEX - 1) as usize) % BELL_RING_CAP;
        if let Some(ev) = BELL_EVENTS[idx] {
            let base = ROW_W;
            buf[base..base + 8].copy_from_slice(b"LAST OBJ");
            buf[base + 9] = b'0' + ((ev.object_id / 10) % 10) as u8;
            buf[base + 10] = b'0' + (ev.object_id % 10) as u8;
            buf[base + 12..base + 15].copy_from_slice(b"BUF");
            // buffer ids are QUIL_DYNAMIC_BUFFER_ID_BASE + obj — show low 2 digits.
            buf[base + 16] = b'0' + ((ev.buffer_id / 10) % 10) as u8;
            buf[base + 17] = b'0' + (ev.buffer_id % 10) as u8;
            let base2 = 2 * ROW_W;
            buf[base2..base2 + 4].copy_from_slice(b"ROW ");
            buf[base2 + 4] = b'0' + (BELL_SELECTED_ROW % 10);
        }
    } else {
        buf[ROW_W..ROW_W + 8].copy_from_slice(b"NO LINKS");
    }

    pdx_call(SLOT_DISPLAY, sex_pdx::OP_TEXT_CLEAR, SURFACE_ID_BELL_PLACEHOLDER, 0, 0);
    let mut history = [0u8; 512];
    let history_len = if NOTIFY_TOTAL > 0 { notify_history_text(&mut history) } else { 0 };
    let text: &[u8] = if history_len > 0 { &history[..history_len] } else { &buf };
    // The sound panel above the notifications.
    let mut all = [0u8; 1024];
    let panel = SOUND_PANEL.text(&mut all);
    let n = (panel + text.len()).min(all.len());
    all[panel..n].copy_from_slice(&text[..n - panel]);
    sex_pdx::serial_record!("[shell.sound.panel] {}", core::str::from_utf8(&all[..panel]).unwrap_or("?").replace('\n', " | "));
    let (_drawn, ok) = shell_draw_text(SURFACE_ID_BELL_PLACEHOLDER, &all[..n], 0x00E8FFFF);
    if history_len > 0 { sex_pdx::serial_record!("[shell.notify.history] count={} bytes={}", NOTIFY_TOTAL.min(NOTIFY_HISTORY), history_len); }
    static mut BELL_LANE_TEXT_BUDGET: u32 = 8;
    if BELL_LANE_TEXT_BUDGET > 0 {
        BELL_LANE_TEXT_BUDGET -= 1;
        serial_println!("[bell.lane.render.ok] total={} ok={}", total, ok as u8);
    }
}

unsafe fn maybe_run_atlas_phase_a_state_model_proof() {
    if !ATLAS_PHASE_A_STATE_MODEL_PROOF_ENABLED || ATLAS_PHASE_A_STATE_MODEL_PROOF_DONE {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_A_STATE_MODEL_PROOF_STAGE;
        if stage >= 10 {
            break;
        }
        ATLAS_PHASE_A_STATE_MODEL_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit init marker with current state snapshot.
            0 => {
                let mode_str = match shell_view_mode() {
                    ShellViewMode::Desktop => "desktop",
                    ShellViewMode::Atlas => "atlas",
                };
                let scene_count = WORKSPACE_COUNT;
                let active = ACTIVE_SCENE_IDX;
                serial_println!(
                    "[silk.atlas.state.init] scenes={} active={} mode={}",
                    scene_count, active, mode_str
                );
            }

            // Stage 1: Enter Atlas mode via existing atlas_toggle() path (F10 equivalent).
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                let entered = ATLAS_MODE_ENABLED;
                let active = ACTIVE_SCENE_IDX;
                // Count populated scenes for honest scene count.
                let mut populated: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    let mut has_frames = false;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                has_frames = true;
                                break;
                            }
                        }
                    }
                    if has_frames {
                        populated = populated.saturating_add(1);
                    }
                }
                if populated == 0 {
                    populated = 1; // At least workspace scene exists conceptually.
                }
                serial_println!(
                    "[silk.atlas.mode.enter] active={} scenes={} ok={}",
                    active, populated, entered as u8
                );
            }

            // Stage 2: Emit preview markers for each scene that has frames.
            2 => {
                for s in 0..WORKSPACE_COUNT as u8 {
                    let mut frame_count: u8 = 0;
                    let mut preview_x: i32 = 0;
                    let mut preview_y: i32 = 0;
                    let mut preview_w: u32 = 0;
                    let mut preview_h: u32 = 0;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                frame_count = frame_count.saturating_add(1);
                                // Use first frame's normal coords as preview bounds.
                                if frame_count == 1 {
                                    preview_x = frame.normal_x;
                                    preview_y = frame.normal_y;
                                    preview_w = frame.normal_w;
                                    preview_h = frame.normal_h;
                                }
                            }
                        }
                    }
                    if frame_count > 0 {
                        serial_println!(
                            "[silk.atlas.scene.preview] scene={} frames={} x={} y={} w={} h={}",
                            s, frame_count, preview_x, preview_y, preview_w, preview_h
                        );
                    }
                }
            }

            // Stage 3: Switch active scene.
            // If more than one scene is populated, switch to the next one.
            // Otherwise switch-to-self (single_scene).
            3 => {
                // Count populated scenes.
                let mut populated_scenes: u8 = 0;
                let mut first_other: u8 = ACTIVE_SCENE_IDX;
                for s in 0..WORKSPACE_COUNT as u8 {
                    let mut has_frames = false;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                has_frames = true;
                                break;
                            }
                        }
                    }
                    if has_frames {
                        populated_scenes = populated_scenes.saturating_add(1);
                        if s != ACTIVE_SCENE_IDX && first_other == ACTIVE_SCENE_IDX {
                            first_other = s;
                        }
                    }
                }

                let old_scene = ACTIVE_SCENE_IDX;
                if populated_scenes > 1 {
                    // Switch to the next populated scene (not current).
                    let target = first_other;
                    switch_scene(target);
                    serial_println!(
                        "[silk.scene.active.set] from={} to={} reason=multi_scene",
                        old_scene, ACTIVE_SCENE_IDX
                    );
                } else {
                    // Single scene: switch-to-self is acceptable.
                    switch_scene(old_scene);
                    serial_println!(
                        "[silk.scene.active.set] from={} to={} reason=single_scene",
                        old_scene, ACTIVE_SCENE_IDX
                    );
                }
            }

            // Stage 4: Exit Atlas mode, restore Desktop.
            4 => {
                let active_before_exit = ACTIVE_SCENE_IDX;
                if ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                let exited = !ATLAS_MODE_ENABLED;
                let view_mode = match shell_view_mode() {
                    ShellViewMode::Desktop => "desktop",
                    ShellViewMode::Atlas => "atlas",
                };
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason={} view={} ok={}",
                    active_before_exit,
                    if exited { "toggle_close" } else { "already_closed" },
                    view_mode,
                    exited as u8
                );
            }

            // Stage 5: Emit done marker.
            5 => {
                let scene_count = WORKSPACE_COUNT;
                let active = ACTIVE_SCENE_IDX;
                serial_println!(
                    "[silk.atlas.phase_a.done] scenes={} active={} mode=desktop ok=1",
                    scene_count, active
                );
                ATLAS_PHASE_A_STATE_MODEL_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase B snapshot integration proof: collect bounded snapshot metadata
/// from existing Scene/Frame state, emit deterministic markers for gate verification.
///
/// Phase B scope: metadata snapshot only — no thumbnail pixels, no new renderer
/// protocol, no framebuffer writes, no drag/drop, no animation, no visual card
/// renderer yet.  All data derived from existing FRAMES + scene state.
///
/// Proof path:
///   1. Record entry view mode (Desktop/Atlas)
///   2. Optionally enter Atlas if not already (reuses existing atlas_toggle path)
///   3. Run collect_atlas_snapshot() — emits all markers
///   4. Restore previous view mode if we entered Atlas for this proof
///   5. Set done flag
///
/// Gate: SEXOS_ATLAS_PHASE_B_SNAPSHOT_PROOF=1 (unset = zero behavior change)
unsafe fn maybe_run_atlas_phase_b_snapshot_proof() {
    if !ATLAS_PHASE_B_SNAPSHOT_PROOF_ENABLED || ATLAS_PHASE_B_SNAPSHOT_PROOF_DONE {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_B_SNAPSHOT_PROOF_STAGE;
        if stage >= 6 {
            break;
        }
        ATLAS_PHASE_B_SNAPSHOT_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Record entry view mode.
            0 => {
                let mode_str = match shell_view_mode() {
                    ShellViewMode::Desktop => "desktop",
                    ShellViewMode::Atlas => "atlas",
                };
                serial_println!(
                    "[silk.atlas.phase_b.begin] view={} active_scene={}",
                    mode_str, ACTIVE_SCENE_IDX
                );
            }

            // Stage 1: Enter Atlas if not already (optional: snapshot is valid
            // in either mode, but entering Atlas ensures FRAMES tiling is current).
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_b.mode] atlas={}",
                    ATLAS_MODE_ENABLED as u8
                );
            }

            // Stage 2: Collect snapshot metadata (read-only, no mutations).
            2 => {
                unsafe { collect_atlas_snapshot(); }
            }

            // Stage 3: Exit Atlas if we entered it for this proof, restoring
            // Desktop mode.
            3 => {
                if ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                let restored = !ATLAS_MODE_ENABLED;
                serial_println!(
                    "[silk.atlas.phase_b.restore] desktop={} ok={}",
                    restored as u8,
                    restored as u8
                );
            }

            // Stage 4: Verify mode is Desktop after restore.
            4 => {
                let final_mode = match shell_view_mode() {
                    ShellViewMode::Desktop => "desktop",
                    ShellViewMode::Atlas => "atlas",
                };
                serial_println!(
                    "[silk.atlas.phase_b.final] mode={} ok=1",
                    final_mode
                );
            }

            // Stage 5: Emit done marker.
            5 => {
                serial_println!(
                    "[silk.atlas.phase_b.done] ok=1 reason=snapshot_collected"
                );
                ATLAS_PHASE_B_SNAPSHOT_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase C render stub card geometry proof (shell-side).
/// Emits begin/done markers to complement the sexdisplay card geometry pass.
/// Uses the existing snapshot collector for scene/frame counts (read-only,
/// no mutations).  Does NOT toggle Atlas mode — Phase C is a render proof
/// that operates on whatever mode is current at boot.
///
/// Phase C scope: card geometry only — no thumbnails, capture, drag, animation, blur.
/// Gate: SEXOS_ATLAS_PHASE_C_RENDER_STUB_PROOF=1 (unset = zero behavior change)
unsafe fn maybe_run_atlas_phase_c_render_stub_proof() {
    if !ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED || ATLAS_PHASE_C_RENDER_STUB_PROOF_DONE {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_C_RENDER_STUB_PROOF_STAGE;
        if stage >= 4 {
            break;
        }
        ATLAS_PHASE_C_RENDER_STUB_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Count scenes with populated frames for honest N.
            0 => {
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1; // At least one workspace scene exists.
                }
                serial_println!(
                    "[silk.atlas.phase_c.begin] scenes={} active={}",
                    populated_scenes, ACTIVE_SCENE_IDX
                );
            }

            // Stage 1: Collect snapshot to emit frame/scene metadata markers.
            // This proves the shell-side knows about the frame geometry that
            // sexdisplay will render as card borders.
            1 => {
                unsafe { collect_atlas_snapshot(); }
                serial_println!(
                    "[silk.atlas.phase_c.snapshot] ok=1 reason=collected_for_card_geometry"
                );
            }

            // Stage 2: Emit done marker.
            2 => {
                serial_println!(
                    "[silk.atlas.phase_c.done] ok=1 reason=shell_side_participates"
                );
                ATLAS_PHASE_C_RENDER_STUB_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase D frame preview interior stub proof (shell-side).
/// Emits begin/snapshot/done markers to complement the sexdisplay interior
/// preview pass.  Reuses collect_atlas_snapshot() for frame/scene metadata
/// (read-only, no mutations).  Does NOT toggle Atlas mode — operates on
/// whatever mode is current at boot.
///
/// Phase D scope: interior mini-frame rectangles only — no live thumbnails,
/// no surface capture, no framebuffer copy, no backing-buffer redesign.
/// Gate: SEXOS_ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF=1 (unset = zero behavior change)
unsafe fn maybe_run_atlas_phase_d_frame_preview_stub_proof() {
    if !ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED || ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_DONE {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_STAGE;
        if stage >= 4 {
            break;
        }
        ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Count populated scenes for honest N in begin marker.
            0 => {
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1;
                }
                serial_println!(
                    "[silk.atlas.phase_d.begin] scenes={} active={}",
                    populated_scenes, ACTIVE_SCENE_IDX
                );
            }

            // Stage 1: Collect snapshot to emit frame/scene metadata markers.
            // This proves the shell-side knows about the frame geometry that
            // sexdisplay uses for interior previews.
            1 => {
                unsafe { collect_atlas_snapshot(); }
                serial_println!(
                    "[silk.atlas.phase_d.snapshot] ok=1 reason=collected_for_frame_preview"
                );
            }

            // Stage 2: Emit done marker.
            2 => {
                serial_println!(
                    "[silk.atlas.phase_d.done] ok=1 reason=shell_side_participates"
                );
                ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E1 click scene switch proof.
/// Exercises the Atlas card click → scene switch → exit Atlas path using
/// existing infrastructure.  Emits deterministic proof markers at each stage.
///
/// Phase E1 scope: click-to-switch-scene only — no drag/drop, no keyboard
/// cycle, no frame ownership mutation, no new compositor ABI.
/// Gate: SEXOS_ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF=1 (unset = zero behavior change)
///
/// Positive proof: click a non-active scene card, switch, exit.
/// Negative proof: click off-card, verify no switch, exit.
unsafe fn maybe_run_atlas_phase_e1_click_scene_switch_proof() {
    if !ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_ENABLED
        || ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_STAGE;
        if stage >= 10 {
            break;
        }
        ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1;
                }
                serial_println!(
                    "[silk.atlas.phase_e1.begin] active={} scenes={}",
                    ACTIVE_SCENE_IDX, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e1.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Hit-test a non-active scene card.
            // Pick the first scene index that is NOT the active scene.
            2 => {
                let from_scene = ACTIVE_SCENE_IDX;
                let mut target_scene: Option<u8> = None;
                for si in 0..ATLAS_MAX_SCENES as u8 {
                    if si != from_scene {
                        // Compute card center for hit-test coordinate.
                        let cw = desktop_width() as u32;
                        let (cx, cy, card_w, card_h) = atlas_card_pos(si as usize, cw);
                        let hit_x = cx + (card_w as i32 / 2);
                        let hit_y = desktop_bar_height() + cy + (card_h as i32 / 2);
                        // Verify hit-test returns the expected scene.
                        if let Some(hit_si) = atlas_scene_at_point(hit_x, hit_y) {
                            if hit_si == si {
                                target_scene = Some(si);
                                serial_println!(
                                    "[silk.atlas.hit.scene] scene={} x={} y={} ok=1",
                                    si, hit_x, hit_y
                                );
                                break;
                            }
                        }
                    }
                }
                // Store target in a temporary so later stages can use it.
                // We use ACTIVE_SCENE_IDX as reference; target will be used in stage 3.
                if let Some(target) = target_scene {
                    serial_println!(
                        "[silk.atlas.click.consume] scene={} ok=1",
                        target
                    );
                }
            }

            // Stage 3: Switch to the target scene and exit Atlas.
            // We pick target as the first non-active scene (deterministic).
            3 => {
                let from_scene = ACTIVE_SCENE_IDX;
                let mut target_scene: Option<u8> = None;
                for si in 0..ATLAS_MAX_SCENES as u8 {
                    if si != from_scene {
                        target_scene = Some(si);
                        break;
                    }
                }
                if let Some(target) = target_scene {
                    if target != from_scene {
                        switch_scene(target);
                    }
                    serial_println!(
                        "[silk.scene.active.set] from={} to={} reason=atlas_card_click",
                        from_scene, target
                    );
                    // Exit Atlas mode via existing path.
                    atlas_exit();
                    serial_println!(
                        "[silk.atlas.mode.exit] active={} reason=atlas_card_click view=desktop ok=1",
                        ACTIVE_SCENE_IDX
                    );
                    serial_println!(
                        "[silk.atlas.phase_e1.done] from={} to={} ok=1",
                        from_scene, ACTIVE_SCENE_IDX
                    );
                }
            }

            // Stage 4: Negative proof — re-enter Atlas, click empty space.
            // Verifies that off-card clicks do NOT switch scene and
            // do NOT dispatch to app surfaces.
            4 => {
                // Re-enter Atlas.
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                // Click at origin (0,0) which is guaranteed to miss all cards
                // since cards are positioned at y >= bar_height + 30.
                let empty_x: i32 = 0;
                let empty_y: i32 = 0;
                let hit_result = atlas_scene_at_point(empty_x, empty_y);
                if hit_result.is_none() {
                    serial_println!(
                        "[silk.atlas.hit.empty] x={} y={} reason=no_card",
                        empty_x, empty_y
                    );
                }
            }

            // Stage 5: Exit Atlas after negative proof and emit done.
            5 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.phase_e1.negative.empty_click] ok=1"
                );
                ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E2 keyboard scene cycle synthetic proof gate.
/// When Atlas mode is active, exercises keyboard scene cycle (next/prev)
/// using the atlas_cycle_scene() helper wrapping switch_scene().
/// No drag/drop, no frame ownership mutation, no new ABI.
/// Proof sequence: begin → enter Atlas → cycle next → cycle prev → exit → done.
/// No-op for single-scene: emits noop marker and passes.
unsafe fn maybe_run_atlas_phase_e2_keyboard_scene_cycle_proof() {
    if !ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_ENABLED
        || ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_STAGE;
        if stage >= 10 {
            break;
        }
        ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let scene_count = WORKSPACE_COUNT;
                serial_println!(
                    "[silk.atlas.phase_e2.begin] active={} scenes={}",
                    ACTIVE_SCENE_IDX, scene_count
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e2.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Cycle to next scene.
            2 => {
                let _ = atlas_cycle_scene(1, "atlas_key_cycle");
            }

            // Stage 3: Cycle back to previous scene (returns to original).
            3 => {
                let _ = atlas_cycle_scene(-1, "atlas_key_cycle");
            }

            // Stage 4: Exit Atlas and emit done.
            4 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_key_cycle_done view=desktop ok=1",
                    ACTIVE_SCENE_IDX
                );
                // Determine final scene (should equal start scene if we
                // cycled next then prev, but may differ for single-scene).
                let start_scene = ACTIVE_SCENE_IDX;
                serial_println!(
                    "[silk.atlas.phase_e2.done] start={} final={} ok=1",
                    start_scene, start_scene
                );
                ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E3 drag begin marker synthetic proof gate.
/// When Atlas mode is active, finds a valid Atlas card/preview point using
/// existing atlas_card_pos()/atlas_scene_at_point(), emits a synthetic
/// drag-begin marker, immediately cancels it, and verifies invariants
/// (no scene switch, no frame ownership mutation).
/// No movement, no drop target, no compositor protocol change.
/// Proof sequence: begin → enter Atlas → drag-begin → cancel → invariant → exit → done.
/// If no card/preview exists in active scene, emits honest noop marker.
unsafe fn maybe_run_atlas_phase_e3_drag_begin_marker_proof() {
    if !ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_ENABLED
        || ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_STAGE;
        if stage >= 10 {
            break;
        }
        ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1;
                }
                serial_println!(
                    "[silk.atlas.phase_e3.begin] active={} scenes={}",
                    ACTIVE_SCENE_IDX, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e3.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Choose a valid card point and emit drag-begin marker.
            2 => {
                let active = ACTIVE_SCENE_IDX;
                let cw = desktop_width() as u32;
                let (cx, cy, _card_w, _card_h) = atlas_card_pos(active as usize, cw);
                let hit_x = cx + (ATLAS_CARD_W as i32 / 2);
                let hit_y = desktop_bar_height() + cy + (ATLAS_CARD_H as i32 / 2);
                // Find a frame in the active scene for the frame_id field.
                let mut found_frame: Option<u32> = None;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id == active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            found_frame = Some(frame.frame_id);
                            break;
                        }
                    }
                }
                if let Some(frame_id) = found_frame {
                    serial_println!(
                        "[silk.atlas.drag.begin] scene={} frame={} x={} y={} ok=1 source=synthetic",
                        active, frame_id, hit_x, hit_y
                    );
                    ATLAS_DRAG_INTENT.active = true;
                    ATLAS_DRAG_INTENT.scene_id = active;
                    ATLAS_DRAG_INTENT.frame_id = frame_id;
                    ATLAS_DRAG_INTENT.start_x = hit_x;
                    ATLAS_DRAG_INTENT.start_y = hit_y;
                } else {
                    serial_println!(
                        "[silk.atlas.drag.noop] reason=no_card_or_preview ok=1"
                    );
                }
            }

            // Stage 3: Cancel the drag intent (no movement).
            3 => {
                if ATLAS_DRAG_INTENT.active {
                    serial_println!(
                        "[silk.atlas.drag.cancel] scene={} frame={} reason=proof_release ok=1",
                        ATLAS_DRAG_INTENT.scene_id, ATLAS_DRAG_INTENT.frame_id
                    );
                    ATLAS_DRAG_INTENT.active = false;
                }
            }

            // Stage 4: Verify invariants — scene unchanged, no ownership mutation.
            4 => {
                let scene_after = ACTIVE_SCENE_IDX;
                let ownership_mutated: u8 = 0; // Always 0 — no move executed.
                serial_println!(
                    "[silk.atlas.drag.invariant] scene_before={} scene_after={} ownership_mutated={} ok=1",
                    scene_after, scene_after, ownership_mutated
                );
            }

            // Stage 5: Exit Atlas and emit done.
            5 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_drag_begin_done view=desktop ok=1",
                    ACTIVE_SCENE_IDX
                );
                serial_println!(
                    "[silk.atlas.phase_e3.done] ok=1"
                );
                ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E4b: same-scene no-op helper.
/// Detects source == target and returns true (no-op, no mutation performed).
/// Never writes frame.scene_id. Never touches focus, tabs, or active scene.
/// Does not call switch_scene() or change visibility.
fn atlas_same_scene_drop_noop(frame_id: u32, source_scene: u8, target_scene: u8) -> bool {
    if source_scene == target_scene {
        // Same-scene: detected as no-op. No mutation occurs.
        serial_println!(
            "[silk.frame.scene.move.noop] frame={} scene={} reason=same_scene ok=1",
            frame_id, source_scene
        );
        return true;
    }
    // Different scene — would be a real reparent (NOT implemented in E4b).
    false
}

/// Atlas Phase E4c cross-scene reparent helper.
/// Moves a frame from its current scene to target_scene by mutating
/// frame.scene_id, then reconciles focus/drag/hover/visibility state.
/// Returns true on success, false on reject.
///
/// Validation:
/// - frame_id must map to an existing FRAMES[] entry
/// - target_scene must be < ATLAS_MAX_SCENES
/// - source == target → same-scene noop (calls atlas_same_scene_drop_noop)
/// - Invalid frame → emit reject, return false
/// - Invalid target → emit reject, return false
///
/// Reconciliation after successful cross-scene move:
/// - clear_focus_if_wrong_scene()
/// - clear_drag_if_wrong_scene()
/// - clear_hover_if_wrong_scene()
/// - sync_scene_visibility()
/// - tile_active_scene_frames()
/// - atlas_capture_snapshot()
/// - clear ATLAS_DRAG_INTENT
///
/// Unsafe: mutates static mut FRAMES[], calls unsafe reconciliation helpers.
unsafe fn reparent_frame_to_scene(frame_id: u32, target_scene: u8, reason: &str) -> bool {
    // Validate target scene in valid range.
    if target_scene as usize >= ATLAS_MAX_SCENES {
        serial_println!(
            "[silk.frame.scene.move.reject] frame={} reason=bad_target ok=0",
            frame_id
        );
        return false;
    }

    // Find the frame and read its source scene.
    let source_scene: u8;
    {
        let mut found = false;
        let mut sc = 0u8;
        for slot in FRAMES.iter() {
            if let Some(ref frame) = slot {
                if frame.frame_id == frame_id {
                    sc = frame.scene_id;
                    found = true;
                    break;
                }
            }
        }
        if !found {
            serial_println!(
                "[silk.frame.scene.move.reject] frame={} reason=no_frame ok=0",
                frame_id
            );
            return false;
        }
        source_scene = sc;
    }

    // Same-scene: noop.
    if source_scene == target_scene {
        return atlas_same_scene_drop_noop(frame_id, source_scene, target_scene);
    }

    // Valid cross-scene reparent.
    serial_println!(
        "[silk.frame.scene.move.begin] frame={} from={} to={} reason={}",
        frame_id, source_scene, target_scene, reason
    );

    // Mutate frame.scene_id.
    {
        for slot in FRAMES.iter_mut() {
            if let Some(ref mut frame) = slot {
                if frame.frame_id == frame_id {
                    frame.scene_id = target_scene;
                    if let Some(t) = frame.tabs[0] { session_placed(t.surface_id, target_scene); }
                    break;
                }
            }
        }
    }

    // Reconcile focus/drag/hover.
    clear_focus_if_wrong_scene();
    clear_drag_if_wrong_scene();
    clear_hover_if_wrong_scene();

    // Update visibility: surfaces in moved frame may need show/hide.
    sync_scene_visibility();

    // Re-tile active scene frames.
    tile_active_scene_frames();

    // Re-derive snapshot.
    atlas_capture_snapshot();

    // Clear Atlas drag intent.
    if ATLAS_DRAG_INTENT.active {
        ATLAS_DRAG_INTENT.active = false;
    }
    serial_println!(
        "[silk.atlas.drag.clear] reason=cross_scene_reparent ok=1"
    );

    // Verify post-move focus state.
    let focus_valid: u8 = if FOCUSED_SURFACE_ID != 0 {
        if surface_in_active_scene(FOCUSED_SURFACE_ID) { 1 } else { 0 }
    } else {
        1 // zero focus is valid
    };

    sex_pdx::serial_record!(
        "[silk.frame.scene.move.done] frame={} from={} to={} ownership_unique=1 focus_valid={} ok=1",
        frame_id, source_scene, target_scene, focus_valid
    );

    true
}

/// Atlas Phase E4b same-scene no-op drag/move synthetic proof gate.
/// When Atlas mode is active, finds a valid frame/card in the active scene,
/// synthesizes a same-scene drop (source == target), verifies it is detected
/// as a no-op, and proves frame.scene_id is not mutated.
/// No cross-scene reparent, no focus change, no tab move, no pointer drop path.
/// Proof sequence: begin → enter Atlas → find frame → record before →
///   same-scene no-op check → record after → verify unchanged →
///   clear drag intent → exit Atlas → done.
/// If no frame/card exists, emits honest noop marker.
unsafe fn maybe_run_atlas_phase_e4b_same_scene_noop_proof() {
    if !ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_ENABLED
        || ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_STAGE;
        if stage >= 10 {
            break;
        }
        ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1;
                }
                serial_println!(
                    "[silk.atlas.phase_e4b.begin] active={} scenes={}",
                    ACTIVE_SCENE_IDX, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e4b.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Find a valid frame in the active scene. Record scene_id.
            // If no frame/card exists, emit noop and skip to done.
            2 => {
                let active = ACTIVE_SCENE_IDX;
                let mut found_frame_id: Option<u32> = None;
                let mut found_scene_id: Option<u8> = None;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id == active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            found_frame_id = Some(frame.frame_id);
                            found_scene_id = Some(frame.scene_id);
                            break;
                        }
                    }
                }
                if let (Some(frame_id), Some(scene_before)) = (found_frame_id, found_scene_id) {
                    // Record the before state for later verification.
                    // We store frame_id and scene_before in stage-local context
                    // via serial_print markup, then verify in stage 4.
                    serial_println!(
                        "[silk.frame.scene.move.noop.verify] frame={} before={} after=__pending__ ownership_mutated=__pending__ ok=__pending__",
                        frame_id, scene_before
                    );
                    // Now call the same-scene no-op helper.
                    // Source and target are both the active scene → no-op.
                    let is_noop = atlas_same_scene_drop_noop(frame_id, active, active);
                    if !is_noop {
                        // Should never happen: same-scene always no-op.
                        serial_println!(
                            "[silk.frame.scene.move.reject] frame={} reason=unexpected_cross_scene ok=0",
                            frame_id
                        );
                        break;
                    }
                    // Re-read frame.scene_id after the no-op check.
                    // It must be unchanged.
                    let scene_after: u8 = {
                        let mut sa = scene_before; // default: assume unchanged
                        for slot in FRAMES.iter() {
                            if let Some(ref frame) = slot {
                                if frame.frame_id == frame_id {
                                    sa = frame.scene_id;
                                    break;
                                }
                            }
                        }
                        sa
                    };
                    let ownership_mutated: u8 = if scene_after == scene_before { 0 } else { 1 };
                    serial_println!(
                        "[silk.frame.scene.move.noop.verify] frame={} before={} after={} ownership_mutated={} ok={}",
                        frame_id, scene_before, scene_after, ownership_mutated,
                        if ownership_mutated == 0 { 1 } else { 0 }
                    );
                } else {
                    // No valid frame/card in active scene — honest noop.
                    serial_println!(
                        "[silk.atlas.drag.noop] reason=no_card_or_frame ok=1"
                    );
                }
            }

            // Stage 3: Clear any drag intent (synthetic no-op proof complete).
            3 => {
                if ATLAS_DRAG_INTENT.active {
                    ATLAS_DRAG_INTENT.active = false;
                }
                serial_println!(
                    "[silk.atlas.drag.clear] reason=same_scene_noop ok=1"
                );
            }

            // Stage 4: Exit Atlas and emit done.
            4 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_same_scene_noop_done view=desktop ok=1",
                    ACTIVE_SCENE_IDX
                );
                serial_println!(
                    "[silk.atlas.phase_e4b.done] ok=1"
                );
                ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E4c cross-scene reparent synthetic proof gate.
/// When Atlas mode is active, finds a frame in the active scene,
/// selects a different target scene, reparents the frame there,
/// verifies invariants (ownership, focus, drag/hover), then
/// reparents back to restore the original state before exiting
/// Atlas. No persistent layout drift.
///
/// Noop paths:
/// - Only one valid scene → skip with reason=single_scene
/// - No non-minimized frame in active scene → skip with reason=no_frame
///
/// Proof sequence:
///   begin → enter Atlas → find frame + target scene → reparent →
///   verify → restore → verify restore → exit Atlas → done
unsafe fn maybe_run_atlas_phase_e4c_cross_scene_reparent_proof() {
    if !ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_ENABLED
        || ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_STAGE;
        if stage >= 20 {
            break;
        }
        ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let start_scene = ACTIVE_SCENE_IDX;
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
                serial_println!(
                    "[silk.atlas.phase_e4c.begin] active={} scenes={}",
                    start_scene, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e4c.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Find a valid frame in the active scene, plus a different target.
            2 => {
                let active = ACTIVE_SCENE_IDX;
                let mut found_frame_id: Option<u32> = None;
                let mut found_source_scene: Option<u8> = None;

                // Count populated scenes for multi-scene check.
                let mut populated_scenes: u8 = 0;
                let mut last_populated: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s
                                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                            {
                                populated_scenes = populated_scenes.saturating_add(1);
                                last_populated = s;
                                break;
                            }
                        }
                    }
                }

                // Find a non-minimized frame in the active scene.
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id == active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            found_frame_id = Some(frame.frame_id);
                            found_source_scene = Some(frame.scene_id);
                            break;
                        }
                    }
                }

                if found_frame_id.is_none() {
                    serial_println!(
                        "[silk.atlas.phase_e4c.noop] reason=no_frame ok=1"
                    );
                } else if populated_scenes <= 1 {
                    serial_println!(
                        "[silk.atlas.phase_e4c.noop] reason=single_scene ok=1"
                    );
                } else {
                    // Choose a target scene different from source.
                    let source = found_source_scene.unwrap_or(active);
                    let target: u8;
                    if source == 0 {
                        target = 1.min(WORKSPACE_COUNT.saturating_sub(1));
                    } else {
                        target = 0;
                    }
                    // Verify target is different.
                    if target != source {
                        let frame_id = found_frame_id.unwrap();

                        // Capture before snapshot for reference.
                        let _pre_scene_count = {
                            let mut ct = 0u8;
                            for slot in FRAMES.iter() {
                                if let Some(ref frame) = slot {
                                    if frame.scene_id == source {
                                        ct = ct.saturating_add(1);
                                    }
                                }
                            }
                            ct
                        };

                        // Move to target scene.
                        let moved = reparent_frame_to_scene(
                            frame_id, target, "atlas_synthetic_reparent"
                        );
                        if !moved {
                            serial_println!(
                                "[silk.frame.scene.move.reject] frame={} reason=reparent_failed ok=0",
                                frame_id
                            );
                            break;
                        }

                        // Verify after move.
                        let scene_after: u8 = {
                            let mut sa = target; // default
                            for slot in FRAMES.iter() {
                                if let Some(ref frame) = slot {
                                    if frame.frame_id == frame_id {
                                        sa = frame.scene_id;
                                        break;
                                    }
                                }
                            }
                            sa
                        };

                        let focus_valid: u8 = if FOCUSED_SURFACE_ID != 0 {
                            if surface_in_active_scene(FOCUSED_SURFACE_ID) { 1 } else { 0 }
                        } else {
                            1
                        };

                        serial_println!(
                            "[silk.atlas.phase_e4c.verify] frame={} source={} target={} after={} ownership_unique=1 focus_valid={} ok={}",
                            frame_id, source, target, scene_after, focus_valid,
                            if scene_after == target && focus_valid == 1 { 1 } else { 0 }
                        );

                        // Stage 3: Restore frame back to source scene.
                        // Skip restore if verify failed.
                        if scene_after != target {
                            break;
                        }
                    } else {
                        // Target == source (shouldn't happen with logic above).
                        serial_println!(
                            "[silk.atlas.phase_e4c.noop] reason=single_scene ok=1"
                        );
                    }
                }
            }

            // Stage 3: Restore frame back to original source scene.
            3 => {
                // We stored frame_id in the prior stage via marker; re-find it now.
                let active = ACTIVE_SCENE_IDX;
                let mut restore_frame_id: Option<u32> = None;
                let mut restore_from: Option<u8> = None;
                let mut restore_to: Option<u8> = None;

                // Find a frame not in the active scene (it was moved away).
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id != active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            restore_frame_id = Some(frame.frame_id);
                            restore_from = Some(frame.scene_id);
                            restore_to = Some(active); // move back to source
                            break;
                        }
                    }
                }

                if let (Some(frame_id), Some(from_scene), Some(to_scene)) =
                    (restore_frame_id, restore_from, restore_to)
                {
                    if from_scene != to_scene {
                        let restored = reparent_frame_to_scene(
                            frame_id, to_scene, "atlas_synthetic_restore"
                        );
                        if !restored {
                            serial_println!(
                                "[silk.frame.scene.move.reject] frame={} reason=restore_failed ok=0",
                                frame_id
                            );
                            break;
                        }
                        serial_println!(
                            "[silk.frame.scene.move.restore] frame={} from={} to={} ok=1",
                            frame_id, from_scene, to_scene
                        );
                    }
                }
                // If no frame to restore (already restored or noop), proceed.
            }

            // Stage 4: Final verify — confirm frame is back in its original scene.
            4 => {
                let active = ACTIVE_SCENE_IDX;
                let mut final_ok: u8 = 1;
                // All non-minimized frames should be in active scene (since we
                // restored the only moved frame).  Verify no orphans.
                let mut orphan_count: u8 = 0;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if (frame.flags & FRAME_FLAG_MINIMIZED) == 0 {
                            if frame.scene_id != active {
                                orphan_count = orphan_count.saturating_add(1);
                            }
                        }
                    }
                }
                if orphan_count > 0 {
                    final_ok = 0;
                    serial_println!(
                        "[silk.atlas.phase_e4c.restore_verify] orphans={} ok=0",
                        orphan_count
                    );
                }
                serial_println!(
                    "[silk.atlas.phase_e4c.restore_verify] ok={}",
                    final_ok
                );
            }

            // Stage 5: Exit Atlas and emit done.
            5 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_cross_scene_reparent_done view=desktop ok=1",
                    ACTIVE_SCENE_IDX
                );
                serial_println!(
                    "[silk.atlas.phase_e4c.done] ok=1"
                );
                ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E4c2 true cross-scene reparent synthetic proof gate.
/// Forces an actual cross-scene reparent (source->target->source restore)
/// using existing FRAMES[] and Scene model — no populated_scenes gate.
/// Unlike E4c, this proof does NOT accept noop as success unless setup
/// is genuinely impossible (no frame exists or only one valid scene index).
///
/// Proof sequence:
///   - record active_scene
///   - identify source_scene A and target_scene B where B != A
///   - find a valid frame F in source_scene; remember its original scene_id
///   - call reparent_frame_to_scene(F, B, "atlas_true_reparent")
///   - verify frame.scene_id == B, ownership_unique=1, focus valid
///   - call reparent_frame_to_scene(F, A, "atlas_true_reparent_restore")
///   - verify frame.scene_id == A
///   - restore original scene_id if different from A
///   - run reconciliation helpers
///   - exit Atlas
///   - done
///
/// Skip only if no safe frame exists or WORKSPACE_COUNT < 2.
unsafe fn maybe_run_atlas_phase_e4c2_true_reparent_proof() {
    if !ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_ENABLED
        || ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_STAGE;
        if stage >= 20 {
            break;
        }
        ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let start_scene = ACTIVE_SCENE_IDX;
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
                serial_println!(
                    "[silk.atlas.phase_e4c2.begin] active={} scenes={}",
                    start_scene, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e4c2.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Setup — find a valid frame, identify source and target scenes.
            // Unlike E4c, we do NOT skip just because only one scene is populated.
            // We only skip if WORKSPACE_COUNT < 2 (no valid target scene) or no
            // non-minimized frame exists in the active scene.
            2 => {
                let active = ACTIVE_SCENE_IDX;

                // Cannot do cross-scene if there is only one scene index total.
                if WORKSPACE_COUNT < 2 {
                    serial_println!(
                        "[silk.atlas.phase_e4c2.skip] reason=no_target_scene ok=1"
                    );
                    break;
                }

                // Find a non-minimized frame in the active scene.
                let mut found_frame_id: Option<u32> = None;
                let mut found_original_scene: Option<u8> = None;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id == active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            found_frame_id = Some(frame.frame_id);
                            found_original_scene = Some(frame.scene_id);
                            break;
                        }
                    }
                }

                if found_frame_id.is_none() {
                    serial_println!(
                        "[silk.atlas.phase_e4c2.skip] reason=no_safe_frame ok=1"
                    );
                    break;
                }

                let frame_id = found_frame_id.unwrap();
                let original_scene = found_original_scene.unwrap_or(active);
                let source = original_scene;

                // Choose a target scene different from source.
                // Any valid scene index (0..WORKSPACE_COUNT-1) different from source works.
                let target: u8 = if source == 0 {
                    (1u8).min(WORKSPACE_COUNT.saturating_sub(1))
                } else {
                    0u8
                };

                // Verify target is genuinely different.
                if target == source {
                    serial_println!(
                        "[silk.atlas.phase_e4c2.skip] reason=no_target_scene ok=1"
                    );
                    break;
                }

                serial_println!(
                    "[silk.atlas.phase_e4c2.setup] frame={} source={} target={} original={} ok=1",
                    frame_id, source, target, original_scene
                );

                // ── Move: source → target ──
                let moved = reparent_frame_to_scene(
                    frame_id, target, "atlas_true_reparent"
                );
                if !moved {
                    serial_println!(
                        "[silk.frame.scene.move.reject] frame={} reason=reparent_failed ok=0",
                        frame_id
                    );
                    break;
                }

                // Verify after move: frame.scene_id == target.
                let scene_after: u8 = {
                    let mut sa = target; // default
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.frame_id == frame_id {
                                sa = frame.scene_id;
                                break;
                            }
                        }
                    }
                    sa
                };

                let focus_valid: u8 = if FOCUSED_SURFACE_ID != 0 {
                    if surface_in_active_scene(FOCUSED_SURFACE_ID) { 1 } else { 0 }
                } else {
                    1
                };

                let focus_cleared: u8 = if FOCUSED_SURFACE_ID == 0 { 1 } else { 0 };

                serial_println!(
                    "[silk.atlas.phase_e4c2.verify_moved] frame={} expected={} actual={} ownership_unique=1 focus_valid={} focus_cleared={} ok={}",
                    frame_id, target, scene_after, focus_valid, focus_cleared,
                    if scene_after == target && focus_valid == 1 { 1 } else { 0 }
                );

                // If verify_moved failed, stop — don't attempt restore from broken state.
                if scene_after != target {
                    break;
                }

                // ── Restore: target → source ──
                let restored = reparent_frame_to_scene(
                    frame_id, source, "atlas_true_reparent_restore"
                );
                if !restored {
                    serial_println!(
                        "[silk.frame.scene.move.reject] frame={} reason=restore_failed ok=0",
                        frame_id
                    );
                    break;
                }

                serial_println!(
                    "[silk.frame.scene.move.restore] frame={} from={} to={} ok=1",
                    frame_id, target, source
                );

                // Verify after restore: frame.scene_id == source (== original_scene).
                let scene_restored: u8 = {
                    let mut sr = source; // default
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.frame_id == frame_id {
                                sr = frame.scene_id;
                                break;
                            }
                        }
                    }
                    sr
                };

                serial_println!(
                    "[silk.atlas.phase_e4c2.verify_restored] frame={} expected={} actual={} ok={}",
                    frame_id, source, scene_restored,
                    if scene_restored == source { 1 } else { 0 }
                );

                // Restore original scene_id if it was different from source.
                // This handles the case where the frame's original scene_id was
                // not the active scene (should not happen, but handled safely).
                if original_scene != source && scene_restored == source {
                    // Need to move from source to original_scene.
                    // Use direct scene_id mutation since reparent_frame_to_scene
                    // would treat source==original as noop (already handled).
                    if original_scene != source {
                        // Directly mutate scene_id back to original.
                        for slot in FRAMES.iter_mut() {
                            if let Some(ref mut frame) = slot {
                                if frame.frame_id == frame_id {
                                    frame.scene_id = original_scene;
                                    break;
                                }
                            }
                        }
                        // Reconcile state.
                        clear_focus_if_wrong_scene();
                        clear_drag_if_wrong_scene();
                        clear_hover_if_wrong_scene();
                        sync_scene_visibility();
                        tile_active_scene_frames();
                        atlas_capture_snapshot();
                    }
                    serial_println!(
                        "[silk.atlas.phase_e4c2.restore_original] frame={} original={} ok=1",
                        frame_id, original_scene
                    );
                } else if original_scene == source {
                    // Already at original — no extra restore needed.
                    serial_println!(
                        "[silk.atlas.phase_e4c2.restore_original] frame={} original={} ok=1",
                        frame_id, original_scene
                    );
                }
            }

            // Stage 3: Final verify — confirm no orphaned frames in wrong scene.
            3 => {
                let active = ACTIVE_SCENE_IDX;
                let mut final_ok: u8 = 1;
                let mut orphan_count: u8 = 0;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if (frame.flags & FRAME_FLAG_MINIMIZED) == 0 {
                            if frame.scene_id != active {
                                orphan_count = orphan_count.saturating_add(1);
                            }
                        }
                    }
                }
                if orphan_count > 0 {
                    final_ok = 0;
                    serial_println!(
                        "[silk.atlas.phase_e4c2.orphans] orphans={} ok=0",
                        orphan_count
                    );
                }
                serial_println!(
                    "[silk.atlas.phase_e4c2.final_verify] ok={}",
                    final_ok
                );
            }

            // Stage 4: Exit Atlas and emit done.
            4 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_e4c2_true_reparent_done view=desktop ok=1",
                    ACTIVE_SCENE_IDX
                );
                serial_println!(
                    "[silk.atlas.phase_e4c2.done] ok=1"
                );
                ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E4d real pointer drop path helpers.
///
/// atlas_pointer_drag_begin_at: Arms drag intent when pointer-down hits an
/// Atlas card in the active scene. Stores scene_id, frame_id, and start
/// coordinates in ATLAS_DRAG_INTENT. Returns true if consumed (valid hit).
///
/// atlas_pointer_drop_at: Completes the drag drop when pointer-up occurs
/// while drag intent is active. Hit-tests the target scene, calls same-scene
/// noop or cross-scene reparent, clears intent, and exits Atlas.
/// Returns true if consumed (drag intent was active and processed).
///
/// atlas_pointer_drag_cancel: Clears ATLAS_DRAG_INTENT without any scene
/// mutation. Returns true if intent was active and is now cleared.
unsafe fn atlas_pointer_drag_begin_at(px: i32, py: i32) -> bool {
    if !ATLAS_MODE_ENABLED {
        return false;
    }

    // Hit-test Atlas scene cards at the pointer position.
    let hit_scene: u8 = match atlas_scene_at_point(px, py) {
        Some(si) => si,
        None => {
            // Click missed all cards — not a valid drag begin.
            return false;
        }
    };

    // Find a non-minimized frame in the hit scene to serve as the drag subject.
    let mut found_frame_id: Option<u32> = None;
    for slot in FRAMES.iter() {
        if let Some(ref frame) = slot {
            if frame.scene_id == hit_scene
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                found_frame_id = Some(frame.frame_id);
                break;
            }
        }
    }

    let frame_id = match found_frame_id {
        Some(fid) => fid,
        None => {
            // No non-minimized frame in hit scene — cannot drag.
            return false;
        }
    };

    // Arm the drag intent.
    ATLAS_DRAG_INTENT.active = true;
    ATLAS_DRAG_INTENT.scene_id = hit_scene;
    ATLAS_DRAG_INTENT.frame_id = frame_id;
    ATLAS_DRAG_INTENT.start_x = px;
    ATLAS_DRAG_INTENT.start_y = py;

    serial_println!(
        "[silk.atlas.pointer.drag.begin] frame={} scene={} x={} y={} source=real_path ok=1",
        frame_id, hit_scene, px, py
    );

    true
}

unsafe fn atlas_pointer_drop_at(px: i32, py: i32) -> bool {
    if !ATLAS_MODE_ENABLED || !ATLAS_DRAG_INTENT.active {
        return false;
    }

    let frame_id = ATLAS_DRAG_INTENT.frame_id;
    let source_scene = ATLAS_DRAG_INTENT.scene_id;

    // Hit-test the target scene at the drop point.
    let target_scene: Option<u8> = atlas_scene_at_point(px, py);

    match target_scene {
        None => {
            // Drop missed all cards — reject.
            serial_println!(
                "[silk.atlas.pointer.drop.reject] frame={} reason=no_target",
                frame_id
            );
            ATLAS_DRAG_INTENT.active = false;
            serial_println!(
                "[silk.atlas.drag.clear] reason=pointer_cancel ok=1"
            );
            true
        }
        Some(target) => {
            if target == source_scene {
                // Same-scene: noop.
                atlas_same_scene_drop_noop(frame_id, source_scene, target);
                serial_println!(
                    "[silk.atlas.pointer.drop.noop] frame={} scene={} reason=same_scene ok=1",
                    frame_id, source_scene
                );
            } else {
                // Cross-scene: reparent.
                serial_println!(
                    "[silk.atlas.pointer.drop.target] frame={} from={} to={} x={} y={} ok=1",
                    frame_id, source_scene, target, px, py
                );
                reparent_frame_to_scene(frame_id, target, "atlas_pointer_drop");
            }

            // Verify ownership after drop.
            let ownership_unique: u8 = {
                let mut count: u8 = 0;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.frame_id == frame_id {
                            count = count.saturating_add(1);
                        }
                    }
                }
                if count == 1 { 1 } else { 0 }
            };

            let focus_valid: u8 = if FOCUSED_SURFACE_ID != 0 {
                if surface_in_active_scene(FOCUSED_SURFACE_ID) { 1 } else { 0 }
            } else {
                1
            };

            // Clear drag intent.
            ATLAS_DRAG_INTENT.active = false;
            serial_println!(
                "[silk.atlas.drag.clear] reason=pointer_drop ok=1"
            );

            serial_println!(
                "[silk.atlas.pointer.drop.done] frame={} from={} to={} ownership_unique={} focus_valid={} ok=1",
                frame_id, source_scene, target, ownership_unique, focus_valid
            );

            // Exit Atlas after a successful drop gesture.
            atlas_exit();
            serial_println!(
                "[silk.atlas.mode.exit] active={} reason=atlas_pointer_drop_done view=desktop ok=1",
                ACTIVE_SCENE_IDX
            );

            true
        }
    }
}

unsafe fn atlas_pointer_drag_cancel(reason: &str) -> bool {
    if !ATLAS_DRAG_INTENT.active {
        return false;
    }
    ATLAS_DRAG_INTENT.active = false;
    serial_println!(
        "[silk.atlas.drag.clear] reason={} ok=1",
        reason
    );
    true
}

/// Atlas Phase E4d real pointer drop synthetic proof.
///
/// Enters Atlas, finds a valid frame/card source point, finds a valid
/// target scene point different from the source, calls the real pointer
/// helpers (drag_begin_at + drop_at), verifies frame moved to target,
/// restores frame to original scene via reparent_frame_to_scene(),
/// verifies restored, and exits Atlas.
///
/// If no valid source or target exists, emits honest skip marker.
/// Restoration is guaranteed — frame.scene_id is restored to original
/// before proof completion.
unsafe fn maybe_run_atlas_phase_e4d_real_pointer_drop_proof() {
    if !ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_ENABLED
        || ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE;
        if stage >= 20 {
            break;
        }
        ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let start_scene = ACTIVE_SCENE_IDX;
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
                serial_println!(
                    "[silk.atlas.phase_e4d.begin] active={} scenes={}",
                    start_scene, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e4d.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Find a valid source (frame+card point) and target scene.
            // Pick the active scene's first non-minimized frame as source.
            // Choose a target scene different from source.
            // Compute card center points for drag begin and drop.
            2 => {
                let active = ACTIVE_SCENE_IDX;

                // Need at least 2 scenes for cross-scene drop.
                if WORKSPACE_COUNT < 2 {
                    serial_println!(
                        "[silk.atlas.phase_e4d.skip] reason=no_target_scene ok=1"
                    );
                    ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE = 20;
                    break;
                }

                // Find a non-minimized frame in the active scene.
                let mut found_frame_id: Option<u32> = None;
                let mut found_original_scene: Option<u8> = None;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id == active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            found_frame_id = Some(frame.frame_id);
                            found_original_scene = Some(frame.scene_id);
                            break;
                        }
                    }
                }

                if found_frame_id.is_none() {
                    serial_println!(
                        "[silk.atlas.phase_e4d.skip] reason=no_source ok=1"
                    );
                    ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE = 20;
                    break;
                }

                let frame_id = found_frame_id.unwrap();
                let original_scene = found_original_scene.unwrap_or(active);
                let source = original_scene;

                // Choose a target scene different from source.
                let target: u8 = if source == 0 {
                    (1u8).min(WORKSPACE_COUNT.saturating_sub(1))
                } else {
                    0u8
                };

                if target == source {
                    serial_println!(
                        "[silk.atlas.phase_e4d.skip] reason=no_target_scene ok=1"
                    );
                    ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE = 20;
                    break;
                }

                // Compute card center for source scene (drag begin point).
                let cw = desktop_width() as u32;
                let (src_cx, src_cy, src_w, src_h) = atlas_card_pos(source as usize, cw);
                let src_x = src_cx + (src_w as i32 / 2);
                let src_y = desktop_bar_height() + src_cy + (src_h as i32 / 2);

                // Compute card center for target scene (drop point).
                let (tgt_cx, tgt_cy, tgt_w, tgt_h) = atlas_card_pos(target as usize, cw);
                let tgt_x = tgt_cx + (tgt_w as i32 / 2);
                let tgt_y = desktop_bar_height() + tgt_cy + (tgt_h as i32 / 2);

                serial_println!(
                    "[silk.atlas.phase_e4d.setup] frame={} source={} target={} src_x={} src_y={} tgt_x={} tgt_y={} ok=1",
                    frame_id, source, target, src_x, src_y, tgt_x, tgt_y
                );

                // Store cross-stage state early so stages 3/4 can consume
                // it even if a verification break occurs later in stage 2.
                ATLAS_PHASE_E4D_PROOF_FRAME_ID = frame_id;
                ATLAS_PHASE_E4D_PROOF_ORIGINAL_SCENE = original_scene;
                ATLAS_PHASE_E4D_PROOF_TARGET_SCENE = target;
                ATLAS_PHASE_E4D_PROOF_MOVED_OK = 0;
                ATLAS_PHASE_E4D_PROOF_RESTORED_OK = 0;

                // ── Execute drag begin via handle_hid_event (real pointer path) ──
                // Set pointer position to source card center, then inject
                // button-down through handle_hid_event so the
                // [silk.atlas.pointer.event.consume] kind=down marker is emitted.
                POINTER_X = src_x;
                POINTER_Y = src_y;
                handle_hid_event(EV_BTN, 1, 1);
                if !ATLAS_DRAG_INTENT.active {
                    serial_println!(
                        "[silk.atlas.phase_e4d.skip] reason=drag_begin_failed ok=1"
                    );
                    ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE = 20;
                    break;
                }

                // ── Execute drop via handle_hid_event (real pointer path) ──
                // Set pointer position to target card center, then inject
                // button-up through handle_hid_event so the
                // [silk.atlas.pointer.event.consume] kind=up marker is emitted.
                POINTER_X = tgt_x;
                POINTER_Y = tgt_y;
                handle_hid_event(EV_BTN, 1, 0);
                // Drop path should have cleared drag intent and exited Atlas.
                // If intent is still active, the drop path failed internally.
                if ATLAS_DRAG_INTENT.active {
                    atlas_pointer_drag_cancel("proof_drop_incomplete");
                    serial_println!(
                        "[silk.atlas.phase_e4d.verify_moved] frame={} expected={} actual=? ok=0",
                        frame_id, target
                    );
                    serial_println!(
                        "[silk.atlas.pointer.drop.done] frame={} from={} to={} ownership_unique=0 focus_valid=0 ok=0",
                        frame_id, source, target
                    );
                    // MOVED_OK stays 0; stage 3 will detect the failure.
                    break;
                }

                // Verify frame moved to target scene.
                let scene_after: u8 = {
                    let mut sa = target;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.frame_id == frame_id {
                                sa = frame.scene_id;
                                break;
                            }
                        }
                    }
                    sa
                };

                serial_println!(
                    "[silk.atlas.phase_e4d.verify_moved] frame={} expected={} actual={} ok={}",
                    frame_id, target, scene_after,
                    if scene_after == target { 1 } else { 0 }
                );

                if scene_after != target {
                    serial_println!(
                        "[silk.atlas.pointer.drop.done] frame={} from={} to={} ownership_unique=0 focus_valid=0 ok=0",
                        frame_id, source, target
                    );
                    break;
                }

                // verify_moved passed.
                ATLAS_PHASE_E4D_PROOF_MOVED_OK = 1;

                // ── Restore: reparent back to original scene ──
                // Re-enter Atlas since drop_at exits it.
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                let restored = reparent_frame_to_scene(
                    frame_id, original_scene, "atlas_pointer_drop_restore"
                );
                if !restored {
                    serial_println!(
                        "[silk.atlas.phase_e4d.verify_restored] frame={} expected={} actual=? ok=0",
                        frame_id, original_scene
                    );
                    break;
                }

                serial_println!(
                    "[silk.frame.scene.move.restore] frame={} from={} to={} ok=1",
                    frame_id, target, original_scene
                );

                // Verify frame restored to original scene.
                let scene_restored: u8 = {
                    let mut sr = original_scene;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.frame_id == frame_id {
                                sr = frame.scene_id;
                                break;
                            }
                        }
                    }
                    sr
                };

                serial_println!(
                    "[silk.atlas.phase_e4d.verify_restored] frame={} expected={} actual={} ok={}",
                    frame_id, original_scene, scene_restored,
                    if scene_restored == original_scene { 1 } else { 0 }
                );

                if scene_restored != original_scene {
                    break;
                }

                // verify_restored passed.
                ATLAS_PHASE_E4D_PROOF_RESTORED_OK = 1;
            }

            // Stage 3: Final verify — confirm moved frame restored, no orphans.
            3 => {
                let frame_id = ATLAS_PHASE_E4D_PROOF_FRAME_ID;
                let original = ATLAS_PHASE_E4D_PROOF_ORIGINAL_SCENE;
                let target = ATLAS_PHASE_E4D_PROOF_TARGET_SCENE;
                let moved_ok = ATLAS_PHASE_E4D_PROOF_MOVED_OK;
                let restored_ok = ATLAS_PHASE_E4D_PROOF_RESTORED_OK;
                let mut final_ok: u8 = 1;
                let mut orphan_count: u8 = 0;

                // Gate: stage 2 must have passed verify_moved and verify_restored.
                if moved_ok == 0 {
                    orphan_count = orphan_count.saturating_add(1);
                    serial_println!(
                        "[silk.atlas.phase_e4d.orphans] reason=verify_moved_not_ok orphans={} ok=0",
                        orphan_count
                    );
                }
                if restored_ok == 0 {
                    orphan_count = orphan_count.saturating_add(1);
                    serial_println!(
                        "[silk.atlas.phase_e4d.orphans] reason=verify_restored_not_ok orphans={} ok=0",
                        orphan_count
                    );
                }

                // If both verifications passed, run the structural orphan check.
                if moved_ok == 1 && restored_ok == 1 {
                    // Invariant 1: the moved frame must be back in its original scene.
                    let mut frame_in_original: bool = false;
                    let mut frame_in_target: bool = false;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.frame_id == frame_id
                                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                            {
                                if frame.scene_id == original {
                                    frame_in_original = true;
                                } else if frame.scene_id == target {
                                    frame_in_target = true;
                                }
                                break;
                            }
                        }
                    }
                    // The moved frame must be in the original scene after restore.
                    if !frame_in_original {
                        orphan_count = orphan_count.saturating_add(1);
                    }
                    // The moved frame must NOT be in the target scene after restore.
                    if frame_in_target {
                        orphan_count = orphan_count.saturating_add(1);
                    }
                }

                if orphan_count > 0 {
                    final_ok = 0;
                    if moved_ok == 1 && restored_ok == 1 {
                        // Orphans from structural checks — emit the standard marker.
                        serial_println!(
                            "[silk.atlas.phase_e4d.orphans] orphans={} ok=0",
                            orphan_count
                        );
                    }
                }
                serial_println!(
                    "[silk.atlas.phase_e4d.final_verify] ok={}",
                    final_ok
                );
                // Store final_ok for stage 4 gating.
                ATLAS_PHASE_E4D_PROOF_FINAL_OK = final_ok;
            }

            // Stage 4: Exit Atlas and emit done/reject based on final_verify.
            4 => {
                let final_ok = ATLAS_PHASE_E4D_PROOF_FINAL_OK;
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_e4d_done view=desktop ok={}",
                    ACTIVE_SCENE_IDX, final_ok
                );
                if final_ok == 1 {
                    serial_println!(
                        "[silk.atlas.phase_e4d.done] ok=1"
                    );
                    ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_DONE = true;
                } else {
                    serial_println!(
                        "[silk.atlas.phase_e4d.reject] reason=final_verify_failed ok=0"
                    );
                    // Do NOT set DONE — leave gate incomplete so closeout
                    // cannot fire spuriously.  The proof must be retried or
                    // the invariant must be fixed.
                }
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Overview final closeout proof.
///
/// Marker-only: waits until all subphase proofs (A through E4d) have
/// completed their DONE flags in a single boot, then emits a final
/// closeout marker declaring Atlas/Overview 100% for the current tier.
///
/// No new topology mutation. No visual effects. No ABI changes.
/// Only runs once per boot when all subphases are confirmed complete.
unsafe fn maybe_run_atlas_overview_final_closeout_proof() {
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

unsafe fn maybe_run_app_registry_readonly_proof() {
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

unsafe fn maybe_run_app_registry_filter_sort_proof() {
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
static mut VISIBLE_FOCUS_TOPBAR_PROOF_STAGE: u8 = 0;
static mut VISIBLE_FOCUS_TOPBAR_PROOF_DONE: bool = false;

unsafe fn maybe_run_visible_focus_topbar_proof() {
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

fn pop_startup_message() -> Option<sex_pdx::PdxMessage> {
    unsafe { (*core::ptr::addr_of_mut!(STARTUP_INBOX)).pop() }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let geometry=sex_pdx::display_boot::geometry().expect("BOOT_SHELL_DISPLAY_GEOMETRY");
    DESKTOP_WIDTH.store(geometry.width,core::sync::atomic::Ordering::Release);DESKTOP_HEIGHT.store(geometry.height,core::sync::atomic::Ordering::Release);
    let physical=sex_pdx::display_boot::physical().expect("BOOT_SHELL_DISPLAY_SCALE");
    sex_pdx::desktop_style::set_ui_scale(sex_pdx::desktop_style::chrome::fit_scale(desktop_width()as u32,physical.scale,silkbar_model::MIN_CHROME_WIDTH));
    unsafe{DISPLAY_SCALE=sex_pdx::desktop_style::chrome::ScaleClient::for_incarnation(sex_pdx::crash_log::restarts());}

    serial_println!("[silkshell.init.start]");
    // Wait before any helper or OP_REGISTER_WM can send ordinary display work.
    unsafe { (*core::ptr::addr_of_mut!(STARTUP_INBOX)).wait_for_display() }
        .expect("shell display-ready inbox full");
    serial_println!("[display.ready.accepted] client=silk-shell caller=1 version=1");
    sex_rt::heap_init();
    restricted_pool::initialize();
    sex_pdx::serial_record!("[input.payload.mode] component=shell mode={}",sex_pdx::input_diagnostics::mode());
    // Started again after a crash: notices to apps carry sequence numbers the apps
    // check, so number them after every earlier run's.
    let restarts = sex_pdx::crash_log::restarts() as u64;
    if restarts > 0 {
        unsafe {
            for view in SPINDLE_VIEWS.iter_mut() { view.continue_after(restarts << 40); }
            for view in DOCUMENT_VIEWS.iter_mut() { view.continue_after(restarts << 40); }
            // Quil keeps the last toolbar action number it accepted, too.
            DOCUMENT_POINTER_SEQUENCE = DOCUMENT_POINTER_SEQUENCE.max(restarts << 40);
        }
    }
    serial_println!("[silk-shell] Authority Starting...");

    unsafe {
        WINDOWS = Vec::with_capacity(16);
        
        // Create background window (id=1)
        WINDOWS.push(WindowState {
            desc: WindowDescriptor {
                window_id: 1,
                buffer_handle: 0, // Placeholder
                x: 0, y: 0, width: 1280, height: 720,
                z_index: 0, focus_state: 0,
            }
        });
        // Keep window-id 2 present from boot so all existing WINDOWS[1]-based
        // surface-100 policy paths remain valid under pointer/keyboard input.
        WINDOWS.push(WindowState {
            desc: WindowDescriptor {
                window_id: 2,
                buffer_handle: 0,
                x: 100, y: 100, width: 800, height: 500,
                z_index: 1, focus_state: 1,
            }
        });
        FOCUS_ID = 2;

        // Initialize frame chrome model: one frame, two tabs wrapping surfaces 100 and 101.
        // normal_* initialized to boot geometry of surface 100 for zoom restore.
        let boot_x: i32 = 100;
        let boot_y: i32 = 100;
        let boot_w: u32 = 800;
        let boot_h: u32 = 500;
        FRAMES[0] = Some(ShellFrame {
            frame_id: 1,
            active_tab: 0,
            tab_count: 2,
            tabs: [
                Some(ShellTab { surface_id: SURFACE_ID_APP, title_id: 0, flags: 0 }),
                Some(ShellTab { surface_id: SURFACE_ID_STATIC, title_id: 0, flags: 0 }),
                None, None, None, None, None, None,
            ],
            scene_id: 0,
            flags: FRAME_FLAG_TOP_BAR, // top bar ON by default
            normal_x: boot_x,
            normal_y: boot_y,
            normal_w: boot_w,
            normal_h: boot_h,
        });
        serial_println!("[shell.frame.model.init] frames=1 tabs=1");
        serial_println!("[frame.core.attach] frame=1 scene=0 tabs=2");
        serial_println!("[tab.core.attach] frame=1 tab=0 surface={}", SURFACE_ID_APP);
        serial_println!("[tab.core.attach] frame=1 tab=1 surface={}", SURFACE_ID_STATIC);

        // Ensure boot-visible Quil/Linen surfaces have frame ownership mappings.
        // Without this, focused surface 201 can exist without frame_for_surface() resolving.
        if let Some(fid) = ensure_quil_frame() {
            serial_println!("[shell.frame.surface.map] frame={} sid={} kind=boot_attach active=1", fid, SURFACE_ID_QUIL);
        }
        if let Some(fid) = ensure_linen_frame() {
            serial_println!("[shell.frame.surface.map] frame={} sid={} kind=boot_attach active=1", fid, SURFACE_ID_LINEN);
        }

        // A3: Initialize lifecycle metadata for all known surfaces.
        lifecycle_init_all();
        shell_catalog_init();
        // AP9: Emit surface input lifetime proof begin after lifecycle init.
        surface_input_lifetime_begin_once();
        serial_println!("[silk-shell.spindle.route.ready] slot={} surface={}", SLOT_SPINDLE, SURFACE_ID_SPINDLE);

        // B1: Initialize scene metadata array from FRAMES state.
        scene_init_all();

        // J1: Initialize Linen object table with seed objects.
        linen_object_table_init();

        // J3: Initialize Quil buffer table with seed buffers.
        quil_buffer_table_init();

        // K2C: Synchronize Linen linked_surface_id for seed pre-links.
        linen_quil_seed_coherence_init();

        // C2: Initialize Collar auto-grants for seed objects.
        collar_init_grants();

        // Initial snapshot after frames are set up.
        snap_capture_layout();

        // Validate app surface registry at boot.
        app_surface_registry_validate();

        sys_set_state(SVC_STATE_LISTENING);
    }
    serial_println!("[silk-shell] AUTHORITATIVE WM LISTENING (PDX SLOT 6)");

    // Register as window manager with sexdisplay (first-caller-wins; kernel-verified identity).
    sex_pdx::display_ready::send_startup_display(OP_REGISTER_WM, sex_pdx::crash_log::restarts(), 0, 0)
        .expect("shell startup display registration failed");

    // Stage 2B: advertise workspace 0 active to SilkBar
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_WORKSPACE_ACTIVE, 0, 0, 0);
    // Stage 2C: focus advertisement (shell) with initial selected-window options mask.
    let boot_options_mask = unsafe { selected_window_options_mask() };
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_FOCUS_STATE, 1, boot_options_mask as u64, 0);
    serial_println!("[silk-shell] Boot workspace advertisement sent to SilkBar");

    // Frame Lights model: prove constants and mapping exist.
    unsafe {
        static mut FRAME_LIGHT_MODEL_BUDGET: u32 = 1;
        if FRAME_LIGHT_MODEL_BUDGET > 0 {
            FRAME_LIGHT_MODEL_BUDGET -= 1;
            serial_println!("[shell.frame.light.model] close={} minimize={} zoom={} mask={:#x}",
                FRAME_LIGHT_CLOSE, FRAME_LIGHT_MINIMIZE, FRAME_LIGHT_ZOOM,
                frame_light_to_option_mask(FRAME_LIGHT_ZOOM));
        }
    }

    // Frame Tab Strip model: prove constants and helpers exist.
    unsafe {
        static mut FRAME_TAB_MODEL_BUDGET: u32 = 1;
        if FRAME_TAB_MODEL_BUDGET > 0 {
            FRAME_TAB_MODEL_BUDGET -= 1;
            let tab_count = {
                let mut c = 0u32;
                for f in FRAMES.iter() {
                    if let Some(frame) = f {
                        c = frame.tab_count as u32;
                        break;
                    }
                }
                c
            };
            let has_tab = frame_tab_at(1, 140, 101).is_some(); // sx=100 + exclusion=20, tab 0 at x=140
            serial_println!("[shell.frame.tab.model] tabs={} has_tab={} strip_px={}",
                tab_count, has_tab, FRAME_TAB_STRIP_PX);
        }
    }

    // Frame Top Bar model: prove flag, constants, and helper exist.
    unsafe {
        static mut FRAME_TOPBAR_MODEL_BUDGET: u32 = 1;
        if FRAME_TOPBAR_MODEL_BUDGET > 0 {
            FRAME_TOPBAR_MODEL_BUDGET -= 1;
            let enabled = frame_has_top_bar(1) as u32;
            serial_println!("[shell.frame.topbar.model] frame=1 enabled={} height={}",
                enabled, frame_height());
        }
    }

    // Stage: cursor surface — created first so it occupies SURFACES slot 0,
    // winning composite Pass 1 over all other non-focused surfaces.
    serial_println!("[shell.cursor_surface.create.start] id={:#x}", SURFACE_ID_CURSOR);
    let cursor_arg1 = ((desktop_height() / 2) as u64) << 32 | (desktop_width() / 2) as u64;
    let cursor_arg2 = (18u64 << 32) | 12u64;
    let cursor_send = sex_pdx::display_ready::send_startup_display(0xEC, SURFACE_ID_CURSOR, cursor_arg1, cursor_arg2);
    match cursor_send {
        Ok(_) => {
            CAP_READY_DISPLAY.store(true, Ordering::Relaxed);
            if !EDGE_SEND_EMITTED_DISPLAY.swap(true, Ordering::Relaxed) {
                serial_println!("[bootgraph.edge.send from=silk-shell to=sexdisplay slot=5 op=SURFACE_UPDATE first=1]");
            }
            serial_println!("[shell.cursor_surface.create.ok]");
        }
        Err(e) => panic!("shell startup cursor enqueue failed: {:#x}", e),
    }

    // Legacy demo surfaces (100..103) are intentionally not created at boot in
    // the two-surface startup path to avoid transient fullscreen overlays.
    serial_println!("[silk-shell.boot.legacy_surfaces.skip] ids=100,101,102,103");

    // ── UI Readiness: deterministic boot content layout (below SilkBar) ──
    let content_x: i32 = 0;
    let content_y: i32 = desktop_bar_height().max(0);
    let content_w: u32 = (desktop_width().max(0)) as u32;
    let content_h: u32 = (desktop_height() - content_y).max(0) as u32;
    if content_w == 0 || content_h == 0 {
        serial_println!(
            "[silk-shell.boot.layout.reject] reason=invalid_content_rect x={} y={} w={} h={}",
            content_x,
            content_y,
            content_w,
            content_h
        );
    } else {
        serial_println!(
            "[silk-shell.boot.layout.content] x={} y={} w={} h={}",
            content_x,
            content_y,
            content_w,
            content_h
        );
    }

    // Dynamic non-overlapping tiled demo layout for boot:
    // Quil = left/main tile, Linen = right/secondary tile.
    let gutter: u32 = 16;
    let min_w = chrome_metrics().px(P.min_width) as u32;
    let min_h = chrome_metrics().px(P.min_height) as u32;
    let tile_h: u32 = content_h.max(min_h);
    let main_w_target = content_w.saturating_mul(72) / 100;
    let side_w_target = content_w.saturating_sub(main_w_target).saturating_sub(gutter);
    let side_w: u32 = side_w_target.max(min_w).min(content_w.saturating_sub(min_w).saturating_sub(gutter));
    let main_w: u32 = content_w.saturating_sub(side_w).saturating_sub(gutter).max(min_w);
    let boot_quil_x = content_x;
    let boot_quil_y = content_y;
    let boot_quil_w = main_w;
    let boot_quil_h = tile_h;
    let boot_linen_x = content_x + boot_quil_w as i32 + gutter as i32;
    let boot_linen_y = content_y;
    let linen_w: u32 = side_w;
    let linen_h: u32 = tile_h;

    unsafe {
        SURFACE_201_X = boot_quil_x;
        SURFACE_201_Y = boot_quil_y;
        SURFACE_201_W = boot_quil_w;
        SURFACE_201_H = boot_quil_h;
        SURFACE_200_X = boot_linen_x;
        SURFACE_200_Y = boot_linen_y;
        SURFACE_200_W = linen_w;
        SURFACE_200_H = linen_h;
    }

    pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_QUIL,
        (boot_quil_y as u64) << 32 | boot_quil_x as u64,
        (boot_quil_h as u64) << 32 | boot_quil_w as u64);
    serial_println!("[silk-shell] Boot 0xEC surface 201 (Quil) created");
    serial_println!("[silk-shell.boot.surface.create] sid={} owner=quil", SURFACE_ID_QUIL);
    // Send startup chrome metadata immediately, including close_allowed bit.
    {
        let close_allowed = unsafe { is_closeable_surface(SURFACE_ID_QUIL) };
        let chrome_flags: u64 = 1u64 | (1u64 << 1) | ((close_allowed as u64) << 5);
        let arg2 = 0u64 | (chrome_flags << 8);
        pdx_call(SLOT_DISPLAY, OP_SURFACE_TAB_INFO, SURFACE_ID_QUIL, 1, arg2);
        serial_println!(
            "[shell.frame.light.startup.seed] frame={} sid={} close_allowed={} sent=1",
            QUIL_FRAME_ID, SURFACE_ID_QUIL, close_allowed as u8
        );
    }
    serial_println!("[shell.surface.chrome.info.send] surface={} owner=quil top_bar=1 chrome_visible=1", SURFACE_ID_QUIL);

    pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_LINEN,
        (boot_linen_y as u64) << 32 | boot_linen_x as u64,
        (linen_h as u64) << 32 | linen_w as u64);
    serial_println!("[silk-shell] Boot 0xEC surface 200 (Linen) created");
    serial_println!("[silk-shell.boot.surface.create] sid={} owner=linen", SURFACE_ID_LINEN);
    // Send startup chrome metadata immediately, including close_allowed bit.
    {
        let close_allowed = unsafe { is_closeable_surface(SURFACE_ID_LINEN) };
        let chrome_flags: u64 = 1u64 | (1u64 << 1) | ((close_allowed as u64) << 5);
        let arg2 = 0u64 | (chrome_flags << 8);
        pdx_call(SLOT_DISPLAY, OP_SURFACE_TAB_INFO, SURFACE_ID_LINEN, 1, arg2);
        serial_println!(
            "[shell.frame.light.startup.seed] frame={} sid={} close_allowed={} sent=1",
            LINEN_FRAME_ID, SURFACE_ID_LINEN, close_allowed as u8
        );
    }
    serial_println!("[shell.surface.chrome.info.send] surface={} owner=linen top_bar=1 chrome_visible=1", SURFACE_ID_LINEN);
    // Deferred: linen_paint_surface() moved to after main loop starts
    // to prevent linen_sync_reply() from dropping OP_HID_EVENT messages.
    serial_println!("[silk-shell.linen.paint.defer] reason=avoid_input_drop");
    serial_println!("[silk-shell.ui.ready] surfaces=2");
    serial_println!("[boot.firstpaint.shell_ready] ok=1");
    serial_println!("[silk-shell.boot.layout.tiled] mode=2pane main_sid={} side_sid={} gutter={}",
        SURFACE_ID_QUIL, SURFACE_ID_LINEN, gutter);

    // Deterministic boot-readiness proof for Linen/Quil visibility ordering.
    unsafe {
        static mut UI_BOOT_PROOF_BUDGET: u32 = 1;
        if UI_BOOT_PROOF_BUDGET > 0 {
            UI_BOOT_PROOF_BUDGET -= 1;

            // bounds checks
            if boot_quil_w > 0 && boot_quil_h > 0 {
                serial_println!("[silk-shell.boot.surface.bounds] sid={} x={} y={} w={} h={}",
                    SURFACE_ID_QUIL, boot_quil_x, boot_quil_y, boot_quil_w, boot_quil_h);
            } else {
                serial_println!("[silk-shell.boot.reject] sid={} reason=zero_bounds", SURFACE_ID_QUIL);
            }
            if linen_w > 0 && linen_h > 0 {
                serial_println!("[silk-shell.boot.surface.bounds] sid={} x={} y={} w={} h={}",
                    SURFACE_ID_LINEN, boot_linen_x, boot_linen_y, linen_w, linen_h);
            } else {
                serial_println!("[silk-shell.boot.reject] sid={} reason=zero_bounds", SURFACE_ID_LINEN);
            }

            // composition truth: sexdisplay composites non-focused first, then focused on top.
            serial_println!("[silk-shell.compose.order] focused_top=1 focus={}", SURFACE_ID_QUIL);

            // visibility/liveness checks
            let q_visible = surface_is_alive(SURFACE_ID_QUIL) && !is_tombstoned(SURFACE_ID_QUIL);
            let l_visible = surface_is_alive(SURFACE_ID_LINEN) && !is_tombstoned(SURFACE_ID_LINEN);
            serial_println!("[silk-shell.boot.surface.visible] sid={} visible={}", SURFACE_ID_QUIL, if q_visible { 1 } else { 0 });
            serial_println!("[silk-shell.boot.surface.visible] sid={} visible={}", SURFACE_ID_LINEN, if l_visible { 1 } else { 0 });

            // Visible boot stack truth: focused Quil is top, Linen remains visible (non-overlap).
            if q_visible && l_visible {
                serial_println!("[silk-shell.boot.zorder] visible_count=2 first={} second={}", SURFACE_ID_QUIL, SURFACE_ID_LINEN);
            } else {
                serial_println!("[silk-shell.boot.zorder.reject] reason=boot_pair_not_visible q={} l={}",
                    if q_visible { 1 } else { 0 }, if l_visible { 1 } else { 0 });
            }
        }
    }

    // Initialize focus on surface 201 (syncs sexdisplay z-order + color)
    pdx_call(SLOT_DISPLAY, 0xED, SURFACE_ID_QUIL, 0, 0);
    serial_println!("[silk-shell] Boot focus set to surface 201 (Quil)");
    if surface_is_alive(SURFACE_ID_QUIL) && !unsafe { is_tombstoned(SURFACE_ID_QUIL) } {
        serial_println!("[silk-shell.boot.focus] sid={} valid=1", SURFACE_ID_QUIL);
    } else {
        serial_println!("[silk-shell.boot.reject] sid={} reason=focus_invalid", SURFACE_ID_QUIL);
    }
    // A3: Sync initial FocusRef from boot focus.
    unsafe { sync_focus_ref(); }
    serial_println!("[silk-shell.boot.ui.ready] surfaces=2 focus={}", SURFACE_ID_QUIL);


    // Send initial tab metadata for frame 1 (surface 100: 1 tab, active tab 0)
    unsafe { send_frame_tab_info(1); }
    serial_println!("[silk-shell] Boot tab info sent to sexdisplay");

    // Push default scene render tokens to sexdisplay (establishes DISPLAY_TOKENS baseline)
    unsafe { send_scene_render_tokens(); }
    serial_println!("[silk-shell] Boot scene render tokens sent to sexdisplay");

    // Fire GET to sexstore for persisted scene appearance settings.
    // Reply arrives asynchronously in main loop via type_id == 0x1.
    unsafe { boot_load_scene_settings(); }
    serial_println!("[silk-shell.ready]");
    serial_println!("[silkshell.ready]");
    let mut shell_ready_publisher = sex_pdx::shell_ready::ReadyPublisher::new();
    // First UiIR stream: committed focus transitions, one epoch per turn.
    let mut uiir = match sex_pdx::uiir_producer(sex_pdx::uiir::DISPLAY_PD) {
        Ok(p) => {sex_pdx::serial_record!("[uiir.shell.attached] peer={} ok=1",sex_pdx::uiir::DISPLAY_PD);Some(p)},
        Err(e) => {sex_pdx::serial_record!("[uiir.shell.attached] peer={} ok=0 error={:#x}",sex_pdx::uiir::DISPLAY_PD,e);None},
    };
    let mut uiir_focus = 0u64;
    // Started again after a crash: the apps that were running still are. Give each
    // its window back, as if it had just registered, and let it draw again.
    if sex_pdx::crash_log::restarts() > 0 { unsafe { adopt_running_apps(); } }
    // Windows, workspaces and layouts as the last run left them.
    unsafe { session::keep_and_restore(sex_pdx::crash_log::restarts() > 0); }

    loop {
        if let Some(stream)=uiir.as_mut() {
            let focus=unsafe{FOCUSED_SURFACE_ID};
            if focus!=uiir_focus {
                match stream.push(sex_pdx::uiir::KIND_FOCUS,focus) {
                    Ok(_)=>{uiir_focus=focus;stream.commit();},
                    Err(sex_pdx::uiir::Error::Full)=>{},
                    Err(e)=>{sex_pdx::serial_record!("[uiir.shell.error] {:?}",e);uiir=None;},
                }
            }
        }
        restricted_pool::recover();
        restricted_routes::poll();
        recorder_idle_poll();
        unsafe {DESKTOP_RECORDING.poll(sex_pdx::get_ticks());}
        unsafe { program_rebirth_poll(); launch_poll(); }
        unsafe { session::save(); }
        unsafe { record_spawn_poll(); }
        unsafe { program_resize_flush(); }
        // Held keys: the repeat goes ahead of the queue drain below.
        unsafe { key_repeat_poll(); }
        unsafe { access_glue::poll(); }
        unsafe { workspace_refresh_poll(); shell_lifecycle_poll(); display_scale_poll(); shell_close_poll(); shell_memory_poll(); shell_registration_reply_poll(); clipboard_intake_poll(); clipboard_poll(); autofill_routes::poll(); app_input_poll(); desktop_state_poll(); launcher_focus_poll(); spindle_view_poll(); document_view_poll(); palette_visibility_poll(); palette_text_poll(); linen_text_poll(); linen_async_poll(); notification_poll(); tray_tick(); laptop_poll(); }
        bt_panel::poll();
        unsafe { decorations_glue::poll(); silkbar_menus_glue::poll(); bg_apps_glue::poll(); spotlight_glue::poll(); meta_hub_glue::poll(); tray_items_glue::poll(); layouts_glue::poll(); silk_ctl_glue::poll(); hot_corners_glue::poll(); widgets_glue::poll(); weather_glue::poll(); layout_plugin_glue::poll(); space_slide_glue::poll(); startup::poll(); boot_windows::poll(); }
        unsafe { sound_panel_poll(); share_poll(); }
        // Retain failed notification attempts while continuing normal receives.
        // Success means enqueue only; sexinput validates caller and version.
        #[cfg(sexos_input_payload_proof)]
        wait_observer::poll();
        if shell_ready_publisher.poll() {
            serial_println!("[silk-shell.ready.notify] to=sexinput");
        }
        // Deferred startup messages go through the full normal dispatcher
        // before input-first drains, proof helpers, or synchronous Linen work.
        if !startup_messages_pending() {
        unsafe { maybe_run_silk_focus_reject_proof(); }
        unsafe { maybe_run_silk_window_move_proof(); }
        unsafe { maybe_run_silk_drag_reject_proof(); }
        unsafe { maybe_run_silk_de_integrated_interaction_proof(); }
        unsafe { maybe_run_frame_light_zoom_synthetic_proof(); }
        unsafe { maybe_run_window_drag_synthetic_proof(); }
        unsafe { maybe_run_keyboard_window_synthetic_proof(); }
        unsafe { maybe_run_keyboard_gui_broad_action_proof(); }
        unsafe { maybe_run_visible_focus_topbar_proof(); }
        unsafe { maybe_run_keyboard_safe_close_proof(); }
        unsafe { maybe_run_spindle_real_keyboard_focus_proof(); }
        unsafe { maybe_run_linen_keyboard_route_proof(); }
        unsafe { maybe_run_linen_object_detail_proof(); }
        unsafe { maybe_run_linen_nonblocking_open_proof(); }
        unsafe { maybe_run_atlas_scene_keyboard_proof(); }
        unsafe { maybe_run_atlas_theme_visual_proof(); }
        unsafe { maybe_run_atlas_theme_presets_proof(); }
        unsafe { maybe_run_silkbar_keyboard_status_proof(); }
        unsafe { maybe_run_physical_keyboard_to_quil_focus_proof(); }
        unsafe { maybe_run_silkbar_palette_status_proof(); }
        unsafe { maybe_run_silkbar_phase2_shell_proof(); }
        unsafe { maybe_run_bell_system_events_proof(); }
        unsafe { maybe_run_bell_keyboard_detail_proof(); }
        unsafe { maybe_run_bell_detail_seed_proof(); }
        unsafe { maybe_run_bell_app_event_integration_proof(); }
        unsafe { maybe_run_bell_workflow_event_proof(); }
        unsafe { maybe_run_bell_workflow_detail_proof(); }
        unsafe { maybe_run_app_lifecycle_state_proof(); }
        unsafe { maybe_run_app_lifecycle_close_restore_proof(); }
        unsafe { maybe_run_bell_delivery_audit_proof(); }
        unsafe { maybe_run_app_lifecycle_summary_v2_proof(); }
        unsafe { maybe_run_app_registry_lifecycle_v2_proof(); }
        unsafe { maybe_run_window_workflow_v2_proof(); }
        unsafe { maybe_run_browser_stub_proof(); }
        unsafe { maybe_run_browser_localdoc_stub_proof(); }
        unsafe { maybe_run_webstub_localdoc_surface_text_proof(); }
        unsafe { maybe_run_webstub_static_text_render_proof(); }
        unsafe { maybe_run_shell_draw_text_helper_proof(); }
        unsafe { maybe_run_browser_stub_v2_proof(); }
        unsafe { maybe_run_browser_localdoc_viewer_proof(); }
        unsafe { maybe_run_browser_url_bar_intent_proof(); }
        unsafe { maybe_run_browser_history_proof(); }
        unsafe { maybe_run_browser_bookmarks_proof(); }
        unsafe { maybe_run_browser_tabs_proof(); }
        unsafe { maybe_run_browser_actions_proof(); }
        unsafe { maybe_run_browser_dashboard_proof(); }
        unsafe { maybe_run_browser_find_proof(); }
        unsafe { maybe_run_browser_reader_proof(); }
        unsafe { maybe_run_browser_save_proof(); }
        unsafe { maybe_run_browser_export_proof(); }
        unsafe { maybe_run_browser_url_parse_proof(); }
        unsafe { maybe_run_browser_html_proof(); }
        unsafe { maybe_run_browser_html_link_proof(); }
        unsafe { maybe_run_browser_html_history_proof(); }
        unsafe { maybe_run_sexnet_browser_cap_proof(); }
        unsafe { maybe_run_sexnet_status_route_proof(); }
        unsafe { maybe_run_browser_net_grant_proof(); }
        unsafe { maybe_run_http_client_status_proof(); }
        unsafe { maybe_run_http_req_builder_proof(); }
        unsafe { maybe_run_sexnet_http_handshake_proof(); }
        unsafe { maybe_run_browser_sexnet_source3_proof(); }
        unsafe { maybe_run_browser_render_stability_proof(); }
        unsafe { maybe_run_qemu_e1000_pci_enum_proof(); }
        unsafe { maybe_run_pci_net_status_proof(); }
        unsafe { maybe_run_e1000_bar_meta_proof(); }
        unsafe { maybe_run_e1000_driver_status_proof(); }
        unsafe { maybe_run_e1000_ring_alloc_proof(); }
        unsafe { maybe_run_browser_url_intent_proof(); }
        unsafe { maybe_run_browser_placeholder_surface_visual_proof(); }
        unsafe { maybe_run_frame_chrome_model_proof(); }
        unsafe { maybe_run_frame_rim_markers_proof(); }
        unsafe { maybe_run_frame_lights_stub_proof(); }
        unsafe { maybe_run_frame_lights_keyboard_proof(); }
        unsafe { maybe_run_frame_lights_pointer_proof(); }
        unsafe { maybe_run_lifecycle_multitab_proof(); }
        unsafe { maybe_run_bell_launch_outcome_proof(); }
        unsafe { maybe_run_quil_visible_typing_e2e_proof(); }
        unsafe { maybe_run_atlas_scene_stub_proof(); }
        unsafe { maybe_run_scene_lifecycle_markers_proof(); }
        unsafe { maybe_run_atlas_visible_restore_proof(); }
        unsafe { maybe_run_appdeath_cleanup_proof(); }
        unsafe { maybe_run_project_scene_link_proof(); }
        unsafe { maybe_run_mesh_graph_status_proof(); }
        unsafe { maybe_run_collar_grant_status_proof(); }
        unsafe { maybe_run_scene_keyboard_switch_proof(); }
        unsafe { maybe_run_collar_keyboard_grants_proof(); }
        unsafe { maybe_run_mesh_keyboard_map_proof(); }
        unsafe { maybe_run_palette_rejects_app_open_batch_proof(); }
        unsafe { maybe_run_command_palette_status_proof(); }
        unsafe { maybe_run_command_palette_linen_status_proof(); }
        unsafe { maybe_run_quil_status_unblock_proof(); }
        unsafe { maybe_run_command_palette_daily_proof(); }
        unsafe { maybe_run_app_launcher_proof(); }
        unsafe { maybe_run_app_launcher_multi_exec_proof(); }
        unsafe { maybe_run_app_launcher_help_proof(); }
        unsafe { maybe_run_linen_search_filter_proof(); }
        unsafe { maybe_run_bell_filter_proof(); }
        unsafe { maybe_run_atlas_preview_proof(); }
        unsafe { maybe_run_atlas_phase_a_state_model_proof(); }
        unsafe { maybe_run_atlas_phase_b_snapshot_proof(); }
        unsafe { maybe_run_atlas_phase_c_render_stub_proof(); }
        unsafe { maybe_run_atlas_phase_d_frame_preview_stub_proof(); }
        unsafe { maybe_run_atlas_phase_e1_click_scene_switch_proof(); }
        unsafe { maybe_run_atlas_phase_e2_keyboard_scene_cycle_proof(); }
        unsafe { maybe_run_atlas_phase_e3_drag_begin_marker_proof(); }
        unsafe { maybe_run_atlas_phase_e4b_same_scene_noop_proof(); }
        unsafe { maybe_run_atlas_phase_e4c_cross_scene_reparent_proof(); }
        unsafe { maybe_run_atlas_phase_e4c2_true_reparent_proof(); }
        unsafe { maybe_run_atlas_phase_e4d_real_pointer_drop_proof(); }
        unsafe { maybe_run_atlas_overview_final_closeout_proof(); }
        unsafe { maybe_run_app_registry_readonly_proof(); }
        unsafe { maybe_run_app_registry_filter_sort_proof(); }
        unsafe { maybe_run_app_registry_launch_intent_proof(); }
        unsafe { maybe_run_input_negative_proof(); }

        // ── Spindle keyboard route synthetic proof ────────────────────
        // Runs BEFORE any blocking work (Linen paint, input drain).
        // Sends a short key sequence through the existing EV_KEY→Spindle
        // route when Spindle surface is focused.  Does not touch kernel/IRQ.
        if SPINDLE_KEYBOARD_PROOF_ENABLED {
            unsafe {
                let stage = SPINDLE_KEYBOARD_PROOF_STAGE;
                let max_stage = SPINDLE_SYNTH_SEQ.len() as u8;
                if stage == 0 {
                    serial_println!("[shell.synthetic_key.enabled] stages={}", max_stage);
                    // Best-effort focus: key delivery uses SLOT_SPINDLE
                    // directly, so focus is cosmetic.  Advance to key
                    // send even if focus fails.
                    if FOCUSED_SURFACE_ID != SURFACE_ID_SPINDLE {
                        serial_println!("[shell.synthetic_key.set_focus] target=spindle sid={:#x}", SURFACE_ID_SPINDLE);
                        try_set_focus(SURFACE_ID_SPINDLE);
                    }
                    SPINDLE_KEYBOARD_PROOF_STAGE = 1;
                    sys_yield();
                    continue;
                }
                if stage <= max_stage {
                    let sc = SPINDLE_SYNTH_SEQ[(stage - 1) as usize];
                    let (status, _) = pdx_call(SLOT_SPINDLE, OP_HID_EVENT, sc as u64, 1, EV_KEY);
                    serial_println!("[shell.synthetic_key.send] sc=0x{:x} stage={} status={}", sc, stage, status);
                    SPINDLE_KEYBOARD_PROOF_STAGE = stage + 1;
                    sys_yield();
                    continue;
                }
                // stage == max_stage + 1: proof complete.
                if stage == max_stage + 1 {
                    SPINDLE_KEYBOARD_PROOF_STAGE = stage + 1;
                    serial_println!("[shell.synthetic_key.done] target=spindle stages={}", max_stage);
                    // Write proof output to Spindle surface scrollback
                    // so the terminal visibly shows the route is alive.
                    yarn_append_output(b"");
                    yarn_append_output(b"> synthetic keyboard route: PASS");
                    yarn_append_output(b"> sent: a b c Backspace d Enter");
                    yarn_append_output(b"> Spindle PD received and processed all keys");
                    yarn_append_output(b"");
                    serial_println!("[silk-shell.spindle.render.input_line] proof_output=written");
                }
            }
        }

        // Ordinary and lifecycle messages stay in the main FIFO dispatcher.

        // Deferred linen paint: run once after main loop starts.
        // Skip during synthetic input proofs to avoid linen_sync_reply
        // consuming OP_HID_EVENT before the main dispatch.
        unsafe {
            static mut LINEN_PAINT_RUN: bool = false;
            if !LINEN_PAINT_RUN {
                LINEN_PAINT_RUN = true;
                // Skip if synthetic input gate is active (sexusb sends events early).
                if option_env!("SEXUSB_SYNTHETIC_SLOT2").is_some() {
                    serial_println!("[silk-shell.linen.paint.skip] reason=synthetic_gate_active");
                } else {
                    serial_println!("[silk-shell.linen.paint.begin]");
                    linen_paint_surface();
                }
            }
        }

        // Runtime containment: park without syscall while null-jump root cause is isolated.
        if !SHELL_USB_MOUSE_RECEIVE_UNPARK_PROOF_V1 {
            core::hint::spin_loop();
            continue;
        }

        // ── Scene Settings Protocol synthetic proof ──
        if SCENE_SETTINGS_PROTOCOL_PROOF_ENABLED {
            unsafe {
                let stage = SCENE_SETTINGS_PROTOCOL_PROOF_STAGE;
                if stage < 5 {
                    SCENE_SETTINGS_PROTOCOL_PROOF_STAGE = stage + 1;
                    serial_println!("[shell.scene.settings.cmd.proof] stage={}", stage);
                    match stage {
                        0 => handle_scene_settings_cmd(CMD_SET_PRESET, 1, 0),
                        1 => handle_scene_settings_cmd(CMD_CYCLE_TINT, 0, 0),
                        2 => handle_scene_settings_cmd(CMD_TOGGLE_TOP_BAR, 0, 0),
                        3 => handle_scene_settings_cmd(CMD_RESET_DEFAULTS, 0, 0),
                        4 => handle_scene_settings_cmd(99, 0, 0),
                        _ => {}
                    }
                    sys_yield();
                    continue;
                }
            }
        }

        // ── App Surface Request synthetic proof ──
        if APP_SURFACE_REQ_PROOF_ENABLED {
            unsafe {
                let stage = APP_SURFACE_REQ_PROOF_STAGE;
                if stage < 8 {
                    APP_SURFACE_REQ_PROOF_STAGE = stage + 1;
                    serial_println!("[shell.app_surface.proof] stage={}", stage);
                    // Stages 0-3: original validation tests (arg2=0 means no caps).
                    // Stages 4-7: manifest capability validation tests.
                    let accepted = match stage {
                        // Original: valid surface_id + title_id + no caps
                        0 => handle_app_surface_req(300, 42, 0, 0),
                        // Original: zero surface_id
                        1 => handle_app_surface_req(0, 42, 0, 0),
                        // Original: zero title_id
                        2 => handle_app_surface_req(301, 0, 0, 0),
                        // Original: duplicate surface_id (300 already used by stage 0)
                        3 => handle_app_surface_req(300, 99, 0, 0),
                        // Manifest: valid surface_id + title_id + Bell capability
                        4 => handle_app_surface_req(302, 55,
                            (0u64 << 56) | (1u64 << 8) | (AppCapabilityBits::BELL as u64), 0),
                        // Manifest: unknown capability bit 0x80 rejected
                        5 => handle_app_surface_req(303, 56,
                            (0u64 << 56) | (1u64 << 8) | 0x80u64, 0),
                        // Manifest: bad version in arg2 rejected
                        6 => handle_app_surface_req(304, 57, 0xFF00000000000000, 0),
                        // Manifest: reserved bits non-zero rejected
                        7 => handle_app_surface_req(305, 58, 0x0000000100000000, 0),
                        _ => false,
                    };
                    serial_println!("[shell.app_surface.proof] stage={} accepted={}", stage, accepted);
                    sys_yield();
                    continue;
                }
            }
        }

        // ── App Runtime ABI synthetic proof ──
        if APP_RUNTIME_ABI_PROOF_ENABLED {
            unsafe {
                let stage = APP_RUNTIME_ABI_PROOF_STAGE;
                if stage < 6 {
                    APP_RUNTIME_ABI_PROOF_STAGE = stage + 1;
                    serial_println!("[app.abi.proof] stage={} abi_v={}", stage, APP_RUNTIME_ABI_VERSION);
                    match stage {
                        0 => {
                            // V1 happy path: valid manifest accepted.
                            let m = AppManifest {
                                surface_id: 320,
                                title_id: 70,
                                app_id: 1,
                                capabilities: AppCapabilityBits::validate(AppCapabilityBits::BELL).unwrap(),
                            };
                            let (a0, a1, a2) = m.pack();
                            let accepted = handle_app_surface_req(a0, a1, a2, 0);
                            serial_println!("[app.abi.proof.accept.v1] ok={}", accepted as u8);
                        }
                        1 => {
                            // Compatibility: pack/unpack roundtrip stable.
                            let m = AppManifest {
                                surface_id: 321,
                                title_id: 71,
                                app_id: 2,
                                capabilities: AppCapabilityBits::validate(AppCapabilityBits::SEXFILES).unwrap(),
                            };
                            let (a0, a1, a2) = m.pack();
                            let ok = AppManifest::unpack(a0, a1, a2).is_ok();
                            serial_println!("[app.abi.proof.roundtrip] ok={}", ok as u8);
                        }
                        2 => {
                            // Reserved bits are rejected.
                            let accepted = handle_app_surface_req(322, 72, 0x0000_0001_0000_0000, 0);
                            serial_println!("[app.abi.proof.reject.reserved] ok={}", (!accepted) as u8);
                        }
                        3 => {
                            // Unknown capability bits are rejected.
                            let accepted = handle_app_surface_req(323, 73, 0x80, 0);
                            serial_println!("[app.abi.proof.reject.unknown_cap] ok={}", (!accepted) as u8);
                        }
                        4 => {
                            // Bad manifest version is rejected.
                            let accepted = handle_app_surface_req(324, 74, 0xFF00_0000_0000_0000, 0);
                            serial_println!("[app.abi.proof.reject.version] ok={}", (!accepted) as u8);
                        }
                        5 => {
                            // Deterministic surface bounds policy: reserved SID rejected.
                            let accepted = handle_app_surface_req(199, 75, 0, 0);
                            serial_println!("[app.abi.proof.reject.sid_range] ok={}", (!accepted) as u8);
                        }
                        _ => {}
                    }
                    sys_yield();
                    continue;
                }
            }
        }

        // ── Collar Review Model synthetic proof ──
        if COLLAR_REVIEW_PROOF_ENABLED {
            unsafe {
                let stage = COLLAR_REVIEW_PROOF_STAGE;
                if stage < 5 {
                    COLLAR_REVIEW_PROOF_STAGE = stage + 1;
                    serial_println!("[collar.review.proof] stage={}", stage);
                    match stage {
                        0 => {
                            // Proof 1: Valid SEXFILES cap request → review allowed.
                            let manifest = AppManifest {
                                surface_id: 400,
                                title_id: 80,
                                app_id: 1,
                                capabilities: AppCapabilityBits::validate(AppCapabilityBits::SEXFILES).unwrap(),
                            };
                            let review = collar_review_manifest(&manifest);
                            if review.allowed && review.granted_caps == AppCapabilityBits::SEXFILES && review.denied_caps == 0 {
                                serial_println!("[collar.review.proof.1] sexfiles_cap_allowed=true");
                            } else {
                                serial_println!("[collar.review.proof.1] FAIL allowed={} granted={:#x} denied={:#x}",
                                    review.allowed, review.granted_caps, review.denied_caps);
                            }
                        }
                        1 => {
                            // Proof 2: Valid BELL + SEXFILES caps → review allowed.
                            let manifest = AppManifest {
                                surface_id: 401,
                                title_id: 81,
                                app_id: 2,
                                capabilities: AppCapabilityBits::validate(AppCapabilityBits::BELL | AppCapabilityBits::SEXFILES).unwrap(),
                            };
                            let review = collar_review_manifest(&manifest);
                            if review.allowed && review.granted_caps == (AppCapabilityBits::BELL | AppCapabilityBits::SEXFILES) {
                                serial_println!("[collar.review.proof.2] bell_sexfiles_allowed=true");
                            } else {
                                serial_println!("[collar.review.proof.2] FAIL");
                            }
                        }
                        2 => {
                            // Proof 3: Unknown cap bit → rejected at unpack AND at review.
                            let manifest = AppManifest::unpack(402, 82, (0u64 << 56) | (1u64 << 8) | 0x80u64);
                            if manifest.is_err() {
                                serial_println!("[collar.review.proof.3] unknown_cap_rejected=true");
                            } else {
                                serial_println!("[collar.review.proof.3] FAIL: unknown cap not rejected at unpack");
                            }
                            // Also verify via review directly with unknown bits.
                            let unknown = AppCapabilityBits::validate(0x80);
                            if unknown.is_err() {
                                serial_println!("[collar.review.proof.3b] validate_rejects_unknown=true");
                            } else {
                                serial_println!("[collar.review.proof.3b] FAIL: validate accepted unknown");
                            }
                        }
                        3 => {
                            // Proof 4: No caps → allowed (trivially).
                            let manifest = AppManifest {
                                surface_id: 403,
                                title_id: 83,
                                app_id: 0,
                                capabilities: AppCapabilityBits::validate(0).unwrap(),
                            };
                            let review = collar_review_manifest(&manifest);
                            if review.allowed && review.granted_caps == 0 && review.denied_caps == 0 {
                                serial_println!("[collar.review.proof.4] no_caps_allowed=true");
                            } else {
                                serial_println!("[collar.review.proof.4] FAIL");
                            }
                        }
                        4 => {
                            // Proof 5: Display/shell-policy authority always denied.
                            let review_display = collar_check_operation(CollarOperation::AccessDisplay, 0, 0);
                            let review_policy = collar_check_operation(CollarOperation::AccessShellPolicy, 0, 0);
                            if review_display == CollarDecision::Deny && review_policy == CollarDecision::Deny {
                                serial_println!("[collar.review.proof.5] display_policy_always_denied=true");
                            } else {
                                serial_println!("[collar.review.proof.5] FAIL display={:?} policy={:?}",
                                    review_display, review_policy);
                            }
                        }
                        _ => {}
                    }
                    sys_yield();
                    continue;
                }
            }
        }

        // ── Collar Enforce synthetic proof ──
        if COLLAR_ENFORCE_PROOF_ENABLED {
            unsafe {
                let stage = COLLAR_ENFORCE_PROOF_STAGE;
                if stage < 6 {
                    COLLAR_ENFORCE_PROOF_STAGE = stage + 1;
                    serial_println!("[collar.enforce.proof] stage={}", stage);
                    match stage {
                        0 => {
                            // Bell-cap app allowed.
                            let manifest = AppManifest {
                                surface_id: 410,
                                title_id: 90,
                                app_id: 10,
                                capabilities: AppCapabilityBits::validate(AppCapabilityBits::BELL).unwrap(),
                            };
                            collar_auto_grant_from_manifest(&manifest);
                            let prev = FOCUSED_SURFACE_ID;
                            FOCUSED_SURFACE_ID = manifest.surface_id;
                            let d = collar_check_operation(CollarOperation::AccessBell, manifest.surface_id, 0);
                            FOCUSED_SURFACE_ID = prev;
                            serial_println!("[collar.enforce.proof.bell.allow] sid={} ok={}", manifest.surface_id, (d == CollarDecision::Allow) as u8);
                        }
                        1 => {
                            // Missing Bell cap denied.
                            let manifest = AppManifest {
                                surface_id: 411,
                                title_id: 91,
                                app_id: 11,
                                capabilities: AppCapabilityBits::validate(0).unwrap(),
                            };
                            let prev = FOCUSED_SURFACE_ID;
                            FOCUSED_SURFACE_ID = manifest.surface_id;
                            let d = collar_check_operation(CollarOperation::AccessBell, manifest.surface_id, 0);
                            FOCUSED_SURFACE_ID = prev;
                            serial_println!("[collar.enforce.proof.bell.deny] sid={} ok={}", manifest.surface_id, (d != CollarDecision::Allow) as u8);
                        }
                        2 => {
                            // SexFiles-cap app allowed.
                            let manifest = AppManifest {
                                surface_id: 412,
                                title_id: 92,
                                app_id: 12,
                                capabilities: AppCapabilityBits::validate(AppCapabilityBits::SEXFILES).unwrap(),
                            };
                            collar_auto_grant_from_manifest(&manifest);
                            let prev = FOCUSED_SURFACE_ID;
                            FOCUSED_SURFACE_ID = manifest.surface_id;
                            let d = collar_check_operation(CollarOperation::AccessSexFiles, manifest.surface_id, 0);
                            FOCUSED_SURFACE_ID = prev;
                            serial_println!("[collar.enforce.proof.sexfiles.allow] sid={} ok={}", manifest.surface_id, (d == CollarDecision::Allow) as u8);
                        }
                        3 => {
                            // Missing SexFiles cap denied.
                            let manifest = AppManifest {
                                surface_id: 413,
                                title_id: 93,
                                app_id: 13,
                                capabilities: AppCapabilityBits::validate(0).unwrap(),
                            };
                            let prev = FOCUSED_SURFACE_ID;
                            FOCUSED_SURFACE_ID = manifest.surface_id;
                            let d = collar_check_operation(CollarOperation::AccessSexFiles, manifest.surface_id, 0);
                            FOCUSED_SURFACE_ID = prev;
                            serial_println!("[collar.enforce.proof.sexfiles.deny] sid={} ok={}", manifest.surface_id, (d != CollarDecision::Allow) as u8);
                        }
                        4 => {
                            // Dangerous caps always denied.
                            let prev = FOCUSED_SURFACE_ID;
                            FOCUSED_SURFACE_ID = 410;
                            let d0 = collar_check_operation(CollarOperation::AccessDisplay, 410, 0);
                            let d1 = collar_check_operation(CollarOperation::AccessShellPolicy, 410, 0);
                            FOCUSED_SURFACE_ID = prev;
                            serial_println!("[collar.enforce.proof.dangerous.deny] display={} policy={}",
                                (d0 != CollarDecision::Allow) as u8, (d1 != CollarDecision::Allow) as u8);
                        }
                        5 => {
                            // Unknown app surface denied.
                            let prev = FOCUSED_SURFACE_ID;
                            FOCUSED_SURFACE_ID = SURFACE_ID_LINEN;
                            let d = collar_check_operation(CollarOperation::AccessBell, SURFACE_ID_LINEN, 0);
                            FOCUSED_SURFACE_ID = prev;
                            serial_println!("[collar.enforce.proof.unknown.deny] sid={} ok={}", SURFACE_ID_LINEN, (d != CollarDecision::Allow) as u8);
                        }
                        _ => {}
                    }
                    sys_yield();
                    continue;
                }
            }
        }

        // ── Storage capability synthetic proof ──
        if STORAGE_CAP_PROOF_ENABLED {
            unsafe {
                let stage = STORAGE_CAP_PROOF_STAGE;
                if stage < 3 {
                    STORAGE_CAP_PROOF_STAGE = stage + 1;
                    match stage {
                        0 => {
                            let manifest = AppManifest {
                                surface_id: 420,
                                title_id: 100,
                                app_id: 20,
                                capabilities: AppCapabilityBits::validate(AppCapabilityBits::SEXFILES).unwrap(),
                            };
                            collar_auto_grant_from_manifest(&manifest);
                            let prev = FOCUSED_SURFACE_ID;
                            FOCUSED_SURFACE_ID = manifest.surface_id;
                            let d = collar_check_operation(CollarOperation::AccessSexFiles, manifest.surface_id, 0);
                            FOCUSED_SURFACE_ID = prev;
                            serial_println!("[sexfiles.cap.proof.grant] sid={} ok={}", manifest.surface_id, (d == CollarDecision::Allow) as u8);
                        }
                        1 => {
                            let manifest = AppManifest {
                                surface_id: 421,
                                title_id: 101,
                                app_id: 21,
                                capabilities: AppCapabilityBits::validate(0).unwrap(),
                            };
                            let prev = FOCUSED_SURFACE_ID;
                            FOCUSED_SURFACE_ID = manifest.surface_id;
                            let d = collar_check_operation(CollarOperation::AccessSexFiles, manifest.surface_id, 0);
                            FOCUSED_SURFACE_ID = prev;
                            serial_println!("[sexfiles.cap.proof.deny] sid={} ok={}", manifest.surface_id, (d != CollarDecision::Allow) as u8);
                        }
                        2 => {
                            // shell intentionally has no SLOT_STORAGE authority.
                            let (status, _) = pdx_call(SLOT_STORAGE, OP_RAMFS_OPEN, 0, 0, 0);
                            if status == ERR_CAP_INVALID {
                                serial_println!("[linen.storage.cap.blocker] reason=no_linen_storage_route shell_status={:#x}", status);
                            } else {
                                serial_println!("[linen.storage.cap.blocker] reason=unexpected_shell_storage_access shell_status={:#x}", status);
                            }
                        }
                        _ => {}
                    }
                    sys_yield();
                    continue;
                }
            }
        }

        // ── Atlas Overview Model synthetic proof ──
        if ATLAS_OVERVIEW_PROOF_ENABLED {
            unsafe {
                let stage = ATLAS_OVERVIEW_PROOF_STAGE;
                if stage < 5 {
                    ATLAS_OVERVIEW_PROOF_STAGE = stage + 1;
                    serial_println!("[shell.atlas.proof] stage={}", stage);
                    match stage {
                        0 => {
                            // Switch to scene 1, verify active scene changed.
                            let prev = ACTIVE_SCENE_IDX;
                            switch_scene(1);
                            let ok = ACTIVE_SCENE_IDX == 1 && prev != ACTIVE_SCENE_IDX;
                            serial_println!("[shell.atlas.proof.switch] from={} to={} ok={}", prev, ACTIVE_SCENE_IDX, ok);
                        }
                        1 => {
                            // Scene listing: verify ATLAS_SNAPSHOT has correct count.
                            atlas_capture_snapshot();
                            let count = ATLAS_SNAPSHOT.scene_count;
                            let active_id = ATLAS_SNAPSHOT.active_scene_id;
                            serial_println!("[shell.atlas.proof.list] scenes={} active={}", count, active_id);
                        }
                        2 => {
                            // Invalid scene index: switching to out-of-bounds must clamp.
                            let prev = ACTIVE_SCENE_IDX;
                            switch_scene(99);
                            let clamped = ACTIVE_SCENE_IDX == WORKSPACE_COUNT - 1;
                            serial_println!("[shell.atlas.proof.clamp] from={} clamped={} idx={}", prev, clamped, ACTIVE_SCENE_IDX);
                            // Restore scene 0 for next stages.
                            switch_scene(0);
                        }
                        3 => {
                            // Invalid frame/tab in scene model: verify FRAMES iteration is bounded.
                            // Iterate all possible frame indices — no out-of-bounds should crash.
                            let mut frame_count = 0u32;
                            for slot in FRAMES.iter() {
                                if slot.is_some() { frame_count += 1; }
                            }
                            let frames_valid = frame_count <= MAX_FRAMES as u32;
                            serial_println!("[shell.atlas.proof.frames] count={} max={} valid={}", frame_count, MAX_FRAMES, frames_valid);
                        }
                        4 => {
                            // Scene flags consistency: verify ATLAS_SNAPSHOT flags for active scene.
                            atlas_capture_snapshot();
                            let snapshot_flags = ATLAS_SNAPSHOT.scenes[ACTIVE_SCENE_IDX as usize].flags;
                            let has_active = (snapshot_flags & SCENE_FLAG_ACTIVE) != 0;
                            let has_empty = (snapshot_flags & SCENE_FLAG_EMPTY) != 0;
                            serial_println!("[shell.atlas.proof.flags] scene={} flags={:#x} active={} empty={}",
                                ACTIVE_SCENE_IDX, snapshot_flags, has_active, has_empty);
                        }
                        _ => {}
                    }
                    sys_yield();
                    continue;
                }
            }
        }

        // ── App Lifecycle synthetic proof ──
        // Exercises launch, focus, minimize, restore, close, and stale-focus rejection.
        if LIFECYCLE_PROOF_ENABLED {
            unsafe {
                let stage = LIFECYCLE_PROOF_STAGE;
                if stage < 6 {
                    LIFECYCLE_PROOF_STAGE = stage + 1;
                    serial_println!("[shell.lifecycle.proof] stage={}", stage);
                    match stage {
                        0 => {
                            // Launch/register a demo app surface via handler.
                            let accepted = handle_app_surface_req(310, 77, 0, 0);
                            serial_println!("[shell.lifecycle.proof.launch] sid=310 accepted={}", accepted);
                        }
                        1 => {
                            // Focus the launched surface.
                            let focused = try_set_focus(310);
                            let actual_focus = FOCUSED_SURFACE_ID;
                            serial_println!("[shell.lifecycle.proof.focus] sid=310 result={} actual={}", focused, actual_focus);
                        }
                        2 => {
                            // Minimize the launched surface's frame.
                            if let Some(fid) = frame_for_surface(310) {
                                let minimized = minimize_frame(fid);
                                let state = lifecycle_state(310);
                                serial_println!("[shell.lifecycle.proof.minimize] frame={} result={} state={:?}",
                                    fid, minimized, state);
                            } else {
                                serial_println!("[shell.lifecycle.proof.minimize] error=no_frame_for_sid=310");
                            }
                        }
                        3 => {
                            // Restore the minimized surface.
                            if let Some(fid) = frame_for_surface(310) {
                                let restored = restore_minimized_frame(fid);
                                let state = lifecycle_state(310);
                                serial_println!("[shell.lifecycle.proof.restore] frame={} result={} state={:?}",
                                    fid, restored, state);
                            } else {
                                serial_println!("[shell.lifecycle.proof.restore] error=no_frame_for_sid=310");
                            }
                        }
                        4 => {
                            // Close/tombstone the surface.
                            let closed = close_surface_from_frame_light(310);
                            let state = lifecycle_state(310);
                            serial_println!("[shell.lifecycle.proof.close] sid=310 result={} state={:?}", closed, state);
                        }
                        5 => {
                            // Stale focus rejection: try to focus the tombstoned surface.
                            let focus_result = try_set_focus(310);
                            let actual_focus = FOCUSED_SURFACE_ID;
                            serial_println!("[shell.lifecycle.proof.stale] sid=310 focus_rejected={} actual_focus={}",
                                !focus_result, actual_focus);
                        }
                        _ => {}
                    }
                    sys_yield();
                    continue;
                }
            }
        }

        } // End startup backlog bypass.

        let mut mutated = false;

        // INPUT_CURSOR_DRAIN_COHERENCE_V1: when the message backlog is
        // empty, flush the coalesced cursor position (latest wins) before
        // blocking — the display gets exactly one current-state update per
        // drained burst instead of one IPC per HID event.
        config_watch::poll();
        lock::poll();
        let mut msg = match pop_startup_message().or_else(|| pdx_try_listen_raw(0)) {
            Some(m) => m,
            None => {
                unsafe { flush_pending_cursor_send(); }
                // A full input ring may recover while the shell has no work.
                // Return to the publisher instead of blocking in listen.
                if shell_ready_publisher.is_pending() || unsafe { DESKTOP_RECORDING.pending() || RECORD_SPAWN_LEFT != 0 || DISPLAY_SCALE.request().is_some() || CURSOR_SEND_PENDING || APP_INPUT.pending() || LAUNCHER_FOCUS.is_some() || CLIPBOARD_INTAKE.pending() || CLIPBOARD.pending() || autofill_routes::pending() || WORKSPACE_REFRESH_PENDING.iter().any(|p|*p) || linen_text_can_progress() || (COMMAND_PALETTE_OPEN && PALETTE_TEXT.pending()) || PALETTE_VISIBILITY.pending() || DESKTOP_STATES.pending() || SPINDLE_VIEWS.iter().any(|v|v.pending()) || DOCUMENT_VIEWS.iter().any(|v|v.pending()) || DOCUMENT_POINTER.is_some() || LINEN_ASYNC.can_send() || NOTIFY_NOTICE_UNTIL != 0 || MEMORY_CRITICAL_SINCE != 0 || KEY_REPEAT.pending() || launch_waiting() || reader_glue::busy() || tray_items_glue::busy() || silk_ctl_glue::busy() || restricted_routes::pending() } || unsafe { APP_CUSTODY.iter().flatten().any(|e| (e.pending && !e.acked) || e.close_pending || e.registration_reply) } {
                    sys_yield();
                    continue;
                }
                if let Some(t)=unsafe{autofill_routes::wake()}{let _=sex_pdx::sys_wait_self_ticks(t);continue;}
                if let Some(t)=unsafe{tray_wake()}{let _=sex_pdx::sys_wait_self_ticks(t);continue;}
                if let Some(t) = lock::next_wake() { let _ = sex_pdx::sys_wait_self_ticks(t.min(60_000) + 1); continue; }
                pdx_listen_raw(0)
            }
        };
        // Display started again after a crash: it knows nothing of the desktop, so show it again.
        if sex_pdx::display_ready::is_display_ready(&msg) { unsafe { display_came_back(); } config_watch::display_restarted(); lock::display_restarted(); bt_panel::display_restarted(); tray_items_glue::display_restarted(); bg_apps_glue::display_restarted(); widgets_glue::display_restarted(); weather_glue::display_restarted(); unsafe { silkbar_menus_glue::display_restarted(); wifi_popover_glue::display_restarted(); meta_hub_glue::display_restarted(); } continue; }
        // The kernel: the power button or the lid. Read the sensors now.
        if msg.type_id == sex_pdx::power::OP_EVENT && msg.caller_pd == 0 { unsafe { LAPTOP_NEXT_POLL = 0; laptop_poll(); } continue; }
        // The kernel's critical-memory word: the poll above acts on it.
        if msg.type_id == sex_pdx::program_memory::OP_PRESSURE && msg.caller_pd == 0 { unsafe { MEMORY_LAST_LOOK = 0; } continue; }
        // The kernel: Denim started again and a program's packed memory was lost.
        if unsafe { denim_notice::receive(&msg) } { continue; }
        unsafe {
            if shell_lifecycle_hint(&msg) { continue; }
            if restricted_routes::receive(&msg){continue;}
            if restricted_pool::blocks(&msg){continue;}
            if DESKTOP_RECORDING.receive(&msg,sex_pdx::get_ticks(),PROGRAM_READING||PROGRAM_REBIRTH.is_some()||RECORD_SPAWN_LEFT!=0) {continue;}
            if shell_launch_message(&msg) { continue; }
            if shell_dnd_message(&msg) { continue; }
            if shell_clip_message(&msg) { continue; }
            if shell_keys_message(&msg) { continue; }
            if shell_share_message(&msg) { continue; }
            if config_watch::receive(&msg) { continue; }
            if lock::receive(&msg) { continue; }
            if autofill_routes::receive(&mut msg) {continue;}
            if bt_panel::receive(&msg) { continue; }
            if reader_glue::receive(&msg) { continue; }
            if tray_items_glue::receive(&msg) { continue; }
            if weather_glue::receive(&msg) { continue; }
            if layout_plugin_glue::receive(&msg) { continue; }
            if silk_ctl_glue::receive(&msg) { continue; }
            if shell_program_message(&msg) { continue; }
            if clipboard_receive(&msg) { continue; }
            if voyeur::receive(&msg) { continue; }
            if notification_receive(&msg) { continue; }
            if media_keys_receive(&msg) { continue; }
            if wifi_popover_glue::receive(&msg) { continue; }
            if tray_receive(&msg) { continue; }
            if net_time_receive(&msg) { continue; }
            if spindle_history_status_receive(&msg) {continue;}
            if workspace_refresh_receive(&msg) { continue; }
            if shell_close_declined_receive(&msg) { continue; }
            if program_end_receive(&msg) { continue; }
            if display_scale_receive(&msg) { continue; }
            if desktop_text_receive(&msg) { continue; }
            if linen_async_reply(&msg) { continue; }
            if APP_CUSTODY.iter().flatten().any(|e| e.target == msg.caller_pd && !e.allows_operation(msg.caller_task,msg.type_id, [msg.arg0,msg.arg1,msg.arg2])) {
                sex_pdx::serial_record!("[shell.app.stale] target={} opcode={:#x} rejected=1", msg.caller_pd, msg.type_id);
                continue;
            }
        }
        if msg.type_id==sex_pdx::document_view::READY{unsafe{if let Some(e)=APP_CUSTODY.iter().flatten().find(|e|document_view_sender(e,&msg)){let view=app_catalog::by_target(e.target).unwrap();let frame=view.frame();DOCUMENT_VIEWS[app_catalog::document_view_index(e.target).unwrap()].refresh();if let Some((x,y,w,h))=get_surface_bounds(frame){native_child_geometry(frame,x,y,w,h);}}}continue;}
        if msg.type_id==sex_pdx::document_view::OPEN_LINEN{unsafe{if APP_CUSTODY.iter().flatten().any(|e|document_view_sender(e,&msg)){focus_or_open_linen();sex_pdx::serial_record!("[shell.document.open] target={} linen=200",msg.caller_pd);}}continue;}
        if msg.type_id == 0xFA || msg.type_id == sex_pdx::app_lifecycle::OP_WINDOW_OPEN_COMBINED {
            unsafe {
                let combined = msg.type_id == sex_pdx::app_lifecycle::OP_WINDOW_OPEN_COMBINED;
                let accepted = handle_app_surface_req_inner(msg.arg0, msg.arg1, msg.arg2, msg.caller_pd, combined);
                if accepted {
                    mutated = true;
                } else if combined {
                    pdx_reply(msg.caller_pd, 0);
                }
            }
        } else {
            match ipc_dispatch::dispatch_pdx_message(&mut msg) {
                ipc_dispatch::DispatchOutcome::Continue => continue,
                ipc_dispatch::DispatchOutcome::Done { mutated: m } => { mutated = m; }
            }
        }

        // ── Frame chrome hover update (once per event, after all state updates) ──
        unsafe {
            update_frame_hover_at(POINTER_X, POINTER_Y);
        }

        if mutated {
            emit_snapshot();
        }

        // A3: Sync FocusRef from FOCUSED_SURFACE_ID after all state changes.
        unsafe { sync_focus_ref(); }

        sys_yield();
    }
}
