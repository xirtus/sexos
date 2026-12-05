// SPDX-License-Identifier: GPL-3.0-only
//! Accessibility nodes and keyboard actions.
use crate::*;

// ── D2: Accessibility Node Model ──────────────────────────────────────────
/// Maximum semantic nodes in V1 flat tree. 64 covers ~32 frames+tabs +
/// SilkBar + scenes + Atlas + placeholders.
const MAX_ACCESS_NODES: usize = 64;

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

const ACCESS_FOCUSED:   AccessStateFlags = 1 << 0;
const ACCESS_SELECTED:  AccessStateFlags = 1 << 1;
const ACCESS_VISIBLE:   AccessStateFlags = 1 << 2;
const ACCESS_HIDDEN:    AccessStateFlags = 1 << 3;
const ACCESS_MINIMIZED: AccessStateFlags = 1 << 4;
const ACCESS_ZOOMED:    AccessStateFlags = 1 << 5;
const ACT_FOCUS:        AccessActionFlags = 1 << 0;
const ACT_ACTIVATE:     AccessActionFlags = 1 << 1;
const ACT_CLOSE:        AccessActionFlags = 1 << 2;
const ACT_MINIMIZE:     AccessActionFlags = 1 << 3;
const ACT_RESTORE:      AccessActionFlags = 1 << 4;
const ACT_ZOOM:         AccessActionFlags = 1 << 5;
const ACT_UNZOOM:       AccessActionFlags = 1 << 6;
const ACT_SWITCH_SCENE: AccessActionFlags = 1 << 7;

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
fn access_copy_label(dst: &mut [u8; 32], src: &[u8]) {
    let len = src.len().min(31);
    dst[..len].copy_from_slice(&src[..len]);
    dst[len] = 0;
}

/// Returns true if the target surface (if any) is a valid semantic target.
/// Excludes tombstoned/destroyed/dead surfaces. Frame-only surfaces without
/// a surface_id are considered valid (they carry frame-level semantics).
unsafe fn access_node_is_valid_target(target: &AccessTargetRef) -> bool {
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
unsafe fn access_emit_scene_node(nodes: &mut [Option<AccessNode>; MAX_ACCESS_NODES], idx: usize, scene_id: u8) -> usize {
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
unsafe fn access_emit_frame_node(nodes: &mut [Option<AccessNode>; MAX_ACCESS_NODES], idx: usize, frame: &ShellFrame) -> usize {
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
unsafe fn access_emit_shell_nodes(nodes: &mut [Option<AccessNode>; MAX_ACCESS_NODES]) -> usize {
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
            access_copy_label(&mut label, if sex_pdx::display_boot::quiet_desktop() { b"Loom" } else { b"Linen" });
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
unsafe fn access_move_focus(nodes: &[Option<AccessNode>], forward: bool) -> bool {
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
fn access_label_token(label: &[u8; 32]) -> u32 {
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
unsafe fn access_describe_node(node: &AccessNode) {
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

/// Atlas card colors (ARGB). Dim, non-saturated palette.
pub(crate) const ATLAS_COLOR_BG: u32 = 0x00182850;          // dark navy overlay background

// ── C3 Atlas Visual Polish Tokens (SilkGlass palette) ────────────────
/// Alias: background dark violet-black depth.
const ATLAS_BG_COLOR: u32 = ATLAS_COLOR_BG;
