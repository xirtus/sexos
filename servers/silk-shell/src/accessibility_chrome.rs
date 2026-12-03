// SPDX-License-Identifier: GPL-3.0-only
//! Chrome template model, accessibility node model, and Atlas visual tokens.

#[allow(unused_imports)]
use crate::*;

// ── Chrome Template Model ─────────────────────────────────────────────────────
/// Simple rectangle for chrome geometry.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct Rect {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: u32,
    pub(crate) h: u32,
}

impl Rect {
    const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Rect { x, y, w, h }
    }

    fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.w as i32
            && py >= self.y && py < self.y + self.h as i32
    }
}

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
/// Thickness of the neon rim edge band in pixels.
pub(crate) const FRAME_RIM_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.rim_px;
/// Resize hit zone thickness in pixels (same as rim).
/// The rim plus the content inset, so a real mouse can find the edge; text starts
/// inside the inset, so the zone never covers any of it.
pub(crate) const FRAME_RESIZE_ZONE_PX: i32 = sex_pdx::desktop_style::INSET as i32;
/// Pixels from left/right screen edge that trigger drag-to-snap.
pub(crate) const SNAP_EDGE_PX: i32 = 24;
/// Pixels below the SilkBar that trigger drag-to-top-snap (zoom).
pub(crate) const SNAP_TOP_PX: i32 = 16;
/// Height of the tab strip band in pixels (0 = disabled in V1).
pub(crate) const FRAME_TAB_STRIP_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.tab_strip_px;
/// X-width of the Frame Lights exclusion zone in the top rim band.
/// Covers: gap(2) + close(4) + gap(2) + minimize(4) + gap(2) + zoom(4) + gap(2) = 20px.
pub(crate) const FRAME_TAB_LIGHT_EXCLUSION_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.tab_light_exclusion_px;
/// Minimum width of a single tab block in the tab strip.
pub(crate) const FRAME_TAB_MIN_WIDTH_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.tab_min_width_px;

// ── Frame Light Kind Constants (model only, no actions in V1) ──────────
/// No light hovered / default state.
pub(crate) const FRAME_LIGHT_NONE: u32 = 0;
/// Red close light — close active tab/frame (future action).
pub(crate) const FRAME_LIGHT_CLOSE: u32 = 1;
/// Yellow minimize light — minimize/collapse frame (future action).
pub(crate) const FRAME_LIGHT_MINIMIZE: u32 = 2;
/// Green zoom light — zoom/maximize frame (future action).
pub(crate) const FRAME_LIGHT_ZOOM: u32 = 3;
/// Fourth title bar button: float / tile (decorations_glue.rs acts on it).
pub(crate) const FRAME_LIGHT_FLOAT: u32 = 4;

/// Width and height of each frame light square in pixels (fits within 4px rim).
pub(crate) const FRAME_LIGHT_SIZE_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.light_size_px;
/// Gap between adjacent frame lights in pixels.
pub(crate) const FRAME_LIGHT_GAP_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.light_gap_px;

// ── Top Bar Geometry Constants (default mode) ─────────────────────────────────
/// Height of the top bar chrome band in default mode (replaces top rim).
/// The 4px neon rim on the top edge is replaced by this taller band.
pub(crate) const FRAME_TOP_BAR_HEIGHT_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.top_bar_height_px;
/// Width and height of each frame light in default mode (larger than minimal mode).
pub(crate) const FRAME_TOP_BAR_LIGHT_SIZE_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.top_bar_light_size_px;
/// Gap between adjacent frame lights in default mode.
pub(crate) const FRAME_TOP_BAR_LIGHT_GAP_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.top_bar_light_gap_px;
/// X-width of the Frame Lights exclusion zone in default mode.
/// Covers: gap(4) + close(8) + gap(4) + minimize(8) + gap(4) + zoom(8) + gap(4) = 40px.
pub(crate) const FRAME_TOP_BAR_LIGHT_EXCLUSION_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.top_bar_light_exclusion_px;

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

// ── D2: Accessibility Node Model ──────────────────────────────────────────
/// Maximum semantic nodes in V1 flat tree. 64 covers ~32 frames+tabs +
/// SilkBar + scenes + Atlas + placeholders.
pub(crate) const MAX_ACCESS_NODES: usize = 64;

/// Semantic role for an access node. Shell chrome only in V1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum AccessRole {
    SilkBar          = 1,
    SceneChip        = 2,
    LauncherButton   = 3,
    StatusChip       = 4,
    ClockDisplay     = 5,
    BellIndicator    = 6,
    Frame            = 7,
    Tab              = 8,
    FrameLightClose  = 9,
    FrameLightMinimize = 10,
    FrameLightZoom   = 11,
    AtlasCard        = 12,
    SettingsPanel    = 13,
    Panel            = 14,
    AppPlaceholder   = 15,
    Desktop          = 16,
}

/// State flags for an access node. u16 bitmask.
pub(crate) type AccessStateFlags = u16;
pub(crate) const ACCESS_FOCUSED:   AccessStateFlags = 1 << 0;
pub(crate) const ACCESS_SELECTED:  AccessStateFlags = 1 << 1;
pub(crate) const ACCESS_VISIBLE:   AccessStateFlags = 1 << 2;
pub(crate) const ACCESS_HIDDEN:    AccessStateFlags = 1 << 3;
pub(crate) const ACCESS_MINIMIZED: AccessStateFlags = 1 << 4;
pub(crate) const ACCESS_ZOOMED:    AccessStateFlags = 1 << 5;
pub(crate) const ACCESS_DISABLED:  AccessStateFlags = 1 << 6;

/// Action flags for an access node. u16 bitmask.
pub(crate) type AccessActionFlags = u16;
pub(crate) const ACT_FOCUS:        AccessActionFlags = 1 << 0;
pub(crate) const ACT_ACTIVATE:     AccessActionFlags = 1 << 1;
pub(crate) const ACT_CLOSE:        AccessActionFlags = 1 << 2;
pub(crate) const ACT_MINIMIZE:     AccessActionFlags = 1 << 3;
pub(crate) const ACT_RESTORE:      AccessActionFlags = 1 << 4;
pub(crate) const ACT_ZOOM:         AccessActionFlags = 1 << 5;
pub(crate) const ACT_UNZOOM:       AccessActionFlags = 1 << 6;
pub(crate) const ACT_SWITCH_SCENE: AccessActionFlags = 1 << 7;
pub(crate) const ACT_CYCLE_ACCENT: AccessActionFlags = 1 << 8;
pub(crate) const ACT_TOGGLE_PIN:   AccessActionFlags = 1 << 9;

/// Target reference: which surface/frame/scene this node maps to.
/// All fields are 0/NONE when not applicable.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct AccessTargetRef {
    pub(crate) surface_id: u64,
    pub(crate) frame_id: u32,
    pub(crate) scene_id: u8,
}

/// A semantic access node. Fixed-size, no heap, no String.
/// Label is [u8; 32] — enough for V1 shell chrome labels.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct AccessNode {
    pub(crate) node_id: u32,
    pub(crate) role: AccessRole,
    pub(crate) state: AccessStateFlags,
    pub(crate) actions: AccessActionFlags,
    pub(crate) target: AccessTargetRef,
    pub(crate) label: [u8; 32],
}

/// Insert a byte-slice label into a fixed [u8; 32] array, null-terminated.
/// Copies at most 31 bytes + null terminator.
pub(crate) fn access_copy_label(dst: &mut [u8; 32], src: &[u8]) {
    let len = src.len().min(31);
    dst[..len].copy_from_slice(&src[..len]);
    dst[len] = 0;
}

/// Returns true if the target surface (if any) is a valid semantic target.
/// Excludes tombstoned/destroyed/dead surfaces. Frame-only surfaces without
/// a surface_id are considered valid (they carry frame-level semantics).
pub(crate) unsafe fn access_node_is_valid_target(target: &AccessTargetRef) -> bool {
    if target.surface_id == 0 && target.frame_id == 0 && target.scene_id == 0xFF {
        return false;
    }
    if target.surface_id != 0 {
        if !surface_is_alive(target.surface_id) || is_tombstoned(target.surface_id) {
            return false;
        }
    }
    if target.frame_id != 0 {
        let frame = FRAMES.iter().flatten().find(|f| f.frame_id == target.frame_id);
        if frame.is_none() {
            return false;
        }
    }
    true
}

/// Emit a scene chip node into the node array at the given index.
/// Returns the next index, or index if out of space.
pub(crate) unsafe fn access_emit_scene_node(nodes: &mut [Option<AccessNode>; MAX_ACCESS_NODES], idx: usize, scene_id: u8) -> usize {
    if idx >= MAX_ACCESS_NODES { return idx; }
    if !validate_scene_id(scene_id) { return idx; }

    let s = &SCENES[scene_id as usize];
    let flags = s.flags;
    let is_active = scene_id == ACTIVE_SCENE_IDX;

    let mut state: AccessStateFlags = 0;
    if is_active { state |= ACCESS_FOCUSED | ACCESS_SELECTED | ACCESS_VISIBLE; }
    if (flags & SCENE_FLAG_EMPTY) != 0 { state |= ACCESS_HIDDEN; }

    let mut actions: AccessActionFlags = 0;
    if !is_active { actions |= ACT_SWITCH_SCENE; }

    let mut label = [0u8; 32];
    // Trim null bytes from the scene label for a clean access label.
    let label_trimmed = core::str::from_utf8(&s.label).map(|s| s.trim_end_matches('\0')).unwrap_or("scene");
    let label_bytes = label_trimmed.as_bytes();
    access_copy_label(&mut label, label_bytes);

    nodes[idx] = Some(AccessNode {
        node_id: 0x1000 | scene_id as u32,
        role: AccessRole::SceneChip,
        state,
        actions,
        target: AccessTargetRef { surface_id: 0, frame_id: 0, scene_id },
        label,
    });

    static mut ACCESS_SCENE_BUDGET: u32 = 8;
    let b = &mut ACCESS_SCENE_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[access.node.scene] id={} role=SceneChip state={:#x} actions={:#x}", scene_id, state, actions); }

    idx + 1
}

/// Emit a frame node (and its tabs + lights) into the node array.
/// Returns the next index, or index if out of space.
pub(crate) unsafe fn access_emit_frame_node(nodes: &mut [Option<AccessNode>; MAX_ACCESS_NODES], idx: usize, frame: &ShellFrame) -> usize {
    if idx >= MAX_ACCESS_NODES { return idx; }

    let fid = frame.frame_id;
    let sid = active_surface_for_frame(fid).unwrap_or(0);
    let minimized = (frame.flags & FRAME_HIDDEN_FLAGS) != 0;
    let zoomed = (frame.flags & FRAME_FLAG_ZOOMED) != 0;
    let in_active_scene = frame.scene_id == ACTIVE_SCENE_IDX;
    let is_focused = sid != 0 && FOCUSED_SURFACE_ID == sid;

    // Skip if surface is dead
    if sid != 0 && (!surface_is_alive(sid) || is_tombstoned(sid)) {
        static mut ACCESS_SKIP_DEAD_BUDGET: u32 = 8;
        let b = &mut ACCESS_SKIP_DEAD_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[access.node.skip_dead] frame={} sid={}", fid, sid); }
        return idx;
    }

    let mut state: AccessStateFlags = 0;
    if is_focused { state |= ACCESS_FOCUSED; }
    if in_active_scene && !minimized { state |= ACCESS_VISIBLE; }
    if !in_active_scene { state |= ACCESS_HIDDEN; }
    if minimized { state |= ACCESS_MINIMIZED; }
    if zoomed { state |= ACCESS_ZOOMED; }

    let mut actions: AccessActionFlags = 0;
    if sid != 0 && in_active_scene && !minimized { actions |= ACT_FOCUS | ACT_ACTIVATE; }
    if sid != 0 && !minimized { actions |= ACT_MINIMIZE | ACT_CLOSE; }
    if minimized && sid != 0 { actions |= ACT_RESTORE; }
    if !zoomed && sid != 0 { actions |= ACT_ZOOM; }
    if zoomed { actions |= ACT_UNZOOM; }

    // Derive label from app spec or fallback to "Frame".
    let mut label = [0u8; 32];
    if let Some(spec) = app_surface_spec_by_frame(fid) {
        access_copy_label(&mut label, spec.name.as_bytes());
    } else {
        access_copy_label(&mut label, b"Frame");
    }

    nodes[idx] = Some(AccessNode {
        node_id: 0x2000 | fid,
        role: AccessRole::Frame,
        state,
        actions,
        target: AccessTargetRef { surface_id: sid, frame_id: fid, scene_id: frame.scene_id },
        label,
    });

    static mut ACCESS_FRAME_BUDGET: u32 = 8;
    let b = &mut ACCESS_FRAME_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[access.node.frame] id={} state={:#x} actions={:#x}", fid, state, actions); }

    idx + 1
}

/// Emit semantic nodes for all shell UI elements.
/// Populates the fixed-size buffer and returns the count of emitted nodes.
pub(crate) unsafe fn access_emit_shell_nodes(nodes: &mut [Option<AccessNode>; MAX_ACCESS_NODES]) -> usize {
    let mut idx = 0;

    // 1. Scene nodes
    for si in 0..ATLAS_MAX_SCENES as u8 {
        idx = access_emit_scene_node(nodes, idx, si);
    }

    // 2. Frame nodes (with implicit tabs + lights)
    for frame_slot in FRAMES.iter() {
        if let Some(ref frame) = frame_slot {
            idx = access_emit_frame_node(nodes, idx, frame);
        }
    }

    // 3. Quil placeholder (alive surfaces only)
    if surface_is_alive(SURFACE_ID_QUIL) && !unsafe { is_tombstoned(SURFACE_ID_QUIL) } {
        if idx < MAX_ACCESS_NODES {
            let mut label = [0u8; 32];
            access_copy_label(&mut label, b"Quil");
            nodes[idx] = Some(AccessNode {
                node_id: 0x3000 | SURFACE_ID_QUIL as u32,
                role: AccessRole::AppPlaceholder,
                state: ACCESS_VISIBLE,
                actions: ACT_FOCUS | ACT_ACTIVATE,
                target: AccessTargetRef { surface_id: SURFACE_ID_QUIL, frame_id: 0, scene_id: 0 },
                label,
            });
            idx += 1;
        }
    }

    // 4. Linen placeholder
    if surface_is_alive(SURFACE_ID_LINEN) && !is_tombstoned(SURFACE_ID_LINEN) {
        if idx < MAX_ACCESS_NODES {
            let mut label = [0u8; 32];
            access_copy_label(&mut label, b"Linen");
            nodes[idx] = Some(AccessNode {
                node_id: 0x3001,
                role: AccessRole::AppPlaceholder,
                state: ACCESS_VISIBLE,
                actions: ACT_FOCUS | ACT_ACTIVATE,
                target: AccessTargetRef { surface_id: SURFACE_ID_LINEN, frame_id: 0, scene_id: 0 },
                label,
            });
            idx += 1;
        }
    }

    static mut ACCESS_EMIT_BUDGET: u32 = 8;
    let b = &mut ACCESS_EMIT_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[access.node.emit] count={}", idx); }

    idx
}

/// Traverse distinct visible focus targets. Semantic annotations can refer to
/// the same surface as its frame; they must not trap traversal before wrap.
/// These local nodes select data only; try_set_focus remains the final gate.
pub(crate) unsafe fn access_move_focus(nodes: &[Option<AccessNode>], forward: bool) -> bool {
    let mut candidates = [0u64; MAX_ACCESS_NODES];
    let mut count = 0;
    for node in nodes.iter().take(MAX_ACCESS_NODES).flatten() {
        let sid = node.target.surface_id;
        if sid == 0 || node.state & ACCESS_VISIBLE == 0 || node.actions & ACT_FOCUS == 0
            || !surface_is_alive(sid) || is_tombstoned(sid)
            || !surface_is_lifecycle_focusable(sid) || candidates[..count].contains(&sid) {
            continue;
        }
        if surface_scene_id(sid).map_or(false, |scene| scene != ACTIVE_SCENE_IDX) { continue; }
        candidates[count] = sid;
        count += 1;
    }
    if count == 0 { return false; }
    let current = candidates[..count].iter().position(|sid| *sid == FOCUSED_SURFACE_ID);
    for offset in 1..=count {
        let index = match (current, forward) {
            (Some(i),true)=>(i+offset)%count,
            (Some(i),false)=>(i+count-offset)%count,
            (None,true)=>offset-1,
            (None,false)=>count-offset,
        };
        let sid = candidates[index];
        if try_set_focus(sid) {
            sex_pdx::serial_record!("[shell.window.action] action={} frame=0 sid={} ok=1 reason=distinct_visible_target",
                if forward {"FocusNext"}else{"FocusPrev"},sid);
            return true;
        }
    }
    false
}

/// D3: Handle an accessibility keyboard action by building the semantic node
/// tree and dispatching to the appropriate lifecycle-safe path.
///
/// For AccessFocusNext/AccessFocusPrev: finds the next/prev valid node in the
/// semantic tree and focuses it via try_set_focus().
///
/// For AccessActivate: validates the focused node's action flags and dispatches
/// the appropriate existing action (close, minimize, restore, zoom, etc.)
/// based on the node's role and state.
///
/// All actions validate targets through lifecycle-safe paths. No new lifecycle
/// or focus semantics are created.
pub(crate) unsafe fn access_handle_keyboard_action(action: SurfaceAction) -> bool {
    let mut nodes: [Option<AccessNode>; MAX_ACCESS_NODES] = [None; MAX_ACCESS_NODES];
    let count = access_emit_shell_nodes(&mut nodes);
    if count == 0 { return false; }

    match action {
        SurfaceAction::AccessFocusNext | SurfaceAction::AccessFocusPrev => {
            access_move_focus(&nodes[..count], action == SurfaceAction::AccessFocusNext)
        }

        SurfaceAction::AccessActivate => {
            let sid = FOCUSED_SURFACE_ID;
            if sid == 0 {
                static mut ACCESS_ACTIVATE_EMPTY_BUDGET: u32 = 4;
                let b = &mut ACCESS_ACTIVATE_EMPTY_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[access.action.reject] action=activate reason=no_focus"); }
                return false;
            }
            if !surface_is_alive(sid) || is_tombstoned(sid) {
                static mut ACCESS_ACTIVATE_DEAD_BUDGET: u32 = 4;
                let b = &mut ACCESS_ACTIVATE_DEAD_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[access.action.reject] action=activate reason=dead target={}", sid); }
                return false;
            }

            // Find the frame for this surface to determine available actions.
            let frame_id = frame_for_surface(sid).unwrap_or(0);

            // Activate dispatches based on the focused node's role and state.
            // For frames: try_set_focus (already focused), then minimize/restore/close.
            // For scene chips: switch_scene.
            // For placeholders: focus (already set).
            if let Some(frame_id_val) = frame_for_surface(sid) {
                // Surface has a frame — toggle minimize/restore as default activate action.
                if (FRAMES.iter().flatten()
                    .find(|f| f.frame_id == frame_id_val)
                    .map(|f| (f.flags & FRAME_FLAG_MINIMIZED) != 0))
                    .unwrap_or(false)
                {
                    // Minimized → restore
                    let ok = restore_minimized_frame(frame_id_val);
                    serial_println!(
                        "[shell.window.action] action=RestoreMinimized frame={} sid={} ok={} reason={}",
                        frame_id_val, sid, ok as u8, if ok { "ok" } else { "restore_failed" }
                    );
                    static mut ACCESS_ACTIVATE_RESTORE_BUDGET: u32 = 4;
                    let b = &mut ACCESS_ACTIVATE_RESTORE_BUDGET;
                    if *b > 0 { *b -= 1; serial_println!("[access.action.allow] action=activate target={} dispatch=restore", sid); }
                } else {
                    // Visible → minimize
                    let ok = minimize_frame(frame_id_val);
                    serial_println!(
                        "[shell.window.action] action=Minimize frame={} sid={} ok={} reason={}",
                        frame_id_val, sid, ok as u8, if ok { "ok" } else { "minimize_failed" }
                    );
                    static mut ACCESS_ACTIVATE_MINIMIZE_BUDGET: u32 = 4;
                    let b = &mut ACCESS_ACTIVATE_MINIMIZE_BUDGET;
                    if *b > 0 { *b -= 1; serial_println!("[access.action.allow] action=activate target={} dispatch=minimize", sid); }
                }
            }
            // For non-frame surfaces (placeholders, panels), activate is a no-op
            // since they're already focused.
            static mut ACCESS_ACTIVATE_OK_BUDGET: u32 = 8;
            let b = &mut ACCESS_ACTIVATE_OK_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[access.keyboard.alt] action=activate target={}", sid); }
            true
        }

        // ── D3B: Close focused frame ──
        SurfaceAction::AccessClose => {
            let sid = FOCUSED_SURFACE_ID;
            if sid == 0 {
                static mut ACCESS_CLOSE_NOFOCUS_BUDGET: u32 = 4;
                let b = &mut ACCESS_CLOSE_NOFOCUS_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[access.action.reject] action=close reason=no_focus"); }
                return false;
            }
            if !surface_is_alive(sid) || is_tombstoned(sid) {
                static mut ACCESS_CLOSE_DEAD_BUDGET: u32 = 4;
                let b = &mut ACCESS_CLOSE_DEAD_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[access.action.reject] action=close reason=dead target={}", sid); }
                return false;
            }
            if close_surface_from_frame_light(sid) {
                let fid = frame_for_surface(sid).unwrap_or(0);
                serial_println!("[shell.window.action] action=Close frame={} sid={} ok=1 reason=ok", fid, sid);
                static mut ACCESS_CLOSE_OK_BUDGET: u32 = 8;
                let b = &mut ACCESS_CLOSE_OK_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[access.action.close] target={}", sid); }
                return true;
            }
            static mut ACCESS_CLOSE_FAIL_BUDGET: u32 = 4;
            let b = &mut ACCESS_CLOSE_FAIL_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[access.action.reject] action=close reason=failed target={}", sid); }
            let fid = frame_for_surface(sid).unwrap_or(0);
            serial_println!("[shell.window.action] action=Close frame={} sid={} ok=0 reason=close_failed", fid, sid);
            false
        }

        // ── D3B: Toggle zoom on focused frame ──
        SurfaceAction::AccessZoomToggle => {
            let sid = FOCUSED_SURFACE_ID;
            if sid == 0 {
                static mut ACCESS_ZOOM_NOFOCUS_BUDGET: u32 = 4;
                let b = &mut ACCESS_ZOOM_NOFOCUS_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[access.action.reject] action=zoom reason=no_focus"); }
                return false;
            }
            if !surface_is_alive(sid) || is_tombstoned(sid) {
                static mut ACCESS_ZOOM_DEAD_BUDGET: u32 = 4;
                let b = &mut ACCESS_ZOOM_DEAD_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[access.action.reject] action=zoom reason=dead target={}", sid); }
                return false;
            }
            if let Some(fid) = frame_for_surface(sid) {
                if toggle_zoom_frame(fid) {
                    sex_pdx::serial_record!("[shell.window.action] action=ZoomToggle frame={} sid={} ok=1 reason=ok", fid, sid);
                    static mut ACCESS_ZOOM_OK_BUDGET: u32 = 8;
                    let b = &mut ACCESS_ZOOM_OK_BUDGET;
                    if *b > 0 { *b -= 1; serial_println!("[access.action.zoom] frame={} target={}", fid, sid); }
                    return true;
                }
            }
            static mut ACCESS_ZOOM_FAIL_BUDGET: u32 = 4;
            let b = &mut ACCESS_ZOOM_FAIL_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[access.action.reject] action=zoom reason=failed target={}", sid); }
            let fid = frame_for_surface(sid).unwrap_or(0);
            serial_println!("[shell.window.action] action=ZoomToggle frame={} sid={} ok=0 reason=zoom_failed", fid, sid);
            false
        }

        // ── D3B: Scene switch helpers (bindings deferred) ──
        SurfaceAction::AccessSceneNext => {
            next_scene();
            static mut ACCESS_SCENE_NEXT_BUDGET: u32 = 8;
            let b = &mut ACCESS_SCENE_NEXT_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[access.action.scene_switch] dir=next"); }
            true
        }
        SurfaceAction::AccessScenePrev => {
            prev_scene();
            static mut ACCESS_SCENE_PREV_BUDGET: u32 = 8;
            let b = &mut ACCESS_SCENE_PREV_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[access.action.scene_switch] dir=prev"); }
            true
        }

        // ── D3B: Restore first minimized frame ──
        SurfaceAction::RestoreMinimized => {
            if let Some(frame_id) = first_minimized_frame_id() {
                if restore_minimized_frame(frame_id) {
                    serial_println!("[shell.window.action] action=RestoreMinimized frame={} ok=1 reason=ok", frame_id);
                    static mut ACCESS_RESTORE_OK_BUDGET: u32 = 4;
                    let b = &mut ACCESS_RESTORE_OK_BUDGET;
                    if *b > 0 { *b -= 1; serial_println!("[access.action.restore] frame={}", frame_id); }
                    return true;
                }
            }
            static mut ACCESS_RESTORE_NOOP_BUDGET: u32 = 4;
            let b = &mut ACCESS_RESTORE_NOOP_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[access.action.reject] action=restore reason=no_minimized_frame"); }
            false
        }

        _ => false,
    }
}

// ── D4: Focus Description Proof ──────────────────────────────────────────
/// Compute a deterministic numeric token for a label byte array.
/// Simple DJB2-like hash over null-terminated [u8; 32]. No heap, no String.
/// Only shell-owned static/bounded labels are hashed — never app-provided names.
pub(crate) fn access_label_token(label: &[u8; 32]) -> u32 {
    let mut hash: u32 = 5381;
    for &b in label.iter() {
        if b == 0 { break; }
        hash = hash.wrapping_mul(33).wrapping_add(b as u32);
    }
    hash
}

/// Describe a semantic access node using numeric tokens only.
/// No app text, no document names, no user content — only shell-owned
/// role/id/state/action tokens.
/// Marker: [access.focus.describe] with structured fields.
pub(crate) unsafe fn access_describe_node(node: &AccessNode) {
    let label_token = access_label_token(&node.label);
    static mut ACCESS_DESCRIBE_NODE_BUDGET: u32 = 32;
    let b = &mut ACCESS_DESCRIBE_NODE_BUDGET;
    if *b > 0 {
        *b -= 1;
        serial_println!(
            "[access.focus.describe] node_id={} role={} state={:#x} actions={:#x} target_sid={} target_fid={} target_scene={} label_token={:#x}",
            node.node_id, node.role as u8, node.state, node.actions,
            node.target.surface_id, node.target.frame_id, node.target.scene_id,
            label_token
        );
        serial_println!(
            "[access.focus.label_token] node_id={} token={:#x}",
            node.node_id, label_token
        );
    }
}

/// Build the D2 semantic tree and find the focused node, then describe it.
/// Called from try_set_focus() after every successful focus change.
/// Pure logging — never mutates focus, lifecycle, or frame state.
pub(crate) unsafe fn access_describe_focus() {
    let mut nodes: [Option<AccessNode>; MAX_ACCESS_NODES] = [None; MAX_ACCESS_NODES];
    let count = access_emit_shell_nodes(&mut nodes);
    if count == 0 {
        static mut ACCESS_DESCRIBE_EMPTY_BUDGET: u32 = 8;
        let b = &mut ACCESS_DESCRIBE_EMPTY_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[access.focus.describe.reject] reason=empty_tree"); }
        return;
    }

    let sid = FOCUSED_SURFACE_ID;
    if sid == 0 {
        static mut ACCESS_DESCRIBE_NOFOCUS_BUDGET: u32 = 8;
        let b = &mut ACCESS_DESCRIBE_NOFOCUS_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[access.focus.describe.reject] reason=no_focus"); }
        return;
    }

    for i in 0..count {
        if let Some(ref node) = nodes[i] {
            if node.target.surface_id == sid {
                if !surface_is_alive(sid) || is_tombstoned(sid) {
                    static mut ACCESS_DESCRIBE_SKIP_BUDGET: u32 = 8;
                    let b = &mut ACCESS_DESCRIBE_SKIP_BUDGET;
                    if *b > 0 { *b -= 1; serial_println!("[access.focus.describe.skip_dead] target={}", sid); }
                    return;
                }
                access_describe_node(node);
                return;
            }
        }
    }

    // Focused surface not found in semantic tree.
    static mut ACCESS_DESCRIBE_NOTFOUND_BUDGET: u32 = 8;
    let b = &mut ACCESS_DESCRIBE_NOTFOUND_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[access.focus.describe.reject] reason=not_in_tree target={}", sid); }
}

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
pub(crate) const SCENE_FLAG_HAS_FOCUS: u8      = 1 << 2;  // scene contains focused surface
pub(crate) const SCENE_FLAG_HAS_MINIMIZED: u8  = 1 << 3;  // scene has at least one minimized frame
pub(crate) const SCENE_FLAG_HAS_ZOOMED: u8     = 1 << 4;  // scene has at least one zoomed frame

// ── Scene Accent Token Constants ────────────────────────────────────────────
/// Index of the Clear (default, no accent) tint bundle.
pub(crate) const ACCENT_DEFAULT: u8 = 0;
/// Index of the WarmTint bundle (amber/copper).
pub(crate) const ACCENT_WARM: u8    = 1;
/// Index of the CoolTint bundle (icy blue).
pub(crate) const ACCENT_COOL: u8    = 2;
/// Index of the CoralTint bundle (pink/coral).
pub(crate) const ACCENT_CORAL: u8   = 3;
/// Index of the GoldTint bundle (gold).
pub(crate) const ACCENT_GOLD: u8    = 4;
/// Number of valid accent tokens (matches CUSTOM_TINT_BUNDLES count).
pub(crate) const ACCENT_COUNT: u8   = 5;

// ── Atlas Render Constants (card layout, colors) ─────────────────────────────
/// Atlas card width in pixels.
pub(crate) const ATLAS_CARD_W: u32 = 220;
/// Atlas card height in pixels.
pub(crate) const ATLAS_CARD_H: u32 = 150;
/// Gap between adjacent cards.
pub(crate) const ATLAS_CARD_GAP: i32 = 24;
/// Overview cards per row: nine workspaces make a 3x3 grid.
pub(crate) const ATLAS_CARDS_PER_ROW: usize = 3;
/// Small frame indicator block width.
pub(crate) const ATLAS_FRAME_BLOCK_W: u32 = 36;
/// Small frame indicator block height.
pub(crate) const ATLAS_FRAME_BLOCK_H: u32 = 28;
/// Gap between frame blocks within a card.
pub(crate) const ATLAS_FRAME_BLOCK_GAP: i32 = 8;
/// Padding from card edge to frame blocks.
pub(crate) const ATLAS_FRAME_PAD: i32 = 12;
/// Upper card area height (above frame blocks) for scene color block.
pub(crate) const ATLAS_CARD_TOP_H: u32 = 100;

/// Atlas card colors (ARGB). Dim, non-saturated palette.
pub(crate) const ATLAS_COLOR_BG: u32 = 0x00182850;          // dark navy overlay background
pub(crate) const ATLAS_COLOR_CARD_ACTIVE: u32 = 0x004468c0; // brighter blue — active scene
pub(crate) const ATLAS_COLOR_CARD_SCENE: u32 = 0x00284878;  // medium blue — non-active scene
pub(crate) const ATLAS_COLOR_CARD_EMPTY: u32 = 0x00182850;  // dim — empty scene
pub(crate) const ATLAS_COLOR_FRAME_NORMAL: u32 = 0x003860a0; // frame block (normal)
pub(crate) const ATLAS_COLOR_FRAME_ZOOMED: u32 = 0x0048c080; // frame block (zoomed)
pub(crate) const ATLAS_COLOR_FRAME_MINIMIZED: u32 = 0x00304060; // frame block (minimized)
/// Bright cyan border drawn around the currently selected Atlas card.
pub(crate) const ATLAS_COLOR_SELECT: u32 = 0x0080e0ff;

// ── C3 Atlas Visual Polish Tokens (SilkGlass palette) ────────────────
/// Alias: background dark violet-black depth.
pub(crate) const ATLAS_BG_COLOR: u32 = ATLAS_COLOR_BG;
/// Alias: default card fill for non-active, non-empty scenes.
pub(crate) const ATLAS_CARD_COLOR: u32 = ATLAS_COLOR_CARD_SCENE;
/// Alias: active scene card fill.
pub(crate) const ATLAS_CARD_ACTIVE_COLOR: u32 = ATLAS_COLOR_CARD_ACTIVE;
/// Alias: empty scene card fill.
pub(crate) const ATLAS_CARD_EMPTY_COLOR: u32 = ATLAS_COLOR_CARD_EMPTY;
/// Alias: minimized frame hint block.
pub(crate) const ATLAS_CARD_MINIMIZED_HINT_COLOR: u32 = ATLAS_COLOR_FRAME_MINIMIZED;
/// Alias: zoomed frame hint block.
pub(crate) const ATLAS_CARD_ZOOMED_HINT_COLOR: u32 = ATLAS_COLOR_FRAME_ZOOMED;
/// Card fill for the nav-selected scene (violet-blue accent).
pub(crate) const ATLAS_CARD_SELECTED_COLOR: u32 = 0x005050ff;
/// Neon rim for the active scene card when not selected (muted cyan).
pub(crate) const ATLAS_CARD_ACTIVE_RIM_COLOR: u32 = 0x004090c0;
/// Atlas accent card colors (ARGB). Maps ACCENT_DEFAULT..ACCENT_GOLD.
/// These are the rim colors from CUSTOM_TINT_BUNDLES, adapted for card fill.
pub(crate) const ATLAS_ACCENT_COLORS: [u32; ACCENT_COUNT as usize] = [
    0x00000000, // 0: Clear (use default card color)
    0x00805020, // 1: Warm — amber/dark copper (from rim 0xD4822A, dimmed for card)
    0x00205080, // 2: Cool — muted icy blue (from rim 0x80C8FF, dimmed for card)
    0x00804050, // 3: Coral — muted pink (from rim 0xFF8090, dimmed for card)
    0x00807000, // 4: Gold — muted gold (from rim 0xDDBB00, dimmed for card)
];

/// Color of the pinned indicator dot (bright gold).
pub(crate) const ATLAS_PIN_COLOR: u32 = 0x00FFDD44;
/// Muted rim for inactive scene cards (very dim).
pub(crate) const ATLAS_CARD_INACTIVE_RIM_COLOR: u32 = 0x00204060;

/// ── Atlas Scene Tile Preview Polish (ATLAS_SCENE_TILE_PREVIEW_POLISH_V1) ──
/// Small visual distinctions for active/tiled/focused scenes.
/// Bright green dot on cards whose scene contains the focused surface.
pub(crate) const ATLAS_FOCUS_MARKER_COLOR: u32 = 0x0080FF80;
pub(crate) const ATLAS_FOCUS_MARKER_SIZE: u32 = 6;
/// Light violet accent bar below card top for scenes with >1 visible frame.
pub(crate) const ATLAS_TILE_COUNT_BAR_COLOR: u32 = 0x00C0C0FF;
pub(crate) const ATLAS_TILE_COUNT_BAR_H: u32 = 3;

/// Describes one Scene for the Atlas overview.
/// Derived from current shell state, not independently mutable.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct SceneDescriptor {
    /// Scene index (0..ATLAS_MAX_SCENES-1).
    pub(crate) scene_id: u32,
    /// Human-readable label (fixed bytes, zero-padded). V1: index-based default.
    pub(crate) label: [u8; ATLAS_LABEL_LEN],
    /// Flags: SCENE_FLAG_*
    pub(crate) flags: u8,
    /// Accent token: index into ATLAS_ACCENT_COLORS (0..ACCENT_COUNT). 0 = clear.
    pub(crate) accent: u8,
    /// Pinned flag: when true, scene survives frame-close operations.
    pub(crate) pinned: bool,
    /// Focused frame_id in this scene, or 0 if none.
    pub(crate) focused_frame_id: u32,
    /// Number of valid entries in frame_ids[].
    pub(crate) frame_count: u8,
    /// Fixed-size array of frame IDs present in this scene.
    pub(crate) frame_ids: [u32; ATLAS_MAX_FRAMES_PER_SCENE],
}

/// Runtime per-scene tracking state managed by silk-shell.
/// Renderer receives only derived surface/display operations.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Scene {
    /// Scene flags: SCENE_FLAG_*.
    pub(crate) flags: u8,
    /// Human-readable fixed label, zero-padded.
    pub(crate) label: [u8; ATLAS_LABEL_LEN],
    /// Accent token: index into CUSTOM_TINT_BUNDLES (0..ACCENT_COUNT).
    /// 0 = Clear/default (no accent). Used to differentiate scene chrome.
    pub(crate) accent: u8,
    /// Pinned flag: when true, the scene survives frame-close operations
    /// and is not auto-destroyed when empty. Default false in V1.
    pub(crate) pinned: bool,
}

/// Atlas snapshot: the shell's map of all Scenes, derived from existing state.
/// Produced by atlas_capture_snapshot() after scene switches and layout changes.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct AtlasSnapshot {
    /// The currently active scene_id.
    pub(crate) active_scene_id: u32,
    /// Number of valid entries in scenes[] (always ATLAS_MAX_SCENES in V1).
    pub(crate) scene_count: u8,
    /// Descriptors for all scenes, indexed by scene_id.
    pub(crate) scenes: [SceneDescriptor; ATLAS_MAX_SCENES],
}

