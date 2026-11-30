// SPDX-License-Identifier: GPL-3.0-only
//! Constants more than one Shell area uses.
use crate::*;

pub const OP_REGISTER_WM: u64 = 0xF5;

// Scene Settings command IDs (arg0 values for OP_SCENE_SETTINGS_CMD).
pub(crate) const CMD_SET_PRESET: u64 = 1;
pub(crate) const CMD_CYCLE_TINT: u64 = 4;
pub(crate) const CMD_TOGGLE_TOP_BAR: u64 = 6;
pub(crate) const CMD_RESET_DEFAULTS: u64 = 8;

/// Collar enforce model synthetic proof gate.
/// Build with SEXOS_COLLAR_ENFORCE_PROOF=1 to enable.
pub(crate) const COLLAR_ENFORCE_PROOF_ENABLED: bool =
    option_env!("SEXOS_COLLAR_ENFORCE_PROOF").is_some();

/// Debug-only keyboard cursor fallback gate.
/// NOT a USB success path. Arrow keys move cursor, Space/Enter = click if pointer ready.
/// Active only when SEXOS_KEYBOARD_CURSOR=1 at build time.
pub(crate) const KEYBOARD_CURSOR_DEBUG_ENABLED: bool =
    option_env!("SEXOS_KEYBOARD_CURSOR").is_some();

/// Shell interaction state contract proof gate.
/// Default OFF. Emits bounded contract markers on existing interaction paths.
pub(crate) const SHELL_INTERACTION_CONTRACT_PROOF_ENABLED: bool =
    option_env!("SEXOS_SHELL_INTERACTION_CONTRACT_PROOF").is_some();
pub(crate) const CLICK_DRAG_PROOF_ENABLED: bool =
    option_env!("SEXOS_CLICK_DRAG_PROOF").is_some()
        || option_env!("SEXOS_SHELL_INTERACTION_CONTRACT_PROOF").is_some();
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

/// AP10: Input route negative tests proof gate.
/// Build with SEXOS_INPUT_NEGATIVE_PROOF=1 to enable.
pub(crate) const INPUT_NEGATIVE_PROOF_ENABLED: bool =
    option_env!("SEXOS_INPUT_NEGATIVE_PROOF").is_some();

/// Visible focus + topbar regression proof gate.
/// Default OFF. Exercises focus/zoom/minimize/restore via existing keyboard action
/// path and emits chrome-size/state diagnostics to prove topbar stays at 28 px.
pub(crate) const VISIBLE_FOCUS_TOPBAR_PROOF_ENABLED: bool =
    option_env!("SEXOS_VISIBLE_FOCUS_TOPBAR_PROOF").is_some();
pub const OP_HID_EVENT: u64 = 0x202;
pub const OP_SURFACE_UPDATE: u64 = 0xEB;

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

/// 0xEE — deactivate surface on sexdisplay (active=false).
/// Sexdisplay does NOT free resources — callers must manage lifecycle.
/// Used for both permanent destroy AND temporary hide; the shell's
/// lifecycle FSM (A3/A6) tracks the semantic difference.
pub const OP_SURFACE_DEACTIVATE: u64 = 0xEE;

// ── J1: Linen Object Table ────────────────────────────────────────────────────
// In-memory, static-only Linen object model. No filesystem, no storage, no PDX.
// See docs/handoff/J1_LINEN_OBJECT_TABLE_V1.md

/// Maximum number of tracked Linen objects.
pub(crate) const LINEN_MAX_OBJECTS: usize = 16;

/// Seed objects for initial Linen workspace. 6 objects covering key kinds.
pub(crate) const LINEN_SEED_OBJECTS: [LinenObject; 6] = [
    LinenObject {
        object_id: 1,
        kind: LinenObjectKind::Project,
        state: LinenObjectState::Loaded,
        parent_id: 0,
        project_id: 1,
        grant_ref: 0,
        linked_surface_id: 0,
        flags: 0,
        display_name: "SexOS Kernel",
        name: [0u8; 24],
        name_len: 0,
        disk_path: 0,
    },
    LinenObject {
        object_id: 2,
        kind: LinenObjectKind::Document,
        state: LinenObjectState::Saved,
        parent_id: 1,
        project_id: 1,
        grant_ref: 0,
        linked_surface_id: 0,
        flags: 0,
        display_name: "Compositor Lifecycle Spec",
        name: [0u8; 24],
        name_len: 0,
        disk_path: 0,
    },
    LinenObject {
        object_id: 3,
        kind: LinenObjectKind::CodeFile,
        state: LinenObjectState::Loaded,
        parent_id: 1,
        project_id: 1,
        grant_ref: 0,
        linked_surface_id: SURFACE_ID_LINEN,
        flags: 0,
        display_name: "Silk Shell main.rs",
        name: [0u8; 24],
        name_len: 0,
        disk_path: 0,
    },
    LinenObject {
        object_id: 4,
        kind: LinenObjectKind::MediaAsset,
        state: LinenObjectState::Saved,
        parent_id: 0,
        project_id: 0,
        grant_ref: 0,
        linked_surface_id: 0,
        flags: 0,
        display_name: "Desktop Screenshot",
        name: [0u8; 24],
        name_len: 0,
        disk_path: 0,
    },
    LinenObject {
        object_id: 5,
        kind: LinenObjectKind::BuildArtifact,
        state: LinenObjectState::Saved,
        parent_id: 1,
        project_id: 1,
        grant_ref: 0,
        linked_surface_id: 0,
        flags: 0,
        display_name: "Current ISO Build",
        name: [0u8; 24],
        name_len: 0,
        disk_path: 0,
    },
    LinenObject {
        object_id: 6,
        kind: LinenObjectKind::Folder,
        state: LinenObjectState::Loaded,
        parent_id: 0,
        project_id: 0,
        grant_ref: 0,
        linked_surface_id: 0,
        flags: 0,
        display_name: "Drafts",
        name: [0u8; 24],
        name_len: 0,
        disk_path: 0,
    },
];

/// Height of each object row in the list, in pixels.
pub(crate) const LINEN_LIST_ROW_H: u32 = 24;
/// Gap between rows.
pub(crate) const LINEN_LIST_ROW_GAP: u32 = 2;

/// Header bar height.
pub(crate) const LINEN_LIST_HEADER_H: u32 = 28;
/// Number of rows with visual accent bars (rect_indices 3-7 within MAX_RECTS=8).
pub(crate) const LINEN_LIST_ACCENT_BARS: u8 = 5;
/// Background color for the Linen list area behind all rows.
pub(crate) const LINEN_LIST_BG_COLOR: u32 = 0x000C1420; // dark slate

// V1 static browser UI — rendered when LINEN_OBJECTS is empty.
pub(crate) const LINEN_UI_ROW_COUNT: usize = 5;

// ── J3: Quil Buffer Table ────────────────────────────────────────────────────
// In-memory, static-only Quil buffer model. No editor, parser, compiler, build.
// See docs/handoff/J3_QUIL_BUFFER_TABLE_V1.md

/// Maximum number of tracked Quil buffers.
pub(crate) const QUIL_MAX_BUFFERS: usize = 16;

pub(crate) const COLLAR_GRANT_CAP: usize = 32;

/// Initial Shell metadata, including legacy descriptors without a mapped
/// display surface. This inventory describes state; it grants no authority.
pub(crate) const BOOT_LIFECYCLE_SURFACES: [(u64, LifecycleState); 17] = [
    (SURFACE_ID_APP, LifecycleState::Allocated),
    (SURFACE_ID_STATIC, LifecycleState::Allocated),
    (SURFACE_ID_TEST3, LifecycleState::Allocated),
    (SURFACE_ID_TEST4, LifecycleState::Allocated),
    (SURFACE_ID_LINEN, LifecycleState::Visible),
    (SURFACE_ID_QUIL, LifecycleState::Visible),
    (SURFACE_ID_MESH, LifecycleState::Visible),
    (SURFACE_ID_COLLAR, LifecycleState::Visible),
    (SURFACE_ID_BELL_PLACEHOLDER, LifecycleState::Visible),
    (SURFACE_ID_SPINDLE, LifecycleState::Visible),
    (SURFACE_ID_CURSOR, LifecycleState::Mapped),
    (SURFACE_ID_LAUNCHER, LifecycleState::Allocated),
    (SURFACE_ID_STATUS, LifecycleState::Allocated),
    (SURFACE_ID_CLOCK, LifecycleState::Allocated),
    (SURFACE_ID_BELL, LifecycleState::Allocated),
    (SURFACE_ID_SCENE_SETTINGS, LifecycleState::Allocated),
    (SURFACE_ID_ATLAS_OVERLAY, LifecycleState::Allocated),
];

/// Complete finite retained-metadata budget, not a simultaneous frame limit.
pub(crate) const LIFECYCLE_MAX_SURFACES: usize = BOOT_LIFECYCLE_SURFACES.len() + native_lifecycle_surface_count();

pub(crate) const DEFAULT_SCENE_APPEARANCE: SceneAppearanceState = SceneAppearanceState {
    preset_idx: 0,
    use_custom_colors: 0,
    chrome_flags: 0,
    accessibility_flags: 0,
    custom_colors: [0u32; 8],
};

pub(crate) struct DesktopPolicy {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) bar_height: i32,
    pub(crate) move_step: i32,
    pub(crate) resize_step: u32,
    pub(crate) min_width: u32,
    pub(crate) min_height: u32,
    pub(crate) boot_rect_100: (i32, i32, u32, u32),
    pub(crate) boot_rect_101: (i32, i32, u32, u32),
    pub(crate) boot_rect_102: (i32, i32, u32, u32),
    pub(crate) boot_rect_103: (i32, i32, u32, u32),
}

pub(crate) const P: DesktopPolicy = DesktopPolicy {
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

// ── Frame Chrome Model ─────────────────────────────────────────────────────────
// Frame = tiled container owning one or more Tabs.
// Tab = shell membership wrapper around an existing hardcoded surface_id.
// In V1, exactly one frame exists with one tab wrapping surface 100 (APP).
// Future phases extend to multi-tab per frame, multi-frame layout.

/// Maximum tabs per frame (overkill for 4 app surfaces, allows future Chrome tabs).
pub(crate) const MAX_TABS_PER_FRAME: u8 = 8;
/// Maximum concurrent frames: room for the built-in apps and every program row.
pub(crate) const MAX_FRAMES: usize = 40;

// ── Frame Chrome Hover State ────────────────────────────────────────────────────
// Tracked per-pointer-move. Hover does not affect focus or drag behavior.
// Updated by update_frame_hover_at() once per event loop iteration.
// Hover kind constants (reserved kinds for future chrome elements).
pub(crate) const HOVER_NONE: u32 = 0;

/// Data-driven chrome template for Silk panels/frames.
/// Centralizes all geometry constants that the shell uses for hit-testing
/// and dispatch. No visual behavior change -- values match current defaults.
/// Future Glass Chrome can read/change template values safely.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct ChromeTemplate {
    /// Neon rim thickness in pixels (all edges).
    pub(crate) rim_px: i32,
    /// Top bar chrome band height in pixels (0 = disabled/minimal mode).
    pub(crate) top_bar_height_px: i32,
    /// Frame light square size in minimal/4px mode.
    pub(crate) light_size_px: i32,
    /// Gap between adjacent frame lights in minimal mode.
    pub(crate) light_gap_px: i32,
    /// Frame light square size in default/top-bar mode.
    pub(crate) top_bar_light_size_px: i32,
    /// Gap between adjacent frame lights in default/top-bar mode.
    pub(crate) top_bar_light_gap_px: i32,
    /// Frame Lights exclusion zone width in top-bar mode.
    pub(crate) top_bar_light_exclusion_px: i32,
    /// Frame Lights exclusion zone width in minimal mode.
    pub(crate) tab_light_exclusion_px: i32,
    /// Minimum tab strip slot width.
    pub(crate) tab_min_width_px: i32,
    /// Tab strip band height in minimal mode.
    pub(crate) tab_strip_px: i32,
    // Scene Settings panel geometry
    pub(crate) settings_panel_x: u32,
    pub(crate) settings_panel_y: u32,
    pub(crate) settings_panel_w: u32,
    pub(crate) settings_panel_h: u32,
    // Scene Settings panel control rects (reserved; all zero in V1)
    pub(crate) control_preset_up: Rect,
    pub(crate) control_preset_down: Rect,
    pub(crate) control_reset: Rect,
    pub(crate) control_close: Rect,
    pub(crate) control_topbar_toggle: Rect,
}

/// Default chrome template matching current hardcoded values.
/// No visual behavior change. Future Glass Chrome can derive from this.
pub(crate) const SILK_CHROME_TEMPLATE_DEFAULT: ChromeTemplate = ChromeTemplate {
    rim_px: 4,
    top_bar_height_px: 28,
    light_size_px: 4,
    light_gap_px: 2,
    top_bar_light_size_px: 10,
    top_bar_light_gap_px: 5,
    top_bar_light_exclusion_px: 50,
    tab_light_exclusion_px: 20,
    tab_min_width_px: 12,
    tab_strip_px: 4,
    settings_panel_x: 870,
    settings_panel_y: 60,
    settings_panel_w: 340,
    settings_panel_h: 280,
    control_preset_up: Rect::new(0, 0, 0, 0),
    control_preset_down: Rect::new(0, 0, 0, 0),
    control_reset: Rect::new(0, 0, 0, 0),
    control_close: Rect::new(0, 0, 0, 0),
    control_topbar_toggle: Rect::new(0, 0, 0, 0),
};

// ── Frame Chrome Hit-Production Constants ──────────────────────────────────
/// Chrome hit-target kind for the 4px neon rim edge band.
pub(crate) const FRAME_CHROME_RIM: u32 = 1;
/// Chrome hit-target kind for a tab strip band (reserved, not produced in V1).
pub(crate) const FRAME_CHROME_TAB_STRIP: u32 = 2;
/// Chrome hit-target kind for a resize edge or corner zone.
pub(crate) const FRAME_CHROME_RESIZE: u32 = 3;

/// Resize hit zone thickness in pixels (same as rim).
/// The rim plus the content inset, so a real mouse can find the edge; text starts
/// inside the inset, so the zone never covers any of it.
pub(crate) const FRAME_RESIZE_ZONE_PX: i32 = sex_pdx::desktop_style::INSET as i32;

/// Height of the tab strip band in pixels (0 = disabled in V1).
pub(crate) const FRAME_TAB_STRIP_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.tab_strip_px;
/// X-width of the Frame Lights exclusion zone in the top rim band.
/// Covers: gap(2) + close(4) + gap(2) + minimize(4) + gap(2) + zoom(4) + gap(2) = 20px.
pub(crate) const FRAME_TAB_LIGHT_EXCLUSION_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.tab_light_exclusion_px;

// ── Frame Light Kind Constants (model only, no actions in V1) ──────────
/// No light hovered / default state.
pub(crate) const FRAME_LIGHT_NONE: u32 = 0;
/// Red close light — close active tab/frame (future action).
pub(crate) const FRAME_LIGHT_CLOSE: u32 = 1;
/// Yellow minimize light — minimize/collapse frame (future action).
pub(crate) const FRAME_LIGHT_MINIMIZE: u32 = 2;
/// Green zoom light — zoom/maximize frame (future action).
pub(crate) const FRAME_LIGHT_ZOOM: u32 = 3;

/// ShellFrame.flags: frame is minimized (hidden via 0xEE, not destroyed).
pub(crate) const FRAME_FLAG_MINIMIZED: u32 = 1 << 0;
/// ShellFrame.flags: frame is zoomed/maximized (fills content area below SilkBar).
pub(crate) const FRAME_FLAG_ZOOMED: u32 = 1 << 1;
/// ShellFrame.flags: frame has top bar chrome band (default mode).
/// When clear (minimal mode), only 4px neon rim is rendered.
pub(crate) const FRAME_FLAG_TOP_BAR: u32 = 1 << 2;
/// Moved by the person: tiling leaves it where it was put, until zoom tiles it again.
pub(crate) const FRAME_FLAG_FLOATING: u32 = 1 << 3;
/// Window closed to SilkBar background while its protection domain continues running.
pub(crate) const FRAME_FLAG_PARKED: u32 = 1 << 5;
pub(crate) const FRAME_HIDDEN_FLAGS: u32 = FRAME_FLAG_MINIMIZED | FRAME_FLAG_PARKED;

// ── Atlas Overview Model ─────────────────────────────────────────────────────
/// Atlas is Silk's shell-owned map of all Scenes.
/// It sits above Scene in the abstraction stack:
///   Silk → Atlas → Scene → Frame → Tab → Surface
/// V1 is data/model only: no rendering, no sexdisplay changes.
/// Future phases add Atlas toggle action, card rendering, scene select, previews.

/// Maximum scenes tracked by Atlas (equals WORKSPACE_COUNT).
pub(crate) const ATLAS_MAX_SCENES: usize = SILKBAR_WORKSPACE_COUNT;
/// Maximum frames tracked per scene descriptor (equals MAX_FRAMES).
pub(crate) const ATLAS_MAX_FRAMES_PER_SCENE: usize = 9;
/// Length of fixed-size scene label byte array (no heap strings).
pub(crate) const ATLAS_LABEL_LEN: usize = 16;

/// SceneDescriptor flags
pub(crate) const SCENE_FLAG_ACTIVE: u8         = 1 << 0;  // this scene is active
pub(crate) const SCENE_FLAG_EMPTY: u8          = 1 << 1;  // scene has no frames
pub(crate) const SCENE_FLAG_HAS_MINIMIZED: u8  = 1 << 3;  // scene has at least one minimized frame
pub(crate) const SCENE_FLAG_HAS_ZOOMED: u8     = 1 << 4;  // scene has at least one zoomed frame

// ── Scene Accent Token Constants ────────────────────────────────────────────
/// Index of the Clear (default, no accent) tint bundle.
pub(crate) const ACCENT_DEFAULT: u8 = 0;

/// Number of valid accent tokens (matches CUSTOM_TINT_BUNDLES count).
pub(crate) const ACCENT_COUNT: u8   = 5;

// ── Atlas Render Constants (card layout, colors) ─────────────────────────────
/// Atlas card width in pixels.
pub(crate) const ATLAS_CARD_W: u32 = 220;
/// Atlas card height in pixels.
pub(crate) const ATLAS_CARD_H: u32 = 150;

/// Atlas accent card colors (ARGB). Maps ACCENT_DEFAULT..ACCENT_GOLD.
/// These are the rim colors from CUSTOM_TINT_BUNDLES, adapted for card fill.
pub(crate) const ATLAS_ACCENT_COLORS: [u32; ACCENT_COUNT as usize] = [
    0x00000000, // 0: Clear (use default card color)
    0x00805020, // 1: Warm — amber/dark copper (from rim 0xD4822A, dimmed for card)
    0x00205080, // 2: Cool — muted icy blue (from rim 0x80C8FF, dimmed for card)
    0x00804050, // 3: Coral — muted pink (from rim 0xFF8090, dimmed for card)
    0x00807000, // 4: Gold — muted gold (from rim 0xDDBB00, dimmed for card)
];

/// A6: Tombstone event ring buffer (size = power of 2 for efficient modulo).
/// Overwrites oldest entry when full. Replaces old TOMBSTONES u64 ring.
pub(crate) const TOMBSTONE_RING_SIZE: usize = 16;

/// Process one HID event (EV_ABS, EV_REL, or EV_BTN) identically to the
/// Normalize QEMU usb-tablet raw ABS coordinate (0..32767) to screen
/// coordinate (0..screen_dim-1).  QEMU tablet uses 16-bit signed range;
/// max observed is 32767.
pub(crate) const TABLET_RAW_MAX: i32 = 32767;

/// The frame Super+S shows and hides.
pub(crate) const FRAME_FLAG_SCRATCH: u32 = 1 << 4;

// ── Scene Shortcut Command Helpers (SCENE_SHORTCUTS_V1) ─────────────────────
// These are deterministic command-level helpers for scene/frame/tab actions,
// callable from key bindings, synthetic input, or existing code paths.
// They use only the existing Scene/Frame/Tab model — no new IPC, no kernel changes.

/// Maximum workspace/scene count (0..WORKSPACE_COUNT-1).
/// Derived from silkbar-model::SILKBAR_WORKSPACE_COUNT.
pub(crate) const WORKSPACE_COUNT: u8 = SILKBAR_WORKSPACE_COUNT as u8;

// ── Linen Surface Control Helpers (LINEN_SURFACE_CONTROL_V1) ──────────────
// Make Linen a first-class shell-managed surface under Scene/Frame/Tab/Tiling.
// Linen frame is created lazily (not at boot) to preserve boot visual.

/// Frame ID reserved for Linen's ShellFrame.
pub(crate) const LINEN_FRAME_ID: u32 = 2;
/// Boot geometry for Linen when first opened (matches Linen's hardcoded 0xEC args).
pub(crate) const LINEN_BOOT_X: i32 = 900;
pub(crate) const LINEN_BOOT_Y: i32 = 500;
pub(crate) const LINEN_BOOT_W: u32 = 300;
pub(crate) const LINEN_BOOT_H: u32 = 150;

// ── Quil Surface Control Helpers ──────────────────────────────────────────
// Quil is a first-class shell-managed app surface matching Linen control pattern.
// Frame is created lazily (not at boot) to preserve boot visual.

/// Frame ID reserved for Quil's ShellFrame.
pub(crate) const QUIL_FRAME_ID: u32 = 3;
/// Boot geometry for Quil when first opened.
pub(crate) const QUIL_BOOT_X: i32 = 100;
pub(crate) const QUIL_BOOT_Y: i32 = 100;
pub(crate) const QUIL_BOOT_W: u32 = 640;
pub(crate) const QUIL_BOOT_H: u32 = 480;

/// Fill color for the Quil visual placeholder surface (dark slate blue-gray).
/// Used via 0xEF opcode to sexdisplay when no real Quil server exists.
pub(crate) const QUIL_PLACEHOLDER_COLOR: u32 = 0x0018202E;

// ── Mesh Surface Control Helpers ──────────────────────────────────────────
// Mesh = diagnostic capability graph placeholder.
// Mirrors Linen/Quil placeholder pattern. No live graph yet.

/// Frame ID reserved for Mesh's ShellFrame.
pub(crate) const MESH_FRAME_ID: u32 = 4;
/// Boot geometry for Mesh when first opened.
pub(crate) const MESH_BOOT_X: i32 = 200;
pub(crate) const MESH_BOOT_Y: i32 = 100;
pub(crate) const MESH_BOOT_W: u32 = 640;
pub(crate) const MESH_BOOT_H: u32 = 480;

/// Fill color for the Mesh visual placeholder surface (amber/diagnostic).
pub(crate) const MESH_PLACEHOLDER_COLOR: u32 = 0x00383010;

// ── Collar Surface Control Helpers ─────────────────────────────────────────
// Collar = authority wallet placeholder.
// Mirrors Linen/Quil/Mesh placeholder pattern. No real grants yet.

/// Frame ID reserved for Collar's ShellFrame.
pub(crate) const COLLAR_FRAME_ID: u32 = 5;
/// Boot geometry for Collar when first opened.
pub(crate) const COLLAR_BOOT_X: i32 = 300;
pub(crate) const COLLAR_BOOT_Y: i32 = 100;
pub(crate) const COLLAR_BOOT_W: u32 = 640;
pub(crate) const COLLAR_BOOT_H: u32 = 480;

// ── Bell Placeholder Surface Control Helpers ──────────────────────────────
// Bell = attention firewall placeholder.
// Mirrors Linen/Quil/Mesh/Collar placeholder pattern. No real notifications yet.

/// Frame ID reserved for Bell's ShellFrame.
pub(crate) const BELL_FRAME_ID: u32 = 6;
/// Boot geometry for Bell when first opened.
pub(crate) const BELL_BOOT_X: i32 = 400;
pub(crate) const BELL_BOOT_Y: i32 = 100;
pub(crate) const BELL_BOOT_W: u32 = 640;
pub(crate) const BELL_BOOT_H: u32 = 480;

// ── K11: Command Palette Stub ────────────────────────────────────────────
// Shell-owned action router. No text input, no fuzzy search, no app manifests.

/// Frame ID reserved for the Command Palette's ShellFrame.
pub(crate) const COMMAND_PALETTE_FRAME_ID: u32 = 7;
/// Boot geometry for Command Palette when first opened.
pub(crate) const COMMAND_PALETTE_BOOT_X: i32 = 400;
pub(crate) const COMMAND_PALETTE_BOOT_Y: i32 = 200;
pub(crate) const COMMAND_PALETTE_BOOT_W: u32 = 480;
pub(crate) const COMMAND_PALETTE_BOOT_H: u32 = 280;

// ── Spindle Terminal Constants ───────────────────────────────────────────────
// Spindle = native SexOS terminal/command console. Shell-local for 0.2.
// Toggle via Scroll Lock (scancode 0x46). No POSIX/PTY/TTY.
pub(crate) const SPINDLE_FRAME_ID: u32 = 9;

/// Frame ID for the disposable test surface 103 used by Atlas/appdeath proofs.
pub(crate) const TEST4_FRAME_ID: u32 = 103;
pub(crate) const SPINDLE_BOOT_X: i32 = 200;
pub(crate) const SPINDLE_BOOT_Y: i32 = 200;
pub(crate) const SPINDLE_BOOT_W: u32 = 500;
pub(crate) const SPINDLE_BOOT_H: u32 = 300;

/// Maximum characters in a single Yarn command line buffer.
pub(crate) const YARN_CMD_BUF_CAP: usize = 256;
/// Maximum output lines tracked in the Yarn session ring.
pub(crate) const YARN_OUTPUT_LINES: usize = 20;
/// Maximum characters per output line (trimmed to fit).
pub(crate) const YARN_OUTPUT_LINE_CAP: usize = 32;
/// Maximum command history entries.
pub(crate) const YARN_HISTORY_CAP: usize = 16;

// ── Scrollback ring (bounded, no heap) ──
/// Max scrollback lines in the ring buffer.
pub(crate) const SPINDLE_SB_LINES: usize = 1024;
/// Max chars per scrollback line.
pub(crate) const SPINDLE_SB_LINE_CAP: usize = 80;

/// Number of concurrent sessions.
pub(crate) const SPINDLE_SESSION_COUNT: usize = 2;

/// Static display info for each command in the palette.
pub(crate) struct CommandDef {
    pub(crate) command: Command,
    pub(crate) name: &'static str,
}

/// Daily-driver commands available in the command palette.
pub(crate) const COMMAND_LIST: [CommandDef; 23] = [
    CommandDef { command: Command::FocusSpindle, name: "Open Spindle" },
    CommandDef { command: Command::FocusQuil, name: "Open Quil" },
    CommandDef { command: Command::FocusLinen, name: "Open Linen" },
    CommandDef { command: Command::FocusAtlas, name: "Open Atlas" },
    CommandDef { command: Command::FocusBell, name: "Open Bell" },
    CommandDef { command: Command::FocusCollar, name: "Open Collar" },
    CommandDef { command: Command::FocusMesh, name: "Open Mesh" },
    CommandDef { command: Command::RestoreMinimized, name: "Restore Minimized" },
    CommandDef { command: Command::ZoomToggle, name: "Zoom Toggle" },
    CommandDef { command: Command::MinimizeFocused, name: "Minimize Focused" },
    CommandDef { command: Command::FocusBrowser, name: "Open Browser" },
    CommandDef { command: Command::FocusProgram, name: "Run Hello" },
    CommandDef { command: Command::ShutDown, name: "Shut Down" },
    CommandDef { command: Command::Restart, name: "Restart" },
    CommandDef { command: Command::BrightnessUp, name: "Brightness Up" },
    CommandDef { command: Command::BrightnessDown, name: "Brightness Down" },
    CommandDef { command: Command::PowerSaver, name: "Power Saver" },
    CommandDef { command: Command::PowerBalanced, name: "Balanced Power" },
    CommandDef { command: Command::PowerPerformance, name: "Performance Power" },
    CommandDef { command: Command::Sleep, name: "Sleep" },
    CommandDef { command: Command::ChargeStandard, name: "Battery Full Charge" },
    CommandDef { command: Command::ChargeAdaptive, name: "Battery Adaptive Charge" },
    CommandDef { command: Command::ChargeLimit, name: "Battery Stop at 80%" },
];

/// BIG_APP_SPRINT_V2: event count + latest entry as real text on the
/// shell-owned Bell surface (sid 204). 3 lines x 20 chars = 60 bytes,
/// uppercase only. Data from the live BELL_EVENTS ring.
// ── Notifications: Bell hands accepted ones over; the panel shows each for a
// few seconds and the Bell window (Super+N) keeps the history. ──────────────
/// Bell's domain, the only sender the Shell takes notifications from.
pub(crate) const NOTIFY_BELL_PD: u32 = 10;
pub(crate) const NOTIFY_HISTORY: usize = 32;
/// How long the panel shows a new notification, in ticks (ms).
pub(crate) const NOTIFY_SHOW_TICKS: u64 = 5_000;

/// The scene a hidden run's frame lives in: never shown, never switched to.
pub(crate) const HIDDEN_SCENE:u8=0xFE;
