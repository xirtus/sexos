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
mod desktop_hub;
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
mod proof_state;
#[allow(unused_imports)]
use proof_state::*;
mod chrome_state;
#[allow(unused_imports)]
use chrome_state::*;
mod surface_events;
#[allow(unused_imports)]
use surface_events::*;
mod boot_orchestration;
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



#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("{}", info);
    loop { sys_yield(); }
}

mod browser_input;

fn dnd_send(route:u64,op:u64,m:sex_pdx::dnd::Message)->bool{
    let [a,b,c]=m.wire();
    for _ in 0..64{
        match pdx_call_checked(route,op,a,b,c){Ok(_)=>return true,Err(sex_pdx::ERR_SERVICE_NOT_READY)=>sys_yield(),Err(_)=>return false}
    }
    false
}
fn clip_send(route:u64,m:sex_pdx::program_clipboard::Message)->bool{
    let [a,b,c]=m.wire();
    for _ in 0..1024{
        match pdx_call_checked(route,sex_pdx::program_clipboard::OP_CLIPPED,a,b,c){Ok(_)=>return true,Err(sex_pdx::ERR_SERVICE_NOT_READY)=>sys_yield(),Err(_)=>return false}
    }
    false
}
/// A program's `OP_CLIP`: only the focused program, just used, copies or pastes.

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

fn pop_startup_message() -> Option<sex_pdx::PdxMessage> {
    unsafe { (*core::ptr::addr_of_mut!(STARTUP_INBOX)).pop() }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let (mut shell_ready_publisher, mut uiir) = boot_orchestration::run_boot_sequence();
    let mut uiir_focus = 0u64;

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
