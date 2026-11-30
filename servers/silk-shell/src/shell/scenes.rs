// SPDX-License-Identifier: GPL-3.0-only
//! Workspaces (scenes): switch, flags and labels.
use crate::*;

/// Index of the WarmTint bundle (amber/copper).
const ACCENT_WARM: u8    = 1;
/// Index of the CoolTint bundle (icy blue).
const ACCENT_COOL: u8    = 2;
/// Index of the CoralTint bundle (pink/coral).
const ACCENT_CORAL: u8   = 3;
/// Index of the GoldTint bundle (gold).
const ACCENT_GOLD: u8    = 4;

// ── Atlas Capture ─────────────────────────────────────────────────────────────

/// Build a default fixed-size label for a scene index.
/// V1: "Scene N" padded with zeros. Future: user-settable labels.
fn atlas_default_label(scene_id: u32) -> [u8; ATLAS_LABEL_LEN] {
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
unsafe fn scene_accent_token(scene_id: u8) -> u8 {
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
unsafe fn scene_is_pinned(scene_id: u8) -> bool {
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
unsafe fn scene_label_token(scene_id: u8) -> [u8; ATLAS_LABEL_LEN] {
    let idx = scene_id as usize;
    if idx >= ATLAS_MAX_SCENES {
        static mut SETTINGS_REJECT_BUDGET: u32 = 8;
        let b = &mut SETTINGS_REJECT_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[atlas.scene.settings.reject] fn=label id={}", scene_id); }
        return [0u8; ATLAS_LABEL_LEN];
    }
    SCENES[idx].label
}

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
