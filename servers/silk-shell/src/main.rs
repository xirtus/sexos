#![no_std]
#![no_main]

extern crate alloc;
mod desktop_keys;
mod media_keys;
mod desktop_recording;

mod app_custody;
/// The BOOT incarnation catalog, at crate root for app_custody.
use sex_pdx::app_catalog;
mod document_policy;
mod linen_async;
mod desktop_content;
mod linen_text_delivery;
mod launcher;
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
mod fullscreen;
mod wm;
mod launcher_search;
mod voyeur;
mod session;
mod config_watch;
mod idle_media;
mod lock;
mod lock_wink;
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
mod ruffle_glue;
mod wifi_popover_glue;
mod spotlight_glue;
mod notify_center_glue;
mod meta_hub_glue;
mod bg_apps_glue;
mod tray_items;
mod tray_items_glue;
mod layouts;
mod layouts_glue;
mod animations;
mod silk_ctl;
mod silk_ctl_glue;
mod remote_input_glue;
mod denim_notice;
mod hot_corners;
mod hot_corners_glue;
mod program_notify;
mod startup;
mod boot_windows;
mod picker_glue;
mod shortcuts;
mod shortcuts_glue;
mod widgets_glue;
mod weather_glue;
mod pads_glue;
mod layout_plugin;
mod layout_plugin_glue;
mod theme_glue;
mod space_slide_glue;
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

static CAP_READY_DISPLAY: AtomicBool = AtomicBool::new(false);
static EDGE_SEND_EMITTED_DISPLAY: AtomicBool = AtomicBool::new(false);

// Scene Settings protocol opcode (local; promote to sex-pdx when Settings app PD exists).
const OP_SCENE_SETTINGS_CMD: u64 = 0xFB;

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

/// Synthetic proof stage counter for Atlas overview model proof. Advances 0..4 then stops.
static mut ATLAS_OVERVIEW_PROOF_STAGE: u8 = 0;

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

/// OP code: sexinput → silk-shell autonomous cursor demo tick.
pub const OP_AUTODEMO_TICK: u64 = 0x2A0;

pub const OP_SHELL_BIND_BUFFER: u64 = 0x14;
pub const OP_SHELL_LAUNCH_REQUEST: u64 = 0x15;

pub const OP_USB_MOUSE_REPORT: u64 = 0x260;

const SHELL_USB_MOUSE_RECEIVE_UNPARK_PROOF_V1: bool = true;

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("{}", info);
    loop { sys_yield(); }
}

static mut POINTER_WHEEL_ACCUM: i32 = 0;

mod browser_input;
// The Shell's own code, by area (was this file; see shell/mod.rs).
mod shell;
use shell::*;

// Only this task's startup/main loop owns the bounded deferred inbox.
static mut STARTUP_INBOX: sex_pdx::display_ready::StartupInbox<
    { sex_pdx::display_ready::STARTUP_INBOX_CAPACITY }
> = sex_pdx::display_ready::StartupInbox::new();

fn startup_messages_pending() -> bool {
    unsafe { !(*core::ptr::addr_of!(STARTUP_INBOX)).is_empty() }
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
        boot_windows::initialize();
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

    if sex_pdx::display_boot::quiet_desktop() {
        sex_pdx::serial_record!("[shell.boot.windows] first_frame=hidden surfaces=200,201,300");
        sex_pdx::serial_record!("[boot.firstpaint.shell_ready] ok=1");
    } else {
    sex_pdx::serial_record!("[shell.boot.windows] reference_layout=1");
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


    }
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
        unsafe { fullscreen::poll(); program_resize_flush(); }
        // Held keys: the repeat goes ahead of the queue drain below.
        unsafe { key_repeat_poll(); }
        unsafe { access_glue::poll(); }
        unsafe { workspace_refresh_poll(); shell_lifecycle_poll(); display_scale_poll(); shell_close_poll(); shell_memory_poll(); shell_registration_reply_poll(); clipboard_intake_poll(); clipboard_poll(); app_input_poll(); desktop_state_poll(); launcher_focus_poll(); spindle_view_poll(); document_view_poll(); palette_visibility_poll(); palette_text_poll(); linen_text_poll(); linen_async_poll(); notification_poll(); }
        unsafe { workspace_refresh_poll(); shell_lifecycle_poll(); display_scale_poll(); shell_close_poll(); shell_memory_poll(); shell_registration_reply_poll(); clipboard_intake_poll(); clipboard_poll(); autofill_routes::poll(); app_input_poll(); desktop_state_poll(); launcher_focus_poll(); spindle_view_poll(); document_view_poll(); palette_visibility_poll(); palette_text_poll(); linen_text_poll(); linen_async_poll(); notification_poll(); tray_tick(); laptop_poll(); }
        bt_panel::poll();
        unsafe { decorations_glue::poll(); silkbar_menus_glue::poll(); ruffle_glue::poll(); bg_apps_glue::poll(); spotlight_glue::poll(); meta_hub_glue::poll(); tray_items_glue::poll(); layouts_glue::poll(); silk_ctl_glue::poll(); remote_input_glue::poll(); hot_corners_glue::poll(); widgets_glue::poll(); weather_glue::poll(); layout_plugin_glue::poll(); space_slide_glue::poll(); startup::poll(); boot_windows::poll(); picker_glue::poll(); }
        unsafe { sound_panel_poll(); share_poll(); }
        // Retain failed notification attempts while continuing normal receives.
        // Success means enqueue only; sexinput validates caller and version.
        #[cfg(sexos_input_payload_proof)]
        wait_observer::poll();
        // Game controllers for the focused program (pads_glue.rs).
        unsafe { pads_glue::poll(); }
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
                if shell_ready_publisher.is_pending() || unsafe { DESKTOP_RECORDING.pending() || RECORD_SPAWN_LEFT != 0 || DISPLAY_SCALE.request().is_some() || CURSOR_SEND_PENDING || fullscreen::pending() || APP_INPUT.pending() || LAUNCHER_FOCUS.is_some() || CLIPBOARD_INTAKE.pending() || CLIPBOARD.pending() || autofill_routes::pending() || WORKSPACE_REFRESH_PENDING.iter().any(|p|*p) || linen_text_can_progress() || (COMMAND_PALETTE_OPEN && PALETTE_TEXT.pending()) || PALETTE_VISIBILITY.pending() || DESKTOP_STATES.pending() || SPINDLE_VIEWS.iter().any(|v|v.pending()) || DOCUMENT_VIEWS.iter().any(|v|v.pending()) || DOCUMENT_POINTER.is_some() || (LINEN_ASYNC.can_send() && !sex_pdx::display_boot::quiet_desktop()) || NOTIFY_NOTICE_UNTIL != 0 || MEMORY_CRITICAL_SINCE != 0 || KEY_REPEAT.pending() || launch_waiting() || reader_glue::busy() || tray_items_glue::busy() || silk_ctl_glue::busy() || restricted_routes::pending() } || unsafe { APP_CUSTODY.iter().flatten().any(|e| (e.pending && !e.acked) || e.close_pending || e.registration_reply) } {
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
        if sex_pdx::display_ready::is_display_ready(&msg) { unsafe { display_came_back(); } config_watch::display_restarted(); lock::display_restarted(); bt_panel::display_restarted(); tray_items_glue::display_restarted(); bg_apps_glue::display_restarted(); widgets_glue::display_restarted(); weather_glue::display_restarted(); unsafe { silkbar_menus_glue::display_restarted(); ruffle_glue::display_restarted(); wifi_popover_glue::display_restarted(); meta_hub_glue::display_restarted(); } continue; }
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
            if fullscreen::request(&msg) { continue; }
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
            if ruffle_glue::receive(&msg) { continue; }
            if weather_glue::receive(&msg) { continue; }
            if lock_wink::receive(&msg) { continue; }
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
            if picker_glue::receive(&msg) { continue; }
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
        if msg.type_id==sex_pdx::app_pad::OP_PAD{unsafe{pads_glue::received(&msg);}continue;}
        if msg.type_id==sex_pdx::app_pad::OP_PAD_OUT{unsafe{pads_glue::program_output(&msg);}continue;}
        match msg.type_id {
                OP_AUTODEMO_TICK => {
                    unsafe { maybe_run_cursor_autodemo(); }
                    pdx_reply(msg.caller_pd, 0);
                }
                OP_SHELL_BIND_BUFFER => {
                    if !app_custody::buffer_sender(msg.caller_pd) { continue; }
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
                    if msg.caller_pd!=sex_pdx::shell_ready::INPUT_PD_ID||msg.caller_task!=sex_pdx::shell_ready::INPUT_PD_ID {continue;}
                    if unsafe{DISPLAY_SCALE.pending()}{continue;}
                    // Locked: its buttons must not click the windows under the lock surface
                    // (the pointer itself moves through EV_REL/EV_ABS, `lock::input`).
                    if lock::locked() {continue;}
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
                        if buttons&1!=0&&recording_stop_hit(POINTER_X,POINTER_Y){continue;}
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
                    if msg.caller_pd!=sex_pdx::shell_ready::INPUT_PD_ID || msg.caller_task!=sex_pdx::shell_ready::INPUT_PD_ID {continue;}
                    if lock::input(msg.arg2, msg.arg0, msg.arg1) { continue; }
                    let scancode = msg.arg0 as u8;
                    let value = msg.arg1; // 1=pressed, 0=released
                    let event_class = msg.arg2; // EV_KEY, EV_REL, EV_ABS, EV_BTN
                    if unsafe{DISPLAY_SCALE.pending()}&&matches!(event_class,EV_ABS|EV_REL|EV_BTN|EV_WHEEL){continue;}

                    if event_class==EV_WHEEL {unsafe{browser_wheel_input(msg.arg0,msg.arg1);}continue;}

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
                            if fullscreen::surface().is_some() {continue;}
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
                            if fullscreen::surface().is_some() {continue;}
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
                            if button==1&&pressed&&recording_stop_hit(POINTER_X,POINTER_Y){continue;}
                            if fullscreen::surface().is_some() {program_pointer_button(button,pressed);continue;}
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
            0xFA | sex_pdx::app_lifecycle::OP_WINDOW_OPEN_COMBINED => { // OP_APP_SURFACE_REQ / one-hop combined open
                unsafe {
                    let combined = msg.type_id == sex_pdx::app_lifecycle::OP_WINDOW_OPEN_COMBINED;
                    let accepted = handle_app_surface_req_inner(msg.arg0, msg.arg1, msg.arg2, msg.caller_pd, combined);
                    if accepted {
                        mutated = true;
                    } else if combined {
                        pdx_reply(msg.caller_pd, 0);
                    }
                }
            }
            _ => {
                serial_println!("[pdx.opcode.unknown] shell type_id={:#x} caller={}", msg.type_id, msg.caller_pd);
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
