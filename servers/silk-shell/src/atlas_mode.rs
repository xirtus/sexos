// SPDX-License-Identifier: GPL-3.0-only
//! Scene/workspace helpers, Atlas capture, scene settings, and Atlas render/keyboard mode.

#[allow(unused_imports)]
use crate::*;

// ── Scene / Workspace Helpers ──────────────────────────────────────────────────
/// Return true if the given surface belongs to the active scene.
/// Surfaces with no frame association (panels, cursor) always pass.
pub(crate) unsafe fn surface_in_active_scene(sid: u64) -> bool {
    if APP_CUSTODY.iter().flatten().any(|e|(e.dead || e.close_pending) && e.owns_surface(sid)) {return false;}
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            for tab in frame.tabs.iter() {
                if let Some(t) = tab {
                    if t.surface_id == sid {
                        return frame.scene_id == ACTIVE_SCENE_IDX;
                    }
                }
            }
        }
    }
    if APP_CUSTODY.iter().flatten().any(|e| e.owns_surface(sid)) { return false; }
    // Surface not found in any frame.
    // Panels (0x90-0x96) and cursor are always visible regardless of scene.
    // Frame-owned surfaces (Linen, Quil) are NOT visible without a frame.
    if sid == SURFACE_ID_LINEN || sid == SURFACE_ID_QUIL || sid == SURFACE_ID_MESH
        || sid == SURFACE_ID_COLLAR || sid == SURFACE_ID_BELL_PLACEHOLDER {
        return false;
    }
    true // panels/cursor always visible
}

/// Return the scene_id of the frame containing this surface, if any.
/// Surfaces with no frame association (panels, cursor) return None.
/// B2: Used by try_set_focus to reject focus for surfaces in inactive scenes.
pub(crate) unsafe fn surface_scene_id(sid: u64) -> Option<u8> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            for tab in frame.tabs.iter() {
                if let Some(t) = tab {
                    if t.surface_id == sid {
                        return Some(frame.scene_id);
                    }
                }
            }
        }
    }
    None
}

/// If the focused surface belongs to a frame in a non-active scene,
/// clear focus to a surface in the active scene.
pub(crate) unsafe fn clear_focus_if_wrong_scene() {
    let focused = FOCUSED_SURFACE_ID;
    if focused != 0 && !surface_in_active_scene(focused) {
        serial_println!("[scene.focus.reject.inactive] sid={} scene=wrong_focused", focused);
        serial_println!("[shell.scene.focus.clear.wrong-scene] id={}", focused);
        // Try to focus the first alive surface in the active scene.
        let mut found = false;
        for f in FRAMES.iter() {
            if let Some(frame) = f {
                if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
                if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                    if surface_is_alive(tab.surface_id) && !is_tombstoned(tab.surface_id)
                            && surface_is_lifecycle_focusable(tab.surface_id) {
                        if try_set_focus(tab.surface_id) {
                            found = true;
                            break;
                        }
                    }
                }
            }
        }
        if !found {
            try_set_focus(0);
            serial_println!("[shell.scene.focus.clear.none]");
        }
    }
}

/// Sync lifecycle state to reflect scene visibility after a scene switch.
/// Active scene surfaces → Visible, inactive → Hidden.
/// Preserves Minimized, Closing, Tombstoned, Destroyed states unchanged.
/// Additive lifecycle metadata only — no display or focus changes.
pub(crate) unsafe fn sync_lifecycle_scene_visibility() {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            let in_active = frame.scene_id == ACTIVE_SCENE_IDX;
            let minimized = (frame.flags & FRAME_HIDDEN_FLAGS) != 0;
            for tab in frame.tabs.iter() {
                if let Some(t) = tab {
                    let sid = t.surface_id;
                    if !surface_is_alive(sid) { continue; }
                    if minimized { continue; }
                    if let Some(state) = lifecycle_state(sid) {
                        match state {
                            LifecycleState::Closing
                            | LifecycleState::Tombstoned
                            | LifecycleState::Destroyed => continue,
                            _ => {}
                        }
                    }
                    if in_active {
                        set_lifecycle_state(sid, LifecycleState::Visible);
                    } else {
                        set_lifecycle_state(sid, LifecycleState::Hidden);
                    }
                }
            }
        }
    }
    static mut SCENE_LIFECYCLE_VIS_BUDGET: u32 = 8;
    let b = &mut SCENE_LIFECYCLE_VIS_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[lifecycle.scene.sync] active={}", ACTIVE_SCENE_IDX); }
}

/// Hide surfaces belonging to non-active scenes, show surfaces belonging
/// to the active scene. Called after ACTIVE_SCENE_IDX changes.
pub(crate) unsafe fn sync_scene_visibility() {
    launcher_focus_discard(); // Scene changes supersede any prior launcher focus intent.
    // Metadata first: sync lifecycle state before updating display.
    sync_lifecycle_scene_visibility();
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            let in_active = frame.scene_id == ACTIVE_SCENE_IDX;
            for (ti, tab) in frame.tabs.iter().enumerate() {
                if let Some(t) = tab {
                    let sid = t.surface_id;
                    // A group's background tabs stay hidden (slice S3).
                    let behind = layouts_glue::tab_hidden(frame.frame_id, ti);
                    if surface_is_alive(sid) && in_active && frame.flags & FRAME_HIDDEN_FLAGS == 0 && !behind {
                        // Re-activate surface on display.
                        let bounds = get_surface_bounds(sid);
                        if let Some((rx, ry, rw, rh)) = bounds {
                            pdx_call(SLOT_DISPLAY, 0xEC, sid,
                                (ry as u64) << 32 | rx as u64,
                                (rh as u64) << 32 | rw as u64);
                        }
                    } else if surface_is_alive(sid) && (!in_active || frame.flags & FRAME_HIDDEN_FLAGS != 0 || behind) {
                        // Hide surface on display.
                        pdx_call(SLOT_DISPLAY, 0xEE, sid, 0, 0);
                    }
                }
            }
        }
    }
    static mut SCENE_VISIBILITY_BUDGET: u32 = 8;
    let b = &mut SCENE_VISIBILITY_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.scene.visibility] sync"); }
}

// ── Scene Shortcut Command Helpers (SCENE_SHORTCUTS_V1) ─────────────────────
// These are deterministic command-level helpers for scene/frame/tab actions,
// callable from key bindings, synthetic input, or existing code paths.
// They use only the existing Scene/Frame/Tab model — no new IPC, no kernel changes.

/// Maximum workspace/scene count (0..WORKSPACE_COUNT-1).
/// Derived from silkbar-model::SILKBAR_WORKSPACE_COUNT.
pub(crate) const WORKSPACE_COUNT: u8 = SILKBAR_WORKSPACE_COUNT as u8;

// ── Atlas Capture ─────────────────────────────────────────────────────────────

/// Build a default fixed-size label for a scene index.
/// V1: "Scene N" padded with zeros. Future: user-settable labels.
pub(crate) fn atlas_default_label(scene_id: u32) -> [u8; ATLAS_LABEL_LEN] {
    let mut label = [0u8; ATLAS_LABEL_LEN];
    // Write "Scene X" where X is 0-9 as ASCII.
    let prefix = b"Scene ";
    let n = core::cmp::min(prefix.len(), ATLAS_LABEL_LEN.saturating_sub(2));
    label[..n].copy_from_slice(&prefix[..n]);
    if n < ATLAS_LABEL_LEN {
        label[n] = b'0' + (scene_id as u8).min(9);
    }
    label
}

/// B1: initialize shell-local Scene state.
/// Safe under current single-shell mutation model; no IPC, no allocation.
pub(crate) unsafe fn scene_init_all() {
    // Accent defaults cycle through available tints for visual distinction.
    let default_accents: [u8; ATLAS_MAX_SCENES] = [
        ACCENT_DEFAULT, // Scene 0: Clear (no accent)
        ACCENT_WARM,    // Scene 1: Warm amber/copper
        ACCENT_COOL,    // Scene 2: Cool icy blue
        ACCENT_CORAL,   // Scene 3: Coral pink
        ACCENT_GOLD,    // Scene 4: Gold
        ACCENT_DEFAULT, ACCENT_WARM, ACCENT_COOL, ACCENT_CORAL, // Scenes 5..8 repeat
    ];

    for si in 0..ATLAS_MAX_SCENES {
        SCENES[si] = Scene {
            flags: SCENE_FLAG_EMPTY,
            label: atlas_default_label(si as u32),
            accent: default_accents[si],
            pinned: false,
        };
    }

    for si in 0..ATLAS_MAX_SCENES {
        scene_update_flags(si as u8);
    }

    static mut SETTINGS_INIT_BUDGET: u32 = 4;
    let b = &mut SETTINGS_INIT_BUDGET;
    if *b > 0 {
        *b -= 1;
        serial_println!("[atlas.scene.settings.init] scenes={} accents=[{},{},{},{},{}]",
            ATLAS_MAX_SCENES,
            SCENES[0].accent, SCENES[1].accent, SCENES[2].accent,
            SCENES[3].accent, SCENES[4].accent);
    }

    serial_println!("[scene.core.init] scenes={}", ATLAS_MAX_SCENES);
}

/// B1: recompute scene flags from shell-local frame state.
pub(crate) unsafe fn scene_update_flags(scene_idx: u8) {
    let idx = scene_idx as usize;
    if idx >= ATLAS_MAX_SCENES {
        return;
    }

    let mut flags: u8 = 0;
    let mut has_frames = false;

    for frame_slot in FRAMES.iter() {
        if let Some(frame) = frame_slot {
            if frame.scene_id as usize != idx {
                continue;
            }

            // A8+: Skip frames whose active tab surface is dead or tombstoned.
            if let Some(sid) = active_surface_for_frame(frame.frame_id) {
                if !surface_is_alive(sid) || is_tombstoned(sid) {
                    continue;
                }
            }

            has_frames = true;

            if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 {
                flags |= SCENE_FLAG_HAS_MINIMIZED;
            }

            if (frame.flags & FRAME_FLAG_ZOOMED) != 0 {
                flags |= SCENE_FLAG_HAS_ZOOMED;
            }
        }
    }

    if !has_frames {
        flags |= SCENE_FLAG_EMPTY;
    }

    SCENES[idx].flags = flags;
}

// ── Scene Settings Helpers (ATLAS_SCENE_SETTINGS_MODEL_V1) ──────────────────
/// Validate that a scene_id is within the valid range (0..ATLAS_MAX_SCENES).
#[inline]
pub(crate) unsafe fn validate_scene_id(scene_id: u8) -> bool {
    (scene_id as usize) < ATLAS_MAX_SCENES
}

/// Return the accent token for a scene, or ACCENT_DEFAULT if invalid.
#[inline]
pub(crate) unsafe fn scene_accent_token(scene_id: u8) -> u8 {
    let idx = scene_id as usize;
    if idx >= ATLAS_MAX_SCENES {
        static mut SETTINGS_REJECT_BUDGET: u32 = 8;
        let b = &mut SETTINGS_REJECT_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[atlas.scene.settings.reject] fn=accent id={}", scene_id); }
        return ACCENT_DEFAULT;
    }
    SCENES[idx].accent
}

/// Return whether a scene is pinned, or false if invalid.
#[inline]
pub(crate) unsafe fn scene_is_pinned(scene_id: u8) -> bool {
    let idx = scene_id as usize;
    if idx >= ATLAS_MAX_SCENES {
        static mut SETTINGS_REJECT_BUDGET: u32 = 8;
        let b = &mut SETTINGS_REJECT_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[atlas.scene.settings.reject] fn=pinned id={}", scene_id); }
        return false;
    }
    static mut SETTINGS_READ_BUDGET: u32 = 32;
    let b = &mut SETTINGS_READ_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[atlas.scene.settings.read] fn=pinned id={} val={}", scene_id, SCENES[idx].pinned); }
    SCENES[idx].pinned
}

/// Return a copy of the scene label, or zeroed array if invalid.
#[inline]
pub(crate) unsafe fn scene_label_token(scene_id: u8) -> [u8; ATLAS_LABEL_LEN] {
    let idx = scene_id as usize;
    if idx >= ATLAS_MAX_SCENES {
        static mut SETTINGS_REJECT_BUDGET: u32 = 8;
        let b = &mut SETTINGS_REJECT_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[atlas.scene.settings.reject] fn=label id={}", scene_id); }
        return [0u8; ATLAS_LABEL_LEN];
    }
    SCENES[idx].label
}

/// Capture current shell state into the ATLAS_SNAPSHOT.
/// Derives SceneDescriptors from existing FRAMES, ACTIVE_SCENE_IDX, FOCUSED_SURFACE_ID.
/// Safe: no allocation, no IPC, no sexdisplay changes.
/// Called after scene switch and layout mutations.
pub(crate) unsafe fn atlas_capture_snapshot() {
    let mut snapshot = AtlasSnapshot {
        active_scene_id: ACTIVE_SCENE_IDX as u32,
        scene_count: ATLAS_MAX_SCENES as u8,
        scenes: [SceneDescriptor {
            scene_id: 0,
            label: [0u8; ATLAS_LABEL_LEN],
            flags: 0,
            focused_frame_id: 0,
            frame_count: 0,
            frame_ids: [0u32; ATLAS_MAX_FRAMES_PER_SCENE],
            accent: 0,
            pinned: false,
        }; ATLAS_MAX_SCENES],
    };

    // C1: [atlas.snapshot.start] — begin capture with lifecycle filtering.
    serial_println!("[atlas.snapshot.start]");

    // Derive focused frame for active scene.
    let active_focused_frame = selected_frame_id().unwrap_or(0);

    // B1: Refresh scene flags from FRAMES state.
    for si in 0..ATLAS_MAX_SCENES {
        scene_update_flags(si as u8);
    }

    for scene_idx in 0..ATLAS_MAX_SCENES {
        let sd = &mut snapshot.scenes[scene_idx];
        sd.scene_id = scene_idx as u32;
        sd.label = SCENES[scene_idx].label;
        sd.accent = SCENES[scene_idx].accent;
        sd.pinned = SCENES[scene_idx].pinned;

        let mut frame_count: u8 = 0;

        for f in FRAMES.iter() {
            if let Some(frame) = f {
                if frame.scene_id as usize != scene_idx { continue; }
                // C1: Skip minimized or parked frames — hidden via 0xEE, not visible in tiling.
                if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 {
                    serial_println!("[atlas.snapshot.skip] scene={} frame={} reason=minimized", scene_idx, frame.frame_id);
                    continue;
                }
                // C1: Skip frames with dead, tombstoned, or lifecycle-invalid active tab.
                if let Some(sid) = active_surface_for_frame(frame.frame_id) {
                    if !surface_is_alive(sid) {
                        serial_println!("[atlas.snapshot.skip] scene={} frame={} sid={} reason=dead", scene_idx, frame.frame_id, sid);
                        continue;
                    }
                    if is_tombstoned(sid) {
                        serial_println!("[atlas.snapshot.skip] scene={} frame={} sid={} reason=tombstoned", scene_idx, frame.frame_id, sid);
                        continue;
                    }
                    // C1: Skip surfaces in non-tileable lifecycle states.
                    if let Some(state) = lifecycle_state(sid) {
                        match state {
                            LifecycleState::Closing | LifecycleState::Destroyed
                            | LifecycleState::Hidden => {
                                serial_println!("[atlas.snapshot.skip] scene={} frame={} sid={} reason=lifecycle:{:?}",
                                    scene_idx, frame.frame_id, sid, state);
                                continue;
                            }
                            _ => {}
                        }
                    }
                    // C1: Skip surfaces with stale generation.
                    if let Some(fr) = make_focus_ref(sid) {
                        if !focus_ref_is_current(&fr) {
                            serial_println!("[atlas.snapshot.skip] scene={} frame={} sid={} reason=generation",
                                scene_idx, frame.frame_id, sid);
                            continue;
                        }
                    }
                } else {
                    continue;
                }
                if frame_count >= ATLAS_MAX_FRAMES_PER_SCENE as u8 { break; }
                sd.frame_ids[frame_count as usize] = frame.frame_id;
                frame_count += 1;
                serial_println!("[atlas.snapshot.frame] scene={} frame={}", scene_idx, frame.frame_id);
            }
        }

        sd.frame_count = frame_count;
        // B1: Use cached scene flags instead of re-deriving.
        sd.flags = SCENES[scene_idx].flags;

        // Focus: only the active scene has a tracked focused frame.
        if scene_idx == ACTIVE_SCENE_IDX as usize {
            sd.flags |= SCENE_FLAG_ACTIVE;
            if active_focused_frame != 0 {
                sd.focused_frame_id = active_focused_frame;
                sd.flags |= SCENE_FLAG_HAS_FOCUS;
            }
        }

        serial_println!("[atlas.snapshot.scene] scene={} frames={} flags={:#x}",
            scene_idx, sd.frame_count, sd.flags);
    }

    ATLAS_SNAPSHOT = snapshot;

    static mut ATLAS_CAPTURE_BUDGET: u32 = 8;
    let b = &mut ATLAS_CAPTURE_BUDGET;
    if *b > 0 {
        *b -= 1;
        let active = ACTIVE_SCENE_IDX;
        serial_println!("[shell.atlas.capture] scenes={} active={}",
            ATLAS_MAX_SCENES, active);
    }
}

/// Returns true if Atlas overview mode is currently enabled.
/// State-only in V1 — no visual behavior change.
#[allow(dead_code)]
pub(crate) unsafe fn atlas_is_enabled() -> bool {
    ATLAS_MODE_ENABLED
}

/// Toggle Atlas overview mode on/off.
/// On enter: captures Atlas snapshot, clears hover/drag state.
/// On exit: nothing extra (normal shell mode resumes).
/// No sexdisplay changes, no rendering in V1.
pub(crate) unsafe fn atlas_toggle() {
    if ATLAS_MODE_ENABLED {
        // Exiting Atlas: clear overlay, restore normal rendering.
        atlas_clear_stub();
        ATLAS_MODE_ENABLED = false;
        serial_println!("[atlas.view.exit]");
        static mut ATLAS_EXIT_BUDGET: u32 = 4;
        let b = &mut ATLAS_EXIT_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.atlas.exit]"); }
        serial_println!("[atlas.overlay.toggle] enabled=0 ok=1 reason=closed");
    } else {
        // Entering Atlas: render overlay, clear stale hover/drag.
        ATLAS_MODE_ENABLED = true;
        ATLAS_SELECTED_SCENE = ACTIVE_SCENE_IDX;
        serial_println!("[atlas.nav.enter.select] scene={}", ATLAS_SELECTED_SCENE);
        atlas_render_stub();
        clear_hover_if_wrong_scene();
        clear_drag_if_dead();
        serial_println!("[atlas.view.enter]");
        static mut ATLAS_ENTER_BUDGET: u32 = 4;
        let b = &mut ATLAS_ENTER_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.atlas.enter]"); }
        serial_println!("[atlas.overlay.toggle] enabled=1 ok=1 reason=opened");
    }
}

/// Exit Atlas overview mode if currently enabled. No-op if already in normal mode.
#[allow(dead_code)]
pub(crate) unsafe fn atlas_exit() {
    if ATLAS_MODE_ENABLED {
        ATLAS_MODE_ENABLED = false;
        atlas_capture_snapshot();
        static mut ATLAS_EXIT_BUDGET: u32 = 4;
        let b = &mut ATLAS_EXIT_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.atlas.exit]"); }
    }
}

// ── Atlas Render Stub ─────────────────────────────────────────────────────────

/// Compute card position for a given scene index (0..4).
/// Layout: row 0 has 3 cards (scenes 0,1,2), row 1 has 2 cards (scenes 3,4),
/// each row centered horizontally in the content area.
pub(crate) fn atlas_card_pos(scene_idx: usize, cw: u32) -> (i32, i32, u32, u32) {
    let card_w = ATLAS_CARD_W;
    let card_h = ATLAS_CARD_H;
    let gap = ATLAS_CARD_GAP;
    // Rows of ATLAS_CARDS_PER_ROW, each centred; the last row may be short.
    let row = (scene_idx / ATLAS_CARDS_PER_ROW) as i32;
    let col = (scene_idx % ATLAS_CARDS_PER_ROW) as i32;
    let cards_in_row = (ATLAS_MAX_SCENES - row as usize * ATLAS_CARDS_PER_ROW).min(ATLAS_CARDS_PER_ROW) as i32;
    let total_w = (card_w * cards_in_row as u32) + (gap as u32 * (cards_in_row as u32 - 1));
    let start_x = ((cw as i32 - total_w as i32) / 2).max(0);
    let x = start_x + col * (card_w as i32 + gap);
    let y = 30 + row * (card_h as i32 + gap);
    (x, y, card_w, card_h)
}
/// The card next to `sel` in the overview grid, wrapping within a row.
pub(crate) fn atlas_nav(sel: u8, dir: wm::Dir) -> u8 {
    let (n, per) = (ATLAS_MAX_SCENES, ATLAS_CARDS_PER_ROW);
    let i = (sel as usize).min(n - 1);
    let row_start = i / per * per;
    let row_len = (n - row_start).min(per);
    let to = match dir {
        wm::Dir::Left => row_start + (i - row_start + row_len - 1) % row_len,
        wm::Dir::Right => row_start + (i - row_start + 1) % row_len,
        wm::Dir::Up => if i >= per { i - per } else { i },
        wm::Dir::Down => if row_start + per < n { (i + per).min(n - 1) } else { i },
    };
    to as u8
}

/// Hit-test Atlas scene cards at screen position (px, py).
/// Returns the scene index (0..4) if the point is within a card,
/// or None if the click misses all cards.
/// Coordinate conversion: overlay surface starts at y=desktop_bar_height(),
/// and atlas_card_pos() returns positions relative to the overlay.
pub(crate) fn atlas_scene_at_point(px: i32, py: i32) -> Option<u8> {
    let cw = desktop_width() as u32;
    let local_y = py - desktop_bar_height();
    if cw == 0 || local_y < 0 { return None; }
    for scene_idx in 0..ATLAS_MAX_SCENES {
        let (cx, cy, card_w, card_h) = atlas_card_pos(scene_idx, cw);
        if px >= cx && px < cx + card_w as i32
            && local_y >= cy && local_y < cy + card_h as i32
        {
            return Some(scene_idx as u8);
        }
    }
    None
}

/// Handle keyboard input while Atlas mode is enabled.
/// All scancodes except F10 (0x44) are routed here when ATLAS_MODE_ENABLED is true.
/// Navigation: arrows move the selected card in the 3+2 layout.
/// Confirm (Enter): switch to selected scene and exit Atlas.
/// Cancel (Esc): exit Atlas without switching.
/// Number keys 1-5: switch directly to scene (N-1).
pub(crate) unsafe fn handle_atlas_keyboard(scancode: u8) -> bool {
    // ── Number keys 1-5: direct scene select ──
    if scancode >= 0x02 && scancode <= 0x0A {
        let scene_idx = (scancode - 0x02) as u8;
        if scene_idx < ATLAS_MAX_SCENES as u8 {
            serial_println!("[atlas.nav.activate] scene={} keys=number", scene_idx);
            pdx_call(SLOT_DISPLAY, 0xEE, SURFACE_ID_ATLAS_OVERLAY, 0, 0);
            if scene_idx != ACTIVE_SCENE_IDX {
                switch_scene(scene_idx);
            } else {
                sync_scene_visibility();
                clear_focus_if_dead();
                clear_drag_if_dead();
                clear_hover_if_dead();
                clear_hover_if_wrong_scene();
                tile_active_scene_frames();
                snap_capture_layout();
            }
            serial_println!("[atlas.scene.apply] scene={} accent={} ok=1 reason=ok", scene_idx, SCENES[scene_idx as usize].accent);
            // C2: Emit focus result after scene activation.
            if FOCUSED_SURFACE_ID != 0 {
                serial_println!("[atlas.nav.focus.commit] scene={} sid={}", scene_idx, FOCUSED_SURFACE_ID);
            } else {
                serial_println!("[atlas.nav.focus.empty] scene={}", scene_idx);
            }
            ATLAS_MODE_ENABLED = false;
            static mut ATLAS_CONFIRM_BUDGET: u32 = 4;
            let b = &mut ATLAS_CONFIRM_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.atlas.confirm] id={}", scene_idx); }
            return true;
        }
    }

    match scancode {
        0x4B => { // Left arrow
            let sel = ATLAS_SELECTED_SCENE;
            ATLAS_SELECTED_SCENE = atlas_nav(sel, wm::Dir::Left);
            if ATLAS_SELECTED_SCENE != sel {
                serial_println!("[atlas.nav.move] dir=left from={} to={}", sel, ATLAS_SELECTED_SCENE);
                serial_println!("[atlas.scene.nav] old={} new={} count={}", sel, ATLAS_SELECTED_SCENE, ATLAS_MAX_SCENES);
            }
            atlas_render_stub();
            static mut ATLAS_KEY_BUDGET: u32 = 4;
            let b = &mut ATLAS_KEY_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.atlas.key] dir=right sel={}", ATLAS_SELECTED_SCENE); }
        }
        0x4D => { // Right arrow
            let sel = ATLAS_SELECTED_SCENE;
            ATLAS_SELECTED_SCENE = atlas_nav(sel, wm::Dir::Right);
            if ATLAS_SELECTED_SCENE != sel {
                serial_println!("[atlas.nav.move] dir=right from={} to={}", sel, ATLAS_SELECTED_SCENE);
                serial_println!("[atlas.scene.nav] old={} new={} count={}", sel, ATLAS_SELECTED_SCENE, ATLAS_MAX_SCENES);
            }
            atlas_render_stub();
            static mut ATLAS_KEY_BUDGET: u32 = 4;
            let b = &mut ATLAS_KEY_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.atlas.key] dir=right sel={}", ATLAS_SELECTED_SCENE); }
        }
        0x48 => { // Up arrow
            let sel = ATLAS_SELECTED_SCENE;
            ATLAS_SELECTED_SCENE = atlas_nav(sel, wm::Dir::Up);
            if ATLAS_SELECTED_SCENE != sel {
                serial_println!("[atlas.nav.move] dir=up from={} to={}", sel, ATLAS_SELECTED_SCENE);
                serial_println!("[atlas.scene.nav] old={} new={} count={}", sel, ATLAS_SELECTED_SCENE, ATLAS_MAX_SCENES);
                atlas_render_stub();
                static mut ATLAS_KEY_BUDGET: u32 = 4;
                let b = &mut ATLAS_KEY_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[shell.atlas.key] dir=up sel={}", ATLAS_SELECTED_SCENE); }
            }
        }
        0x50 => { // Down arrow
            let sel = ATLAS_SELECTED_SCENE;
            ATLAS_SELECTED_SCENE = atlas_nav(sel, wm::Dir::Down);
            if ATLAS_SELECTED_SCENE != sel {
                serial_println!("[atlas.nav.move] dir=down from={} to={}", sel, ATLAS_SELECTED_SCENE);
                serial_println!("[atlas.scene.nav] old={} new={} count={}", sel, ATLAS_SELECTED_SCENE, ATLAS_MAX_SCENES);
                atlas_render_stub();
                static mut ATLAS_KEY_BUDGET: u32 = 4;
                let b = &mut ATLAS_KEY_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[shell.atlas.key] dir=down sel={}", ATLAS_SELECTED_SCENE); }
            }
        }
        0x1C => { // Enter - confirm selection
            let scene_idx = ATLAS_SELECTED_SCENE;
            serial_println!("[atlas.nav.activate] scene={} keys=number", scene_idx);
            pdx_call(SLOT_DISPLAY, 0xEE, SURFACE_ID_ATLAS_OVERLAY, 0, 0);
            if scene_idx != ACTIVE_SCENE_IDX {
                switch_scene(scene_idx);
            } else {
                sync_scene_visibility();
                clear_focus_if_dead();
                clear_drag_if_dead();
                clear_hover_if_dead();
                clear_hover_if_wrong_scene();
                tile_active_scene_frames();
                snap_capture_layout();
                // Same scene: accent may have changed via A/Z keys — propagate to chrome.
                atlas_apply_scene_accent_to_chrome(scene_idx);
            }
            serial_println!("[atlas.scene.apply] scene={} accent={} ok=1 reason=ok", scene_idx, SCENES[scene_idx as usize].accent);
            serial_println!("[atlas.preset.apply] idx={} name={} ok=1", SCENE_APPEARANCE_STATE.preset_idx, get_preset_name(SCENE_APPEARANCE_STATE.preset_idx));
            // C2: Emit focus result after scene activation.
            if FOCUSED_SURFACE_ID != 0 {
                serial_println!("[atlas.nav.focus.commit] scene={} sid={}", scene_idx, FOCUSED_SURFACE_ID);
            } else {
                serial_println!("[atlas.nav.focus.empty] scene={}", scene_idx);
            }
            ATLAS_MODE_ENABLED = false;
            static mut ATLAS_CONFIRM_BUDGET: u32 = 4;
            let b = &mut ATLAS_CONFIRM_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.atlas.confirm] id={}", scene_idx); }
        }
        0x01 => { // Escape - cancel, exit Atlas without switching
            serial_println!("[atlas.nav.cancel] scene={}", ACTIVE_SCENE_IDX);
            atlas_clear_stub();
            // C2: Emit focus result after cancel.
            if FOCUSED_SURFACE_ID != 0 {
                serial_println!("[atlas.nav.focus.commit] scene={} sid={}", ACTIVE_SCENE_IDX, FOCUSED_SURFACE_ID);
            } else {
                serial_println!("[atlas.nav.focus.empty] scene={}", ACTIVE_SCENE_IDX);
            }
            ATLAS_MODE_ENABLED = false;
            serial_println!("[atlas.overlay.toggle] enabled=0 ok=1 reason=cancel_close");
            static mut ATLAS_CANCEL_BUDGET: u32 = 4;
            let b = &mut ATLAS_CANCEL_BUDGET;
            if *b > 0 { *b -= 1; serial_println!("[shell.atlas.cancel]"); }
        }
        0x1E => { // 'A' — cycle accent token for selected scene
            let sel = ATLAS_SELECTED_SCENE;
            if validate_scene_id(sel) {
                let idx = sel as usize;
                let old_accent = SCENES[idx].accent;
                let new_accent = (SCENES[idx].accent + 1) % ACCENT_COUNT;
                SCENES[idx].accent = new_accent;
                serial_println!("[atlas.accent.nav] old={} new={} count={}", old_accent, new_accent, ACCENT_COUNT);
                static mut ATLAS_ACCENT_BUDGET: u32 = 16;
                let b = &mut ATLAS_ACCENT_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[atlas.scene.settings.accent] scene={} accent={}", sel, new_accent); }
            } else {
                static mut ATLAS_UI_REJECT_BUDGET: u32 = 8;
                let b = &mut ATLAS_UI_REJECT_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[atlas.scene.settings.ui.reject] fn=accent scene={}", sel); }
            }
        }
        0x2C => { // 'Z' — cycle accent token backward for selected scene
            let sel = ATLAS_SELECTED_SCENE;
            if validate_scene_id(sel) {
                let idx = sel as usize;
                let old_accent = SCENES[idx].accent;
                let new_accent = if old_accent == 0 { ACCENT_COUNT - 1 } else { old_accent - 1 };
                SCENES[idx].accent = new_accent;
                serial_println!("[atlas.accent.nav] old={} new={} count={}", old_accent, new_accent, ACCENT_COUNT);
                static mut ATLAS_ACCENT_BUDGET: u32 = 16;
                let b = &mut ATLAS_ACCENT_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[atlas.scene.settings.accent] scene={} accent={}", sel, new_accent); }
            } else {
                static mut ATLAS_UI_REJECT_BUDGET: u32 = 8;
                let b = &mut ATLAS_UI_REJECT_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[atlas.scene.settings.ui.reject] fn=accent scene={}", sel); }
            }
        }
        0x1F => { // 'S' — next render token preset (cycle forward)
            let old_preset = SCENE_APPEARANCE_STATE.preset_idx;
            cycle_scene_render_token_preset();
            let new_preset = SCENE_APPEARANCE_STATE.preset_idx;
            if old_preset != new_preset {
                serial_println!("[atlas.preset.nav] old={} new={} name={}",
                    old_preset, new_preset, get_preset_name(new_preset));
            }
            atlas_render_stub();
        }
        0x11 => { // 'W' — prev render token preset (cycle backward)
            let old_preset = SCENE_APPEARANCE_STATE.preset_idx;
            cycle_prev_scene_render_token_preset();
            let new_preset = SCENE_APPEARANCE_STATE.preset_idx;
            if old_preset != new_preset {
                serial_println!("[atlas.preset.nav] old={} new={} name={}",
                    old_preset, new_preset, get_preset_name(new_preset));
            }
            atlas_render_stub();
        }
        0x19 => { // 'P' — toggle pinned flag for selected scene
            let sel = ATLAS_SELECTED_SCENE;
            if validate_scene_id(sel) {
                let idx = sel as usize;
                let new_pinned = !SCENES[idx].pinned;
                SCENES[idx].pinned = new_pinned;
                static mut ATLAS_PIN_BUDGET: u32 = 16;
                let b = &mut ATLAS_PIN_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[atlas.scene.settings.pin] scene={} pinned={}", sel, new_pinned); }
            } else {
                static mut ATLAS_UI_REJECT_BUDGET: u32 = 8;
                let b = &mut ATLAS_UI_REJECT_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[atlas.scene.settings.ui.reject] fn=pin scene={}", sel); }
            }
        }
        _ => {
            static mut ATLAS_KEY_BUDGET: u32 = 4;
            let b = &mut ATLAS_KEY_BUDGET;
            if *b > 0 { *b -= 1; sex_pdx::serial_input_record!(("[shell.atlas.key] payload=redacted"); ("[shell.atlas.key] scancode={:#x} noop", scancode)); }
        }
    }
    true
}

/// Render Atlas overview using existing 0xEC/0xEF/0xEE protocol.
/// Creates a shell-owned overlay surface and draws scene cards as fill rects.
/// No sexdisplay changes, no new ABI, no thumbnails.
pub(crate) unsafe fn atlas_render_stub() {
    // Capture fresh snapshot before rendering.
    atlas_capture_snapshot();

    let cw = desktop_width() as u32;
    let ch = (desktop_height() - desktop_bar_height()) as u32;
    if cw == 0 || ch == 0 { return; }

    // Create Atlas overlay surface (full content area, below SilkBar).
    pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_ATLAS_OVERLAY,
        (desktop_bar_height() as u64) << 32 | 0u64,
        (ch as u64) << 32 | cw as u64);
    // A3: Track Atlas overlay lifecycle: Allocated -> Mapped.
    set_lifecycle_state(SURFACE_ID_ATLAS_OVERLAY, LifecycleState::Mapped);
    // Fill background with dark overlay color.
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
        0,
        (ATLAS_COLOR_BG as u64) << 32 | (ch as u64) << 16 | cw as u64);

    // C3 proof: visual tokens active.
    serial_println!("[atlas.visual.tokens]");
    // Draw cards for all scenes.
    for scene_idx in 0..ATLAS_MAX_SCENES {
        let sd = &ATLAS_SNAPSHOT.scenes[scene_idx];
        let (cx, cy, card_w, card_h) = atlas_card_pos(scene_idx, cw);
        let is_selected = ATLAS_SELECTED_SCENE < ATLAS_MAX_SCENES as u8
            && scene_idx == ATLAS_SELECTED_SCENE as usize;

        // Determine card color: selected card gets accent fill.
        let card_color = if is_selected {
            serial_println!("[atlas.visual.selected] scene={}", scene_idx);
            ATLAS_CARD_SELECTED_COLOR
        } else if (sd.flags & SCENE_FLAG_EMPTY) != 0 {
            ATLAS_CARD_EMPTY_COLOR
        } else if sd.accent != ACCENT_DEFAULT && (sd.accent as usize) < ACCENT_COUNT as usize {
            // Use accent color for non-empty, non-selected scenes with non-zero accent.
            let accent_color = ATLAS_ACCENT_COLORS[sd.accent as usize];
            static mut ATLAS_ACCENT_VISUAL_BUDGET: u32 = 8;
            if ATLAS_ACCENT_VISUAL_BUDGET > 0 {
                ATLAS_ACCENT_VISUAL_BUDGET -= 1;
                serial_println!("[atlas.scene.visual.accent] scene={} accent={}", scene_idx, sd.accent);
            }
            accent_color
        } else if sd.accent != ACCENT_DEFAULT {
            // Accent set but out of bounds — reject marker.
            static mut ATLAS_VISUAL_REJECT_BUDGET: u32 = 8;
            if ATLAS_VISUAL_REJECT_BUDGET > 0 {
                ATLAS_VISUAL_REJECT_BUDGET -= 1;
                serial_println!("[atlas.scene.visual.reject] scene={} reason=accent_oob accent={}", scene_idx, sd.accent);
            }
            if (sd.flags & SCENE_FLAG_ACTIVE) != 0 {
                ATLAS_CARD_ACTIVE_COLOR
            } else {
                ATLAS_CARD_COLOR
            }
        } else if (sd.flags & SCENE_FLAG_ACTIVE) != 0 {
            ATLAS_CARD_ACTIVE_COLOR
        } else {
            ATLAS_CARD_COLOR
        };
        serial_println!("[atlas.visual.card] scene={} color={:#x}", scene_idx, card_color);

        // Draw card background (top portion, above frame blocks).
        let top_h = ATLAS_CARD_TOP_H.min(card_h);
        pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
            (cy as u64) << 32 | cx as u64,
            (card_color as u64) << 32 | (top_h as u64) << 16 | card_w as u64);

        // Draw frame indicator blocks at card bottom.
        let fc = sd.frame_count as usize;
        let fb_w = ATLAS_FRAME_BLOCK_W;
        let fb_h = ATLAS_FRAME_BLOCK_H;
        let fb_gap = ATLAS_FRAME_BLOCK_GAP;
        let fb_pad = ATLAS_FRAME_PAD;
        let fb_total_w = (fc as u32).saturating_sub(1) * (fb_w + fb_gap as u32) + fb_w;
        let fb_start_x = cx + (card_w as i32 - fb_total_w as i32) / 2;
        let fb_y = cy + ATLAS_CARD_TOP_H as i32 + fb_pad;

        for fi in 0..fc.min(ATLAS_MAX_FRAMES_PER_SCENE) {
            let fb_x = fb_start_x + fi as i32 * (fb_w as i32 + fb_gap);
            // Determine frame block color based on frame flags.
            // V1: check scene-level flags as approximation.
            let fb_color = if (sd.flags & SCENE_FLAG_HAS_ZOOMED) != 0 {
                ATLAS_CARD_ZOOMED_HINT_COLOR
            } else if (sd.flags & SCENE_FLAG_HAS_MINIMIZED) != 0 {
                ATLAS_CARD_MINIMIZED_HINT_COLOR
            } else {
                ATLAS_COLOR_FRAME_NORMAL
            };
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (fb_y as u64) << 32 | fb_x as u64,
                (fb_color as u64) << 32 | (fb_h as u64) << 16 | fb_w as u64);
        }

        // Draw pinned indicator dot at top-right corner of pinned scenes.
        if sd.pinned {
            let dot_size: i32 = 8;
            let dot_x = cx + card_w as i32 - dot_size - 4;
            let dot_y = cy + 4;
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (dot_y as u64) << 32 | dot_x as u64,
                (ATLAS_PIN_COLOR as u64) << 32 | (dot_size as u64) << 16 | dot_size as u64);
            static mut ATLAS_PIN_VISUAL_BUDGET: u32 = 8;
            if ATLAS_PIN_VISUAL_BUDGET > 0 {
                ATLAS_PIN_VISUAL_BUDGET -= 1;
                serial_println!("[atlas.scene.visual.pinned] scene={}", scene_idx);
            }
        }

        // C3: scene flags proof marker.
        serial_println!("[atlas.visual.flags] scene={} flags={:#x} frames={}",
            scene_idx, sd.flags, fc);

        // Draw selection border around the currently selected card.
        if is_selected {
            let border = 2i32;
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (cy as u64) << 32 | cx as u64,
                (ATLAS_COLOR_SELECT as u64) << 32 | (border as u64) << 16 | card_w as u64);
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                ((cy + card_h as i32 - border) as u64) << 32 | cx as u64,
                (ATLAS_COLOR_SELECT as u64) << 32 | (border as u64) << 16 | card_w as u64);
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (cy as u64) << 32 | cx as u64,
                (ATLAS_COLOR_SELECT as u64) << 32 | (card_h as u64) << 16 | border as u64);
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (cy as u64) << 32 | (cx + card_w as i32 - border) as u64,
                (ATLAS_COLOR_SELECT as u64) << 32 | (card_h as u64) << 16 | border as u64);
        } else if (sd.flags & SCENE_FLAG_ACTIVE) != 0 {
            // Active scene card gets a stronger neon rim (2px, matching selected border).
            serial_println!("[atlas.visual.active] scene={}", scene_idx);
            let rim = 2i32;
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (cy as u64) << 32 | cx as u64,
                (ATLAS_CARD_ACTIVE_RIM_COLOR as u64) << 32 | (rim as u64) << 16 | card_w as u64);
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                ((cy + card_h as i32 - rim) as u64) << 32 | cx as u64,
                (ATLAS_CARD_ACTIVE_RIM_COLOR as u64) << 32 | (rim as u64) << 16 | card_w as u64);
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (cy as u64) << 32 | cx as u64,
                (ATLAS_CARD_ACTIVE_RIM_COLOR as u64) << 32 | (card_h as u64) << 16 | rim as u64);
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (cy as u64) << 32 | (cx + card_w as i32 - rim) as u64,
                (ATLAS_CARD_ACTIVE_RIM_COLOR as u64) << 32 | (card_h as u64) << 16 | rim as u64);
        } else if (sd.flags & SCENE_FLAG_EMPTY) == 0 {
            // Non-empty, non-active, non-selected card gets a very dim rim.
            let rim = 1i32;
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (cy as u64) << 32 | cx as u64,
                (ATLAS_CARD_INACTIVE_RIM_COLOR as u64) << 32 | (rim as u64) << 16 | card_w as u64);
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                ((cy + card_h as i32 - rim) as u64) << 32 | cx as u64,
                (ATLAS_CARD_INACTIVE_RIM_COLOR as u64) << 32 | (rim as u64) << 16 | card_w as u64);
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (cy as u64) << 32 | cx as u64,
                (ATLAS_CARD_INACTIVE_RIM_COLOR as u64) << 32 | (card_h as u64) << 16 | rim as u64);
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (cy as u64) << 32 | (cx + card_w as i32 - rim) as u64,
                (ATLAS_CARD_INACTIVE_RIM_COLOR as u64) << 32 | (card_h as u64) << 16 | rim as u64);
        }

        // ── Atlas Scene/Frame Polish (ATLAS_SCENE_TILE_PREVIEW_POLISH_V1) ──
        // Focus marker: bright green dot if scene contains focused surface.
        if (sd.flags & SCENE_FLAG_HAS_FOCUS) != 0 {
            let ms = ATLAS_FOCUS_MARKER_SIZE as i32;
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                (cy as u64 + 4) << 32 | (cx as u64 + 4),
                (ATLAS_FOCUS_MARKER_COLOR as u64) << 32 | (ms as u64) << 16 | ms as u64);
            static mut ATLAS_FOCUS_MARKER_BUDGET: u32 = 8;
            if ATLAS_FOCUS_MARKER_BUDGET > 0 {
                ATLAS_FOCUS_MARKER_BUDGET -= 1;
                serial_println!("[atlas.preview.focus_marker] scene={}", scene_idx);
            }
        }
        // Tile-count accent bar: thin bright bar when scene has >1 visible frame.
        if fc > 1 {
            let bar_y = cy + ATLAS_CARD_TOP_H as i32 + 2;
            let bar_margin = 16i32;
            let bar_w = card_w as i32 - 2 * bar_margin;
            if bar_w > 0 {
                pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_ATLAS_OVERLAY,
                    (bar_y as u64) << 32 | (cx as u64 + bar_margin as u64),
                    (ATLAS_TILE_COUNT_BAR_COLOR as u64) << 32
                        | (ATLAS_TILE_COUNT_BAR_H as u64) << 16
                        | bar_w as u64);
                static mut ATLAS_TILE_COUNT_BUDGET: u32 = 8;
                if ATLAS_TILE_COUNT_BUDGET > 0 {
                    ATLAS_TILE_COUNT_BUDGET -= 1;
                    serial_println!("[atlas.preview.tile_count] scene={} frames={}", scene_idx, fc);
                }
            }
        }
        // Polish live marker (budgeted — per-card-per-render).
        static mut ATLAS_POLISH_BUDGET: u32 = 8;
        if ATLAS_POLISH_BUDGET > 0 {
            ATLAS_POLISH_BUDGET -= 1;
            serial_println!("[atlas.preview.polish] scene={} active={} focus={} frames={}",
                scene_idx,
                if (sd.flags & SCENE_FLAG_ACTIVE) != 0 { 1 } else { 0 },
                if (sd.flags & SCENE_FLAG_HAS_FOCUS) != 0 { 1 } else { 0 },
                fc);
        }
    }

    static mut ATLAS_RENDER_BUDGET: u32 = 4;
    let b = &mut ATLAS_RENDER_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.atlas.render]"); }
    static mut ATLAS_PREVIEW_REFRESH_BUDGET: u32 = 4;
    let rb = &mut ATLAS_PREVIEW_REFRESH_BUDGET;
    if *rb > 0 { *rb -= 1; serial_println!("[atlas.preview.refresh] scenes={}", ATLAS_MAX_SCENES); }
}

/// Clear Atlas overlay and restore normal scene rendering.
/// Destroys the overlay surface via 0xEE, then re-syncs scene visibility
/// and re-tiles visible frames.
pub(crate) unsafe fn atlas_clear_stub() {
    // Hide Atlas overlay surface.
    pdx_call(SLOT_DISPLAY, 0xEE, SURFACE_ID_ATLAS_OVERLAY, 0, 0);
    // A3: Track Atlas overlay lifecycle: Mapped -> Allocated.
    set_lifecycle_state(SURFACE_ID_ATLAS_OVERLAY, LifecycleState::Allocated);
    // Restore current scene visibility and tiling.
    sync_scene_visibility();
    clear_focus_if_dead();
    clear_drag_if_dead();
    clear_hover_if_dead();
    clear_hover_if_wrong_scene();
    tile_active_scene_frames();
    snap_capture_layout();

    static mut ATLAS_CLEAR_BUDGET: u32 = 4;
    let b = &mut ATLAS_CLEAR_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.atlas.clear] restore"); }
}

/// Propagate the scene's accent token to the active chrome tint.
/// Updates ACTIVE_TINT_IDX, applies the custom tint bundle, and sends
/// updated appearance tokens to sexdisplay so the visible chrome reflects
/// the scene accent.
pub(crate) unsafe fn atlas_apply_scene_accent_to_chrome(scene_idx: u8) {
    let idx = scene_idx.min(WORKSPACE_COUNT - 1);
    let accent = SCENES[idx as usize].accent;
    let old_tint = ACTIVE_TINT_IDX;
    let old_preset = SCENE_APPEARANCE_STATE.preset_idx;
    let old_custom = SCENE_APPEARANCE_STATE.use_custom_colors;
    serial_println!(
        "[atlas.theme.before] scene={} accent={} tint={} preset={} custom={}",
        idx, accent, old_tint, old_preset, old_custom
    );
    ACTIVE_TINT_IDX = accent;
    apply_custom_tint_bundle(accent as usize);
    let tokens = resolve_scene_render_tokens();
    push_token_preset(&tokens);
    let changed = (old_tint != accent) as u8;
    serial_println!(
        "[atlas.theme.apply] old_scene={} new_scene={} old_accent={} new_accent={} ok=1 reason={}",
        old_tint, accent, old_tint, accent,
        if changed != 0 { "applied" } else { "no_change" }
    );
    serial_println!(
        "[atlas.theme.after] scene={} accent={} tint={} preset={} custom={} changed={}",
        idx, accent, ACTIVE_TINT_IDX, SCENE_APPEARANCE_STATE.preset_idx,
        SCENE_APPEARANCE_STATE.use_custom_colors, changed
    );
    // Phase 2: tint accent changed → send to sexdisplay.
    if changed != 0 {
        send_silkbar_phase2_update(UpdateKind::SetTintAccent as u32, ACTIVE_TINT_IDX as u64, 0);
    }
}

/// Switch active scene to a specific index. Safe: clamps to WORKSPACE_COUNT-1.
/// Calls sync_scene_visibility(), clears focus/drag/hover, re-tiles visible frames.
/// Window animations (Super+Shift+A toggles); Display runs them.
pub(crate) static mut MOTION_ON: bool = true;
/// Tells Display whether to animate and, for a workspace switch, which side
/// the next windows come from (-1 left, 1 right).
pub(crate) unsafe fn motion_hint(dir: i8) {
    let (status, _) = pdx_call(SLOT_DISPLAY, sex_pdx::window_motion::OP_MOTION, MOTION_ON as u64, dir as u8 as u64, animations::motion_arg2());
    sex_pdx::serial_record!("[shell.motion] on={} dir={} status={:#x}", MOTION_ON as u8, dir, status);
}
pub(crate) unsafe fn switch_scene(scene_idx: u8) {
    let idx = scene_idx.min(WORKSPACE_COUNT - 1);
    if idx == ACTIVE_SCENE_IDX { return; }
    let prev = ACTIVE_SCENE_IDX;
    space_slide_glue::before_switch_scene(prev, idx);
    motion_hint(if idx > prev { 1 } else { -1 });
    // Each workspace remembers the window that had focus there.
    WM_SCENE_FOCUS[(prev as usize).min(ATLAS_MAX_SCENES - 1)] = FOCUSED_SURFACE_ID;
    ACTIVE_SCENE_IDX = idx;
    sync_scene_visibility();
    clear_focus_if_wrong_scene();
    clear_drag_if_dead();
    clear_drag_if_wrong_scene();
    clear_hover_if_wrong_scene();
    tile_active_scene_frames();
    serial_println!("[shell.interact.tile.return] source=scene.switch");
    wm_restore_scene_focus();
    snap_capture_layout();
    // B2: Update scene flags for the previous scene before switching.
    scene_update_flags(prev);
    // B1: Update scene flags for the new active scene.
    scene_update_flags(idx);
    // Capture Atlas snapshot after scene switch.
    atlas_capture_snapshot();
    // Propagate new scene's accent to visible chrome tint.
    atlas_apply_scene_accent_to_chrome(idx);
    // Notify SilkBar of workspace change.
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_WORKSPACE_ACTIVE, idx as u64, 0, 0);
    serial_println!(
        "[shell.silkbar.status.send] focus={} app={} tint={} bell={} ok=1 reason=workspace_switch",
        FOCUSED_SURFACE_ID, "Scene", ACTIVE_TINT_IDX, bell_ring_count()
    );
    // Phase 2: scene switch may change active app + tint.
    unsafe { send_silkbar_phase2_update(UpdateKind::SetActiveApp as u32, FOCUSED_SURFACE_ID, 0); }
    unsafe { send_silkbar_phase2_update(UpdateKind::SetTintAccent as u32, ACTIVE_TINT_IDX as u64, 0); }
    static mut SCENE_SWITCH_SHORTCUT_BUDGET: u32 = 4;
    let b = &mut SCENE_SWITCH_SHORTCUT_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.scene.shortcut.switch] from={} to={}", prev, ACTIVE_SCENE_IDX); }
    serial_println!("[scene.switch] from={} to={}", prev, idx);
    serial_println!("[shell.interact.scene.switch] from={} to={}", prev, idx);
    meta_hub_glue::mark_dirty();
}

/// Advance to the next workspace (wraps around).
pub(crate) unsafe fn next_scene() {
    let next = (ACTIVE_SCENE_IDX + 1) % WORKSPACE_COUNT;
    switch_scene(next);
}

/// Go to the previous workspace (wraps around).
pub(crate) unsafe fn prev_scene() {
    let prev = if ACTIVE_SCENE_IDX == 0 { WORKSPACE_COUNT - 1 } else { ACTIVE_SCENE_IDX - 1 };
    switch_scene(prev);
}

/// Cycle active scene by `delta` steps (±1) with safe wrapping.
/// delta > 0 = next, delta < 0 = prev. No-op if scene count is 0 or 1.
/// Returns true if the scene actually changed, false if no-op.
/// Emits deterministic proof markers for the Phase E2 keyboard cycle path.
pub(crate) unsafe fn atlas_cycle_scene(delta: i32, reason: &str) -> bool {
    if WORKSPACE_COUNT <= 1 {
        serial_println!(
            "[silk.atlas.key.scene.noop] active={} reason=single_scene ok=1",
            ACTIVE_SCENE_IDX
        );
        return false;
    }
    let from_scene = ACTIVE_SCENE_IDX;
    let new_scene: u8;
    if delta > 0 {
        new_scene = (from_scene + 1) % WORKSPACE_COUNT;
    } else if delta < 0 {
        if from_scene == 0 {
            new_scene = WORKSPACE_COUNT - 1;
        } else {
            new_scene = from_scene - 1;
        }
    } else {
        // delta == 0: no change.
        serial_println!(
            "[silk.atlas.key.scene.noop] active={} reason=delta_zero ok=1",
            ACTIVE_SCENE_IDX
        );
        return false;
    }
    if new_scene == from_scene {
        // Should only happen if WORKSPACE_COUNT is 1, handled above.
        serial_println!(
            "[silk.atlas.key.scene.noop] active={} reason=no_change ok=1",
            ACTIVE_SCENE_IDX
        );
        return false;
    }
    // ── emit direction marker ──
    if delta > 0 {
        serial_println!(
            "[silk.atlas.key.scene.next] from={} to={} ok=1",
            from_scene, new_scene
        );
    } else {
        serial_println!(
            "[silk.atlas.key.scene.prev] from={} to={} ok=1",
            from_scene, new_scene
        );
    }
    // ── switch scene ──
    switch_scene(new_scene);
    serial_println!(
        "[silk.scene.active.set] from={} to={} reason={}",
        from_scene, new_scene, reason
    );
    true
}

/// Find the first non-minimized frame in the active scene, optionally starting
/// from `start_frame_id` (exclusive, wrapping). Used by next/prev frame helpers.
/// Returns None if no valid frame exists in the active scene.
pub(crate) unsafe fn next_frame_in_scene(start_frame_id: u32, forward: bool) -> Option<u32> {
    let mut best: Option<u32> = None;
    if forward {
        // Find the next frame after start_frame_id (wrapping to 0).
        for f in FRAMES.iter() {
            if let Some(frame) = f {
                if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
                if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 { continue; }
                if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                    if !surface_is_alive(tab.surface_id) { continue; }
                    if is_tombstoned(tab.surface_id) { continue; }
                } else { continue; }
                if frame.frame_id <= start_frame_id { continue; }
                if best.map_or(true, |b| frame.frame_id < b) {
                    best = Some(frame.frame_id);
                }
            }
        }
        // Wrap: if no frame after start, try from the beginning.
        if best.is_none() {
            for f in FRAMES.iter() {
                if let Some(frame) = f {
                    if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
                    if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 { continue; }
                    if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                        if !surface_is_alive(tab.surface_id) { continue; }
                        if is_tombstoned(tab.surface_id) { continue; }
                    } else { continue; }
                    if frame.frame_id >= start_frame_id { continue; }
                    if best.map_or(true, |b| frame.frame_id < b) {
                        best = Some(frame.frame_id);
                    }
                }
            }
        }
    } else {
        // Find the previous frame before start_frame_id (wrapping to end).
        for f in FRAMES.iter() {
            if let Some(frame) = f {
                if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
                if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 { continue; }
                if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                    if !surface_is_alive(tab.surface_id) { continue; }
                    if is_tombstoned(tab.surface_id) { continue; }
                } else { continue; }
                if frame.frame_id >= start_frame_id { continue; }
                if best.map_or(true, |b| frame.frame_id > b) {
                    best = Some(frame.frame_id);
                }
            }
        }
        // Wrap: if no frame before start, try from the end.
        if best.is_none() {
            for f in FRAMES.iter() {
                if let Some(frame) = f {
                    if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
                    if (frame.flags & FRAME_HIDDEN_FLAGS) != 0 { continue; }
                    if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                        if !surface_is_alive(tab.surface_id) { continue; }
                        if is_tombstoned(tab.surface_id) { continue; }
                    } else { continue; }
                    if frame.frame_id <= start_frame_id { continue; }
                    if best.map_or(true, |b| frame.frame_id > b) {
                        best = Some(frame.frame_id);
                    }
                }
            }
        }
    }
    best
}

/// Move focus to the next non-minimized frame in the active scene (wrapping).
pub(crate) unsafe fn focus_next_frame() {
    let current_fid = selected_frame_id().unwrap_or(0);
    if let Some(next_fid) = next_frame_in_scene(current_fid, true) {
        if let Some(sid) = active_surface_for_frame(next_fid) {
            if try_set_focus(sid) {
                static mut FOCUS_NEXT_FRAME_BUDGET: u32 = 4;
                let b = &mut FOCUS_NEXT_FRAME_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[shell.shortcut.focus_next_frame] frame={}", next_fid); }
            }
        }
    }
}

/// Move focus to the previous non-minimized frame in the active scene (wrapping).
pub(crate) unsafe fn focus_prev_frame() {
    let current_fid = selected_frame_id().unwrap_or(MAX_FRAMES as u32);
    if let Some(prev_fid) = next_frame_in_scene(current_fid, false) {
        if let Some(sid) = active_surface_for_frame(prev_fid) {
            if try_set_focus(sid) {
                static mut FOCUS_PREV_FRAME_BUDGET: u32 = 4;
                let b = &mut FOCUS_PREV_FRAME_BUDGET;
                if *b > 0 { *b -= 1; serial_println!("[shell.shortcut.focus_prev_frame] frame={}", prev_fid); }
            }
        }
    }
}

/// Switch to the next tab in the focused frame (wraps around).
/// Does nothing if only one tab is present.
pub(crate) unsafe fn focus_next_tab() {
    let fid = match selected_frame_id() {
        Some(f) => f,
        None => return,
    };
    let frame = match FRAMES.iter().find_map(|f| {
        if let Some(fr) = f { if fr.frame_id == fid { Some(fr) } else { None } } else { None }
    }) {
        Some(fr) => fr,
        None => return,
    };
    if frame.tab_count <= 1 { return; }
    let next_tab = (frame.active_tab as u32 + 1) % frame.tab_count as u32;
    // Drop the borrow before calling switch_to_tab (which mutates FRAMES).
    drop(frame);
    if switch_to_tab(fid, next_tab) {
        static mut FOCUS_NEXT_TAB_BUDGET: u32 = 4;
        let b = &mut FOCUS_NEXT_TAB_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.shortcut.focus_next_tab] frame={} tab={}", fid, next_tab); }
    }
}

/// Switch to the previous tab in the focused frame (wraps around).
/// Does nothing if only one tab is present.
pub(crate) unsafe fn focus_prev_tab() {
    let fid = match selected_frame_id() {
        Some(f) => f,
        None => return,
    };
    let frame = match FRAMES.iter().find_map(|f| {
        if let Some(fr) = f { if fr.frame_id == fid { Some(fr) } else { None } } else { None }
    }) {
        Some(fr) => fr,
        None => return,
    };
    if frame.tab_count <= 1 { return; }
    let prev_tab = if frame.active_tab == 0 { frame.tab_count - 1 } else { frame.active_tab - 1 };
    drop(frame);
    if switch_to_tab(fid, prev_tab as u32) {
        static mut FOCUS_PREV_TAB_BUDGET: u32 = 4;
        let b = &mut FOCUS_PREV_TAB_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.shortcut.focus_prev_tab] frame={} tab={}", fid, prev_tab); }
    }
}

/// Toggle minimize/restore for the frame containing the focused surface.
/// If minimized → restore. If not minimized → minimize.
/// Returns true if state changed.
pub(crate) unsafe fn toggle_minimize_focused_frame() -> bool {
    let fid = match selected_frame_id() {
        Some(f) => f,
        None => return false,
    };
    if frame_is_minimized(fid) {
        restore_minimized_frame(fid)
    } else {
        minimize_frame(fid)
    }
}

/// Toggle zoom/unzoom for the frame containing the focused surface.
/// Returns true if state changed.
pub(crate) unsafe fn toggle_zoom_focused_frame() -> bool {
    let fid = match selected_frame_id() {
        Some(f) => f,
        None => return false,
    };
    toggle_zoom_frame(fid)
}

/// Close the focused frame's active tab (or entire frame if last tab).
/// Falls back to close_surface_from_frame_light on the active surface.
/// Safe: only destroys closeable surfaces, clears focus, tombstones.
pub(crate) unsafe fn close_focused_tab_or_frame_safe() -> bool {
    let fid = match selected_frame_id() {
        Some(f) => f,
        None => return false,
    };
    let sid = match active_surface_for_frame(fid) {
        Some(s) => s,
        None => return false,
    };
    if is_closeable_surface(sid) {
        close_surface_from_frame_light(sid)
    } else {
        false
    }
}


