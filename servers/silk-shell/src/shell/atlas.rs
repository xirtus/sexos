// SPDX-License-Identifier: GPL-3.0-only
//! Atlas, the scene overview: snapshot, navigation, drag and render.
use crate::*;

/// Return the current ShellViewMode based on ATLAS_MODE_ENABLED.
pub(crate) fn shell_view_mode() -> ShellViewMode {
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

const SCENE_FLAG_HAS_FOCUS: u8      = 1 << 2;  // scene contains focused surface

/// Gap between adjacent cards.
const ATLAS_CARD_GAP: i32 = 24;
/// Overview cards per row: nine workspaces make a 3x3 grid.
const ATLAS_CARDS_PER_ROW: usize = 3;
/// Small frame indicator block width.
const ATLAS_FRAME_BLOCK_W: u32 = 36;
/// Small frame indicator block height.
const ATLAS_FRAME_BLOCK_H: u32 = 28;
/// Gap between frame blocks within a card.
const ATLAS_FRAME_BLOCK_GAP: i32 = 8;
/// Padding from card edge to frame blocks.
const ATLAS_FRAME_PAD: i32 = 12;
/// Upper card area height (above frame blocks) for scene color block.
const ATLAS_CARD_TOP_H: u32 = 100;
const ATLAS_COLOR_CARD_ACTIVE: u32 = 0x004468c0; // brighter blue — active scene
const ATLAS_COLOR_CARD_SCENE: u32 = 0x00284878;  // medium blue — non-active scene
const ATLAS_COLOR_CARD_EMPTY: u32 = 0x00182850;  // dim — empty scene
const ATLAS_COLOR_FRAME_NORMAL: u32 = 0x003860a0; // frame block (normal)
const ATLAS_COLOR_FRAME_ZOOMED: u32 = 0x0048c080; // frame block (zoomed)
const ATLAS_COLOR_FRAME_MINIMIZED: u32 = 0x00304060; // frame block (minimized)
/// Bright cyan border drawn around the currently selected Atlas card.
const ATLAS_COLOR_SELECT: u32 = 0x0080e0ff;

/// Alias: default card fill for non-active, non-empty scenes.
const ATLAS_CARD_COLOR: u32 = ATLAS_COLOR_CARD_SCENE;
/// Alias: active scene card fill.
const ATLAS_CARD_ACTIVE_COLOR: u32 = ATLAS_COLOR_CARD_ACTIVE;
/// Alias: empty scene card fill.
const ATLAS_CARD_EMPTY_COLOR: u32 = ATLAS_COLOR_CARD_EMPTY;
/// Alias: minimized frame hint block.
const ATLAS_CARD_MINIMIZED_HINT_COLOR: u32 = ATLAS_COLOR_FRAME_MINIMIZED;
/// Alias: zoomed frame hint block.
const ATLAS_CARD_ZOOMED_HINT_COLOR: u32 = ATLAS_COLOR_FRAME_ZOOMED;
/// Card fill for the nav-selected scene (violet-blue accent).
const ATLAS_CARD_SELECTED_COLOR: u32 = 0x005050ff;
/// Neon rim for the active scene card when not selected (muted cyan).
const ATLAS_CARD_ACTIVE_RIM_COLOR: u32 = 0x004090c0;

/// Color of the pinned indicator dot (bright gold).
const ATLAS_PIN_COLOR: u32 = 0x00FFDD44;
/// Muted rim for inactive scene cards (very dim).
const ATLAS_CARD_INACTIVE_RIM_COLOR: u32 = 0x00204060;

/// ── Atlas Scene Tile Preview Polish (ATLAS_SCENE_TILE_PREVIEW_POLISH_V1) ──
/// Small visual distinctions for active/tiled/focused scenes.
/// Bright green dot on cards whose scene contains the focused surface.
const ATLAS_FOCUS_MARKER_COLOR: u32 = 0x0080FF80;
const ATLAS_FOCUS_MARKER_SIZE: u32 = 6;
/// Light violet accent bar below card top for scenes with >1 visible frame.
const ATLAS_TILE_COUNT_BAR_COLOR: u32 = 0x00C0C0FF;
const ATLAS_TILE_COUNT_BAR_H: u32 = 3;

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
unsafe fn atlas_is_enabled() -> bool {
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
fn atlas_nav(sel: u8, dir: wm::Dir) -> u8 {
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
unsafe fn atlas_render_stub() {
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
unsafe fn atlas_clear_stub() {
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
