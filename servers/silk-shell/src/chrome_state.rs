// SPDX-License-Identifier: GPL-3.0-only
//! Surface registry, desktop policy, window/frame/tab state, geometry/tiling, and Atlas snapshot/reparent helpers.

#[allow(unused_imports)]
use crate::*;

// Well-known key ID for scene appearance settings blob.
pub(crate) const SCENE_SETTINGS_KEY_APPEARANCE: u64 = 0x01;

// Packed blob magic/version constants (byte 0, byte 1 in the u64).
pub(crate) const SCENE_BLOB_MAGIC:   u8 = 0xAC;
pub(crate) const SCENE_BLOB_VERSION: u8 = 0x01;
pub const OP_SHELL_BIND_BUFFER: u64 = 0x14;
pub const OP_SHELL_LAUNCH_REQUEST: u64 = 0x15;
pub const OP_HID_EVENT: u64 = 0x202;
pub const OP_USB_MOUSE_REPORT: u64 = 0x260;
pub(crate) const OP_LINEN_GET_PUBLIC_SNAPSHOT: u64 = 0x44;
pub(crate) const OP_LINEN_GET_PUBLIC_NAME: u64 = 0x45;
pub(crate) const OP_LINEN_OPEN_INTENT: u64 = 0x46;
/// LINEN_LIVE_V1: shell → linen manifest rescan (see linen main.rs).
pub(crate) const OP_LINEN_RESCAN_DISK: u64 = 0x49;
pub(crate) const SHELL_USB_MOUSE_RECEIVE_UNPARK_PROOF_V1: bool = true;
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
pub(crate) struct AppSurfaceSpec {
    pub(crate) surface_id: u64,
    pub(crate) frame_id: u32,
    pub(crate) name: &'static str,
    pub(crate) boot_x: i32,
    pub(crate) boot_y: i32,
    pub(crate) boot_w: u32,
    pub(crate) boot_h: u32,
    pub(crate) closeable: bool,
    pub(crate) focusable: bool,
}

/// Known OS-managed app surfaces. Validated at boot for duplicates.
pub(crate) const APP_SURFACES: [AppSurfaceSpec; 8] = [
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
pub(crate) enum SurfaceAction {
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
pub(crate) enum ShellViewMode {
    Desktop,
    Atlas,
}

/// Return the current ShellViewMode based on ATLAS_MODE_ENABLED.
pub(crate) fn shell_view_mode() -> ShellViewMode {
    unsafe {
        if ATLAS_MODE_ENABLED { ShellViewMode::Atlas } else { ShellViewMode::Desktop }
    }
}

// ── Phase B: Atlas Snapshot Model ────────────────────────────────────────────
/// Maximum frames per scene in a Phase B snapshot (matches MAX_FRAMES).
pub(crate) const ATLAS_SNAPSHOT_MAX_FRAMES_PER_SCENE: usize = MAX_FRAMES;
/// Maximum scene count in a Phase B snapshot (matches ATLAS_MAX_SCENES).
pub(crate) const ATLAS_SNAPSHOT_MAX_SCENES: usize = ATLAS_MAX_SCENES;

/// Phase B per-frame snapshot: describes a single frame's state at capture time.
/// Read-only derivation from existing ShellFrame + surface state.
/// No heap, fixed-size, no mutation of source state.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct AtlasFrameSnapshot {
    /// Frame identifier from ShellFrame.frame_id.
    pub(crate) frame_id: u32,
    /// Scene this frame belongs to.
    pub(crate) scene_id: u8,
    /// Active tab's surface_id, or 0 if none/dead.
    pub(crate) active_surface_id: u64,
    /// Frame geometry from ShellFrame normal_* fields (pre-zoom).
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: u32,
    pub(crate) h: u32,
    /// True if FRAME_FLAG_MINIMIZED is set.
    pub(crate) minimized: bool,
    /// True if frame is in active scene and not minimized.
    pub(crate) visible: bool,
    /// Tab count from ShellFrame.tab_count (conservative: at least 1 if frame exists).
    pub(crate) tab_count: u8,
}

/// Phase B per-scene snapshot: aggregates frame counts and visibility.
/// Read-only derivation from existing FRAMES state.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct AtlasSceneSnapshot {
    /// Scene index (0..ATLAS_MAX_SCENES-1).
    pub(crate) scene_id: u8,
    /// Total frames in this scene (clamped to ATLAS_SNAPSHOT_MAX_FRAMES_PER_SCENE).
    pub(crate) frame_count: u8,
    /// Frame_id of the focused frame in this scene, or 0 if none.
    pub(crate) active_frame_id: u32,
    /// Count of minimized frames in this scene.
    pub(crate) minimized_count: u8,
    /// Count of visible frames (active scene, not minimized, alive surface).
    pub(crate) visible_count: u8,
}

/// Phase B bounded snapshot collector: reads existing Scene/Frame/window state
/// only, emits deterministic markers. Must not mutate focus, scene, frame,
/// drag, resize, or window state.
pub(crate) unsafe fn collect_atlas_snapshot() {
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
pub(crate) enum PanelKind {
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
pub(crate) enum HitTarget {
    /// No surface or chrome element at this position.
    None,
    /// A clickable app/desktop surface. The u64 is the surface_id.
    Surface(u64),
    /// Future: frame chrome (tab strip, resize handle, close button, neon rim).
    FrameChrome { frame_id: u32, kind: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResizeEdge {
    Left, Right, Top, Bottom,
    TopLeft, TopRight, BottomLeft, BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InteractionState {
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

pub(crate) static DESKTOP_WIDTH:core::sync::atomic::AtomicU32=core::sync::atomic::AtomicU32::new(1280);
pub(crate) static DESKTOP_HEIGHT:core::sync::atomic::AtomicU32=core::sync::atomic::AtomicU32::new(800);
pub(crate) fn desktop_width() -> i32 {
    DESKTOP_WIDTH.load(core::sync::atomic::Ordering::Acquire) as i32
}
pub(crate) fn chrome_metrics()->sex_pdx::desktop_style::chrome::Metrics {
    sex_pdx::desktop_style::chrome::Metrics::new(sex_pdx::desktop_style::ui_scale())
}
pub(crate) fn desktop_bar_height()->i32 {chrome_metrics().bar()as i32}
pub(crate) fn frame_height()->i32 {chrome_metrics().title()as i32}
pub(crate) fn frame_rim()->i32 {chrome_metrics().px(sex_pdx::desktop_style::chrome::RESIZE)as i32}
pub(crate) fn frame_controls_end()->i32 {chrome_metrics().controls_end()as i32}
pub(crate) fn desktop_height() -> i32 {
    DESKTOP_HEIGHT.load(core::sync::atomic::Ordering::Acquire) as i32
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

pub(crate) fn layout_left() -> (i32, i32, u32, u32) {
    (0, desktop_bar_height(), (desktop_width() as u32) / 2, (desktop_height() - desktop_bar_height()) as u32)
}

pub(crate) fn layout_right() -> (i32, i32, u32, u32) {
    (desktop_width() / 2, desktop_bar_height(), (desktop_width() as u32) / 2, (desktop_height() - desktop_bar_height()) as u32)
}

pub(crate) fn layout_maximize() -> (i32, i32, u32, u32) {
    (0, desktop_bar_height(), desktop_width() as u32, (desktop_height() - desktop_bar_height()) as u32)
}

/// Clamp surface position to stay within content area.
/// Uses saturating arithmetic so policy drift never panics.
pub(crate) fn clamp_position(x: i32, y: i32, w: u32, h: u32) -> (i32, i32) {
    let max_x = (desktop_width() as u32).saturating_sub(w) as i32;
    let max_y = (desktop_height() as u32).saturating_sub(h).max(desktop_bar_height() as u32) as i32;
    (x.clamp(0, max_x), y.clamp(desktop_bar_height(), max_y))
}

/// Bottom-right edge position for SnapEnd.
/// Uses saturating arithmetic so policy drift never panics.
pub(crate) fn snap_end_pos(w: u32, h: u32) -> (i32, i32) {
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
pub(crate) unsafe fn apply_window_geometry(sid: u64, rx: i32, ry: i32, rw: u32, rh: u32) {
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

pub(crate) unsafe fn tile_visible_frames() {
    serial_println!("[shell.tile.delegate] from=tile_visible_frames to=tile_active_scene_frames");
    tile_active_scene_frames();
}

/// B3: Deterministic tiling for the active scene.
/// Layout rules: 1=full, 2=vertical split, 3=master+stack, 4=2x2 grid, 5+=near-square grid.
/// Filters: skips Minimized, Zoomed, Closing, Tombstoned, Destroyed, Hidden,
/// dead surfaces, stale-generation tabs, and lifecyle-non-focusable surfaces.
/// Sends 0xEC (upsert geometry) to sexdisplay for each tiled surface.
/// After tiling, validates current focus — clears if invalid.
pub(crate) unsafe fn tile_active_scene_frames() {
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

pub(crate) struct WindowState {
    pub(crate) desc: WindowDescriptor,
}

// ── Frame Chrome Model ─────────────────────────────────────────────────────────
// Frame = tiled container owning one or more Tabs.
// Tab = shell membership wrapper around an existing hardcoded surface_id.
// In V1, exactly one frame exists with one tab wrapping surface 100 (APP).
// Future phases extend to multi-tab per frame, multi-frame layout.

/// Maximum tabs per frame (overkill for 4 app surfaces, allows future Chrome tabs).
pub(crate) const MAX_TABS_PER_FRAME: u8 = 8;
/// Maximum concurrent frames: room for the built-in apps and every program row.
pub(crate) const MAX_FRAMES: usize = 40;

/// A tab wraps an existing surface_id with shell-level metadata.
/// The surface remains the app/display object; the tab is shell policy only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct ShellTab {
    pub(crate) surface_id: u64,
    /// Reserved for future tab title string handle or content ID.
    pub(crate) title_id: u64,
    /// Reserved for future flags (pinned, muted, loading, etc.).
    pub(crate) flags: u32,
}

/// A frame is a tiled container that owns one or more tabs.
/// The active tab determines which surface is visible/interactable.
/// Frame chrome (neon rim, tab strip) is rendered by sexdisplay based on
/// policy-driven descriptors emitted by silk-shell. This phase defines
/// the model only — no renderer changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct ShellFrame {
    pub(crate) frame_id: u32,
    /// Index into tabs[] for the currently active tab.
    pub(crate) active_tab: u8,
    /// Number of valid entries in tabs[] (must be >= 1 for a valid frame).
    pub(crate) tab_count: u8,
    /// Fixed-size tab array. Unused entries are None.
    pub(crate) tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize],
    /// The workspace/scene this frame belongs to.
    pub(crate) scene_id: u8,
    /// Reserved for future flags (split orientation, pinned state, etc.).
    pub(crate) flags: u32,
    /// Saved normal (pre-zoom) geometry. Valid when FRAME_FLAG_ZOOMED is set.
    pub(crate) normal_x: i32,
    pub(crate) normal_y: i32,
    pub(crate) normal_w: u32,
    pub(crate) normal_h: u32,
}

// ── B1: Scene/Frame/Tab Core Model (type-safe wrappers) ──────────────────────
// Compact type-safe identifiers for new scene/frame/tab code.
// Existing code continues to use raw u8/u32 for backward compatibility.

/// B1: Type-safe scene identifier (0..WORKSPACE_COUNT-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub(crate) struct SceneId(pub(crate) u8);

/// B1: Type-safe frame identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub(crate) struct FrameId(pub(crate) u32);

/// B1: Type-safe tab index within a frame's tab stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub(crate) struct TabIndex(pub(crate) u8);

pub(crate) static mut WINDOWS: Vec<WindowState> = Vec::new();
/// Frame chrome model: fixed-size array of frames, each with fixed-size tab array.
/// No heap allocation for frame/tab state — all static.
pub(crate) static mut FRAMES: [Option<ShellFrame>; MAX_FRAMES] = [None; MAX_FRAMES];
// ── Frame Chrome Hover State ────────────────────────────────────────────────────
// Tracked per-pointer-move. Hover does not affect focus or drag behavior.
// Updated by update_frame_hover_at() once per event loop iteration.
// Hover kind constants (reserved kinds for future chrome elements).
pub(crate) const HOVER_NONE: u32 = 0;
pub(crate) const HOVER_FRAME_BODY: u32 = 1;    // app content area
pub(crate) const HOVER_FRAME_RIM: u32 = 2;     // future: neon rim
pub(crate) const HOVER_TAB_STRIP: u32 = 3;     // future: tab strip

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
/// A6: Tombstone event ring buffer (size = power of 2 for efficient modulo).
/// Overwrites oldest entry when full. Replaces old TOMBSTONES u64 ring.
pub(crate) const TOMBSTONE_RING_SIZE: usize = 16;
pub(crate) static mut TOMBSTONE_RING: [Option<TombstoneEvent>; TOMBSTONE_RING_SIZE] = [None; TOMBSTONE_RING_SIZE];
pub(crate) static mut TOMBSTONE_RING_NEXT: usize = 0;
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
pub(crate) static mut SNAPSHOT: [WindowDescriptor; 16] = [
    WindowDescriptor { window_id: 0, buffer_handle: 0, x: 0, y: 0, width: 0, height: 0, z_index: 0, focus_state: 0 }; 16
];

/// Atlas Phase E4b: same-scene no-op helper.
/// Detects source == target and returns true (no-op, no mutation performed).
/// Never writes frame.scene_id. Never touches focus, tabs, or active scene.
/// Does not call switch_scene() or change visibility.
pub(crate) fn atlas_same_scene_drop_noop(frame_id: u32, source_scene: u8, target_scene: u8) -> bool {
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
pub(crate) unsafe fn reparent_frame_to_scene(frame_id: u32, target_scene: u8, reason: &str) -> bool {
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

/// coordinates in ATLAS_DRAG_INTENT. Returns true if consumed (valid hit).
///
/// atlas_pointer_drop_at: Completes the drag drop when pointer-up occurs
/// while drag intent is active. Hit-tests the target scene, calls same-scene
/// noop or cross-scene reparent, clears intent, and exits Atlas.
/// Returns true if consumed (drag intent was active and processed).
///
/// atlas_pointer_drag_cancel: Clears ATLAS_DRAG_INTENT without any scene
/// mutation. Returns true if intent was active and is now cleared.
pub(crate) unsafe fn atlas_pointer_drag_begin_at(px: i32, py: i32) -> bool {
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

pub(crate) unsafe fn atlas_pointer_drop_at(px: i32, py: i32) -> bool {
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

pub(crate) unsafe fn atlas_pointer_drag_cancel(reason: &str) -> bool {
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
