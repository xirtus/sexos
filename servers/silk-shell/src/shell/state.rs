// SPDX-License-Identifier: GPL-3.0-only
//! State more than one Shell area reads or writes.
use crate::*;

pub(crate) static mut DESKTOP_RECORDING:desktop_recording::Controller=desktop_recording::Controller::new();

// Kernel-catalog app ownership; retained after exit to fence queued messages.
pub(crate) static mut APP_CUSTODY: [Option<app_custody::Entry>; sex_pdx::app_lifecycle::SLOTS.len()] = [None; sex_pdx::app_lifecycle::SLOTS.len()];
pub(crate) static mut CLIPBOARD: clipboard::Broker = clipboard::Broker::new();
pub(crate) static mut APP_INPUT: app_input::Queue = app_input::Queue::new();
pub(crate) static mut CLIPBOARD_INTAKE:app_input::Intake=app_input::Intake::new();
pub(crate) static mut APP_MODIFIERS: sex_pdx::app_key::Modifiers = sex_pdx::app_key::Modifiers::new();
// Held keys repeat at Shell's rate, for PS/2 and USB alike (key_repeat.rs).
pub(crate) static mut KEY_REPEAT: key_repeat::Repeat = key_repeat::Repeat::new();

/// Settings option: Caps Lock is another Ctrl key (off by default).
pub(crate) static mut CAPS_AS_CTRL: bool = false;
pub(crate) static mut KEYBOARD_CURSOR_DEBUG_BEGUN: bool = false;
pub(crate) static mut KEYBOARD_CURSOR_DEBUG_DONE: bool = false;
pub(crate) static mut KEYBOARD_CURSOR_MOVE_BUDGET: u32 = 64;
pub(crate) static mut DRAG_CAPTURE_MOVE_SEEN: bool = false;
pub(crate) static mut INPUT_NEGATIVE_UNKNOWN_CLASS_SEEN: bool = false;
pub(crate) static mut INPUT_NEGATIVE_BAD_BUTTON_SEEN: bool = false;
pub(crate) static mut INPUT_NEGATIVE_BUTTON_UP_NO_CAPTURE_SEEN: bool = false;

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
pub(crate) static mut COMMAND_PALETTE_DAILY_PROOF_ACTIVE: bool = false;

/// In-memory Linen object table. No heap, no filesystem, no storage.
/// Indexed linearly; searched by object_id on access.
pub(crate) static mut LINEN_OBJECTS: [Option<LinenObject>; LINEN_MAX_OBJECTS] = [None; LINEN_MAX_OBJECTS];

/// Shell-local selection state for Linen objects.
/// 0 = unset (repaired to first valid on first access via linen_selected_object_id()).
/// Only meaningful when Linen surface is focused (FOCUSED_SURFACE_ID == SURFACE_ID_LINEN).
pub(crate) static mut SELECTED_LINEN_OBJECT_ID: u64 = 0;
/// Linen object detail panel open flag (non-blocking, local metadata only).
pub(crate) static mut LINEN_OBJECT_DETAIL_OPEN: bool = false;

/// Set to true after the first successful remote snapshot fetch from Linen PD.
/// Prevents re-fetch on every paint; fetch is one-shot per boot.
pub(crate) static mut LINEN_REMOTE_FETCHED: bool = false;
/// LINEN_DISK_OBJECTS_V1: true once a snapshot returned real session
/// entries (not the seed fallback); gates the per-paint re-fetch.
pub(crate) static mut LINEN_REMOTE_REAL: bool = false;
pub(crate) static mut LINEN_UI_SELECTED: u8 = 0;
/// Linen surface height sized to fit all visual row rects without clipping.
/// = HEADER_H + ACCENT_BARS * (ROW_H + ROW_GAP) + 10px margin = 28 + 5*26 + 10 = 168.
const LINEN_SURFACE_VISUAL_H: u32 =
    LINEN_LIST_HEADER_H + LINEN_LIST_ACCENT_BARS as u32 * (LINEN_LIST_ROW_H + LINEN_LIST_ROW_GAP) + 10;

pub(crate) static mut DOCUMENT_VIEWS:[sex_pdx::document_view::Delivery;app_catalog::DOCUMENT_COUNT]=[const{sex_pdx::document_view::Delivery::new()};app_catalog::DOCUMENT_COUNT];
pub(crate) static mut DOCUMENT_POINTER_SEQUENCE:u64=0;
pub(crate) static mut DOCUMENT_POINTER:Option<(u64,u32,u8,u64)>=None;
pub(crate) static mut SPINDLE_VIEWS:[sex_pdx::spindle_view::Delivery;app_catalog::SPINDLE_COUNT]=[const{sex_pdx::spindle_view::Delivery::new()};app_catalog::SPINDLE_COUNT];
pub(crate) static mut DISPLAY_SCALE:sex_pdx::desktop_style::chrome::ScaleClient=sex_pdx::desktop_style::chrome::ScaleClient::new();
pub(crate) static mut DISPLAY_FOCUS: linen_text_delivery::FocusDelivery = linen_text_delivery::FocusDelivery::new();
pub(crate) static mut LAST_DISPLAY_FOCUS_RESULT:Option<(u64,u64)>=None;
pub(crate) static mut LAUNCHER_FOCUS:Option<LauncherFocus>=None;
pub(crate) static mut DESKTOP_STATES: linen_text_delivery::DesktopStates = linen_text_delivery::DesktopStates::new();

/// Apps this Shell took over after a restart (by custody index).
pub(crate) static mut ADOPTED: [bool; sex_pdx::app_lifecycle::SLOTS.len()] = [false; sex_pdx::app_lifecycle::SLOTS.len()];
pub(crate) static mut PALETTE_TEXT: linen_text_delivery::Outbox = linen_text_delivery::Outbox::atomic(SURFACE_ID_COMMAND_PALETTE);
pub(crate) static mut PALETTE_VISIBILITY: linen_text_delivery::LatestOperation = linen_text_delivery::LatestOperation::new();

pub(crate) static mut LINEN_ASYNC: linen_async::Snapshot = linen_async::Snapshot::new();
pub(crate) static mut WORKSPACE_REFRESH_PENDING:[bool;sex_pdx::app_lifecycle::SLOTS.len()]=[false;sex_pdx::app_lifecycle::SLOTS.len()];

/// In-memory Quil buffer table. No heap, no filesystem, no storage.
/// Indexed linearly; searched by buffer_id on access.
pub(crate) static mut QUIL_BUFFERS: [Option<QuilBuffer>; QUIL_MAX_BUFFERS] = [None; QUIL_MAX_BUFFERS];

pub(crate) static mut COLLAR_GRANTS: [Option<CollarGrant>; COLLAR_GRANT_CAP] = [None; COLLAR_GRANT_CAP];
pub(crate) static mut COLLAR_SELECTED_GRANT_IDX: u8 = 0;
pub(crate) static mut COLLAR_OVERLAY_ENABLED: bool = false;

/// Global event sequence counter (incremented per written event).
pub(crate) static mut BELL_EVENT_SEQUENCE: u64 = 0;

/// Lifecycle metadata for all tracked surfaces.
/// Indexed linearly; searched by surface_id on access.
/// Preserves existing hardcoded SurfaceIds — no dynamic allocation.
pub(crate) static mut LIFECYCLE_TABLE: [Option<(u64, SurfaceLifecycle)>; LIFECYCLE_MAX_SURFACES] = [None; LIFECYCLE_MAX_SURFACES];

pub(crate) static mut SCENE_APPEARANCE_STATE: SceneAppearanceState = DEFAULT_SCENE_APPEARANCE;

pub(crate) static mut ACTIVE_TINT_IDX: u8 = 0;

/// Set when a GET is in flight at boot. Guards against misinterpreting
/// a PUT ack (0x00 or 0x02) as a GET result. Cleared when reply arrives.
pub(crate) static mut SEXSTORE_LOAD_PENDING: bool = false;

pub(crate) static DESKTOP_WIDTH:core::sync::atomic::AtomicU32=core::sync::atomic::AtomicU32::new(1280);
pub(crate) static DESKTOP_HEIGHT:core::sync::atomic::AtomicU32=core::sync::atomic::AtomicU32::new(800);

pub(crate) static mut WINDOWS: Vec<WindowState> = Vec::new();
/// Frame chrome model: fixed-size array of frames, each with fixed-size tab array.
/// No heap allocation for frame/tab state — all static.
pub(crate) static mut FRAMES: [Option<ShellFrame>; MAX_FRAMES] = [None; MAX_FRAMES];

// ── Selected Window Option Bits ────────────────────────────────────────────
// Imported from silkbar-model: OPTION_CLOSE, OPTION_ZOOM, OPTION_MINIMIZE, OPTION_MOVE.
pub(crate) static mut HOVERED_FRAME_ID: u32 = 0;
pub(crate) static mut HOVER_KIND: u32 = HOVER_NONE;
pub(crate) static mut HOVERED_FRAME_LIGHT: u32 = FRAME_LIGHT_NONE;
pub(crate) static mut FOCUS_ID: u64 = 0;
pub(crate) static mut FOCUSED_SURFACE_ID: u64 = SURFACE_ID_QUIL;
/// Active workspace/scene index (0..WORKSPACE_COUNT-1).
pub(crate) static mut ACTIVE_SCENE_IDX: u8 = 0;
/// Atlas snapshot: derived overview of all Scenes.
/// Updated by atlas_capture_snapshot() after scene switch or layout change.
pub(crate) static mut ATLAS_SNAPSHOT: AtlasSnapshot = AtlasSnapshot {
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
pub(crate) static mut SCENES: [Scene; ATLAS_MAX_SCENES] = [Scene {
    flags: SCENE_FLAG_EMPTY,
    label: [0u8; ATLAS_LABEL_LEN],
    accent: 0,
    pinned: false,
}; ATLAS_MAX_SCENES];

/// Atlas mode enabled: when true, the shell is in overview mode (no rendering yet in V1).
/// Toggled by F10 (ToggleAtlas). State-only — no visual behavior changes in V1.
pub(crate) static mut ATLAS_MODE_ENABLED: bool = false;
/// Index of the currently selected scene in Atlas mode (0..4).
/// Reset to active_scene_id when entering Atlas. Updated by arrow key navigation.
pub(crate) static mut ATLAS_SELECTED_SCENE: u8 = 0;
pub(crate) static mut TOMBSTONE_RING: [Option<TombstoneEvent>; TOMBSTONE_RING_SIZE] = [None; TOMBSTONE_RING_SIZE];
pub(crate) static mut SURFACE_100_ALIVE: bool = false;
pub(crate) static mut SURFACE_101_ALIVE: bool = false;
pub(crate) static mut SURFACE_101_X: i32 = 180;
pub(crate) static mut SURFACE_101_Y: i32 = 160;
pub(crate) static mut SURFACE_100_W: u32 = 800;
pub(crate) static mut SURFACE_100_H: u32 = 500;
pub(crate) static mut SURFACE_101_W: u32 = 500;
pub(crate) static mut SURFACE_101_H: u32 = 300;
pub(crate) static mut SURFACE_102_ALIVE: bool = false;
pub(crate) static mut SURFACE_102_X: i32 = 50;
pub(crate) static mut SURFACE_102_Y: i32 = 60;
pub(crate) static mut SURFACE_102_W: u32 = 350;
pub(crate) static mut SURFACE_102_H: u32 = 150;
pub(crate) static mut SURFACE_103_ALIVE: bool = false;
pub(crate) static mut SURFACE_103_X: i32 = 900;
pub(crate) static mut SURFACE_103_Y: i32 = 560;
pub(crate) static mut SURFACE_103_W: u32 = 300;
pub(crate) static mut SURFACE_103_H: u32 = 120;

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
pub(crate) static mut POINTER_USB_STATE_INIT: bool = false;

/// ABS tablet trust gate: set true when first valid (non-zero) ABS
/// report arrives.  Rejects tablet init reports that send x=0,y=0
/// before the device has valid position data.
pub(crate) static mut ABS_SEEN_VALID: bool = false;
pub(crate) static mut INPUT_TRACE_DRAG_MOVES: u32 = 0;
pub(crate) static mut INTERACTION: InteractionState = InteractionState::Idle;
pub(crate) static mut CURSOR_SEND_PENDING: bool = false;

pub(crate) static mut DESKTOP_KEYS:desktop_keys::Keys=desktop_keys::Keys::new();

/// The key edge being handled came from the numpad (sexinput sets arg0 bit 8).
pub(crate) static mut KEY_KEYPAD:bool=false;
/// Keys held down in a program: the physical code, the key word its press delivered
/// (the release repeats it) and where it went. A modifier is noted with no press.
pub(crate) static mut PROGRAM_HELD:[Option<(u8,sex_pdx::app_key::Key,sex_pdx::clipboard::Participant)>;8]=[None;8];
pub(crate) static mut CLIP_TOUCH:Option<(sex_pdx::clipboard::Subject,u64)>=None;
pub(crate) static mut WM_ORDER: wm::Order<MAX_FRAMES> = wm::Order::new();
pub(crate) static mut WM_SCENE_FOCUS: [u64; ATLAS_MAX_SCENES] = [0; ATLAS_MAX_SCENES];

// ── Alt+Tab window switcher (KDE/GNOME style) ──────────────────────────────
// Order and stepping live in sex_pdx::window_switcher (host-tested); Display
// draws the cards with live thumbnails. Focus follows the selection while Alt
// is held, so the chosen window is already raised when Alt is let go.
pub(crate) static mut SWITCHER_RECENT: sex_pdx::window_switcher::Recent<MAX_FRAMES> = sex_pdx::window_switcher::Recent::new();
pub(crate) static mut SWITCHER: sex_pdx::window_switcher::Session = sex_pdx::window_switcher::Session::new();

// ── Window overview (Super+W): every window of the workspace as a live
// thumbnail in a grid (GNOME Activities, KDE Present Windows). Arrows, Tab or
// the pointer pick; Enter or a click goes there; Escape or Super+W closes.
pub(crate) static mut OVERVIEW: sex_pdx::window_switcher::Session = sex_pdx::window_switcher::Session::new();

// ── Screen sharing (sex_pdx::screen_share, a page's getDisplayMedia) ─────
// A program asks right after the person used it; the overview opens as the picker,
// with Display's hint pill and "Entire screen" button over it. Only the person picks.
// Display then copies what was picked into the read-only bank and rings it in red,
// with a "Stop sharing" pill that only the Shell answers.
pub(crate) static mut SHARE: sex_pdx::screen_share::Custody<sex_pdx::clipboard::Participant> = sex_pdx::screen_share::Custody::new();

// ── Screenshot UI (Print): drag a region, click a window, Enter for the whole
// screen, Escape to cancel; Shift+Print takes the whole screen at once. The
// selection lives in sex_pdx::screenshot (host-tested); Display draws it and
// the first Spindle terminal, which holds the capture grant, saves the PNG.
pub(crate) static mut SCREENSHOT: sex_pdx::screenshot::Selector = sex_pdx::screenshot::Selector::new();
pub(crate) static mut TRAY_VIEW: sex_pdx::tray::View = sex_pdx::tray::View { menu: sex_pdx::tray::Menu::None, month_offset: 0 };

/// The sound panel in the notifications window: Bell's volumes, asked afresh.
pub(crate) static mut SOUND_PANEL:media_keys::SoundPanel=media_keys::SoundPanel::new();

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

/// Switch active scene to a specific index. Safe: clamps to WORKSPACE_COUNT-1.
/// Calls sync_scene_visibility(), clears focus/drag/hover, re-tiles visible frames.
/// Window animations (Super+Shift+A toggles); Display runs them.
pub(crate) static mut MOTION_ON: bool = true;

/// Currently selected visible row index in the Mesh fact list.
/// 0 = newest fact row. Repaired during render if ring shrinks.
pub(crate) static mut MESH_SELECTED_ROW: u8 = 0;

/// Currently selected visible row index in the Bell event list.
/// 0 = newest event row. Repaired during render if ring shrinks.
pub(crate) static mut BELL_SELECTED_ROW: u8 = 0;
pub(crate) static mut BELL_DETAIL_OPEN: bool = false;

// ── Spindle vi-mode state (bounded, no heap) ──────────────────────────────
pub(crate) static mut SPINDLE_VI_NORMAL: bool = false;
pub(crate) static mut SPINDLE_VI_CUR: usize = 0;
pub(crate) static mut SPINDLE_VI_PENDING_D: bool = false;

/// Ctrl key held (tracked for Spiderweb chord activation).
pub(crate) static mut SPINDLE_CTRL_DOWN: bool = false;
pub(crate) static mut SPIDERWEB_OPEN: bool = false;

/// YarnSession — bounded input/output/state for the Spindle terminal.
/// No heap, no strings, no POSIX/PTY/TTY.
pub(crate) struct YarnSession {
    pub(crate) cmd_buf: [u8; YARN_CMD_BUF_CAP],
    pub(crate) cmd_len: usize,
    pub(crate) output_lines: [[u8; YARN_OUTPUT_LINE_CAP]; YARN_OUTPUT_LINES],
    pub(crate) output_count: usize,
    pub(crate) history: [[u8; YARN_CMD_BUF_CAP]; YARN_HISTORY_CAP],
    pub(crate) history_count: usize,
    pub(crate) history_pos: i64,
    // ── Bounded scrollback ring ──
    pub(crate) sb_ring: [[u8; SPINDLE_SB_LINE_CAP]; SPINDLE_SB_LINES],
    pub(crate) sb_write: usize,
    pub(crate) sb_total: u32,
    pub(crate) sb_offset: u32,
}

pub(crate) static mut YARN: YarnSession = YarnSession {
    cmd_buf: [0u8; YARN_CMD_BUF_CAP],
    cmd_len: 0,
    output_lines: [[0u8; YARN_OUTPUT_LINE_CAP]; YARN_OUTPUT_LINES],
    output_count: 0,
    history: [[0u8; YARN_CMD_BUF_CAP]; YARN_HISTORY_CAP],
    history_count: 0,
    history_pos: -1,
    sb_ring: [[0u8; SPINDLE_SB_LINE_CAP]; SPINDLE_SB_LINES],
    sb_write: 0,
    sb_total: 0,
    sb_offset: 0,
};

/// Index of the currently active session (0 or 1).
pub(crate) static mut SPINDLE_ACTIVE_SESSION: usize = 0;

/// Whether the command palette overlay is currently open.
pub(crate) static mut COMMAND_PALETTE_OPEN: bool = false;
/// Index into COMMAND_LIST of the currently selected command.
pub(crate) static mut COMMAND_PALETTE_SELECTED: u8 = 0;
/// What the user has typed into the open launcher; empty shows every row.
pub(crate) static mut PALETTE_QUERY: launcher_search::Query = launcher_search::Query::new();
pub(crate) static mut NOTIFY_TOTAL: usize = 0;
/// Tick at which the panel notice ends; 0 when none is showing.
pub(crate) static mut NOTIFY_NOTICE_UNTIL: u64 = 0;

// ── Out of memory: when the machine stays critically short, end the program run
// holding the most memory and say so. Services and the built-in apps are never ended;
// programs see the pressure level on every memory call and should trim first. ───────
pub(crate) static mut MEMORY_CRITICAL_SINCE: u64 = 0;
pub(crate) static mut MEMORY_LAST_LOOK: u64 = 0;
pub(crate) static mut PROGRAM_REBIRTH: Option<usize> = None;
pub(crate) static mut PROGRAM_READING: bool = false;
/// Background copies still to start from the file Files last read, and its length.
pub(crate) static mut RECORD_SPAWN_LEFT: u64 = 0;

/// Lid and power button. The Shell holds the power button: a press opens the launcher on
/// the power commands (Shut Down, Restart) instead of turning the machine off at once; a
/// second press the Shell never took still shuts down (the kernel's fallback).
pub(crate) static mut LAPTOP_NEXT_POLL: u64 = 0;
