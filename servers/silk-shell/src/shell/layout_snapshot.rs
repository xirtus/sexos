// SPDX-License-Identifier: GPL-3.0-only
//! Layout snapshot: capture, validate and restore.
use crate::*;

// ── Scene Layout Snapshot (SCENE_PERSISTENCE_V1A) ─────────────────────────
// In-memory snapshot/restore for Scene layout. NO disk, NO sexstore, NO filesystem.
// Lives only in static memory for the current boot/session.
// Versioned fixed-size structs with bounded arrays and XOR checksum validation.

/// Magic bytes: "SC" (Scene Capture)
const SNAP_MAGIC: u8 = b'S'; // 0x53 — 'S' for Scene snapshot
/// Snapshot format version.
const SNAP_VERSION: u8 = 0x01;

/// Per-frame data in a snapshot. Fixed-size, no heap.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct FrameSnapshot {
    /// 0 = slot empty/invalid; 1 = valid entry.
    pub(crate) present: u8,
    pub(crate) frame_id: u32,
    pub(crate) scene_id: u8,
    pub(crate) active_tab: u8,
    pub(crate) tab_count: u8,
    pub(crate) flags: u32,
    pub(crate) normal_x: i32,
    pub(crate) normal_y: i32,
    pub(crate) normal_w: u32,
    pub(crate) normal_h: u32,
    /// Surface IDs for each tab (only first tab_count entries valid on restore).
    pub(crate) tab_surfaces: [u64; MAX_TABS_PER_FRAME as usize],
}

/// Top-level snapshot: versioned, fixed-size, checksummed.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct SceneLayoutSnapshot {
    pub(crate) magic: u8,
    pub(crate) version: u8,
    pub(crate) active_scene: u8,
    pub(crate) frame_count: u8,
    /// XOR checksum of all bytes in the struct (magic..checksum excluded from XOR).
    pub(crate) checksum: u8,
    /// Padding to ensure deterministic layout (reserved, zero).
    pub(crate) _reserved: [u8; 3],
    pub(crate) frames: [FrameSnapshot; MAX_FRAMES],
}

/// Global snapshot storage — single copy, no queue, no history.
static mut SCENE_SNAPSHOT: SceneLayoutSnapshot = SceneLayoutSnapshot {
    magic: 0,
    version: 0,
    active_scene: 0,
    frame_count: 0,
    checksum: 0,
    _reserved: [0u8; 3],
    frames: [FrameSnapshot {
        present: 0, frame_id: 0, scene_id: 0, active_tab: 0, tab_count: 0,
        flags: 0, normal_x: 0, normal_y: 0, normal_w: 0, normal_h: 0,
        tab_surfaces: [0u64; MAX_TABS_PER_FRAME as usize],
    }; MAX_FRAMES],
};

/// Compute XOR checksum over the layout fields of a SceneLayoutSnapshot.
/// Skips the checksum byte itself (offset 4). Used for validate-after-restore
/// and defensive integrity checks.
fn snap_compute_checksum(snap: &SceneLayoutSnapshot) -> u8 {
    let ptr = snap as *const SceneLayoutSnapshot as *const u8;
    let len = core::mem::size_of::<SceneLayoutSnapshot>();
    let mut chk: u8 = 0u8;
    for i in 0..len {
        // Skip the checksum byte at offset 4.
        if i == 4 { continue; }
        chk ^= unsafe { *ptr.add(i) };
    }
    chk
}

/// Capture current FRAMES layout into the global SCENE_SNAPSHOT.
/// Called after layout mutations to keep the snapshot current.
pub(crate) unsafe fn snap_capture_layout() {
    let snap = &mut SCENE_SNAPSHOT;
    snap.magic = SNAP_MAGIC;
    snap.version = SNAP_VERSION;
    snap.active_scene = ACTIVE_SCENE_IDX;
    snap._reserved = [0u8; 3];

    let mut fcount: u8 = 0;
    for (i, f_opt) in FRAMES.iter().enumerate() {
        let fs = &mut snap.frames[i];
        if let Some(frame) = f_opt {
            fs.present = 1;
            fs.frame_id = frame.frame_id;
            fs.scene_id = frame.scene_id;
            fs.active_tab = frame.active_tab;
            fs.tab_count = frame.tab_count;
            fs.flags = frame.flags;
            fs.normal_x = frame.normal_x;
            fs.normal_y = frame.normal_y;
            fs.normal_w = frame.normal_w;
            fs.normal_h = frame.normal_h;
            // Copy tab surface IDs (only valid entries).
            for t in 0..MAX_TABS_PER_FRAME as usize {
                fs.tab_surfaces[t] = match &frame.tabs[t] {
                    Some(tab) => tab.surface_id,
                    None => 0u64,
                };
            }
            fcount += 1;
        } else {
            fs.present = 0;
            fs.frame_id = 0;
            fs.scene_id = 0;
            fs.active_tab = 0;
            fs.tab_count = 0;
            fs.flags = 0;
            fs.normal_x = 0;
            fs.normal_y = 0;
            fs.normal_w = 0;
            fs.normal_h = 0;
            for t in 0..MAX_TABS_PER_FRAME as usize {
                fs.tab_surfaces[t] = 0u64;
            }
        }
    }
    snap.frame_count = fcount;
    snap.checksum = snap_compute_checksum(snap);
}

/// Validate a SceneLayoutSnapshot: magic, version, counts, checksum.
/// Returns true if the snapshot is structurally valid.
/// Does NOT validate surface liveness — that is done in snap_restore_layout.
fn snap_validate(snap: &SceneLayoutSnapshot) -> bool {
    if snap.magic != SNAP_MAGIC { return false; }
    if snap.version != SNAP_VERSION { return false; }
    if snap.frame_count as usize > MAX_FRAMES { return false; }
    if snap.active_scene as usize >= WORKSPACE_COUNT as usize { return false; }
    // Verify each present frame has valid tab_count and flags.
    for i in 0..snap.frame_count as usize {
        let fs = &snap.frames[i];
        if fs.present == 0 { continue; }
        if fs.tab_count as usize > MAX_TABS_PER_FRAME as usize { return false; }
        if fs.active_tab as usize >= fs.tab_count as usize { return false; }
        // Flags must not contain reserved bits (only MINIMIZED | ZOOMED | TOP_BAR).
        let known_flags = FRAME_FLAG_MINIMIZED | FRAME_FLAG_PARKED | FRAME_FLAG_ZOOMED | FRAME_FLAG_TOP_BAR | FRAME_FLAG_FLOATING | FRAME_FLAG_SCRATCH;
        if fs.flags & !known_flags != 0 { return false; }
    }
    // Verify checksum.
    if snap.checksum != snap_compute_checksum(snap) { return false; }
    true
}

/// Restore FRAMES and ACTIVE_SCENE_IDX from a validated snapshot.
/// Safe: skips tombstoned/dead surfaces, clamps geometry, clears invalid state.
/// If snapshot is invalid, returns false and leaves current layout unchanged.
unsafe fn snap_restore_layout() -> bool {
    let snap = &SCENE_SNAPSHOT;
    if !snap_validate(snap) {
        static mut SNAP_RESTORE_REJECT_BUDGET: u32 = 1;
        let b = &mut SNAP_RESTORE_REJECT_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.snapshot.restore.reject] reason=invalid"); }
        return false;
    }

    let mut restored_count: u8 = 0;
    for i in 0..MAX_FRAMES {
        let fs = &snap.frames[i];
        if fs.present == 0 {
            FRAMES[i] = None;
            continue;
        }
        // Build tabs array: skip tombstoned/dead surfaces.
        let mut tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] = [None; MAX_TABS_PER_FRAME as usize];
        let mut valid_count: u8 = 0;
        for t in 0..fs.tab_count as usize {
            let sid = fs.tab_surfaces[t];
            if sid == 0 { continue; }
            if is_tombstoned(sid) { continue; }
            if !surface_is_alive(sid) { continue; }
            tabs[valid_count as usize] = Some(ShellTab { surface_id: sid, title_id: 0, flags: 0 });
            valid_count += 1;
        }
        if valid_count == 0 { continue; } // skip frame with no valid tabs

        // Clamp geometry using existing helpers.
        let (cx, cy) = clamp_position(fs.normal_x.max(0), fs.normal_y.max(0), fs.normal_w.max(1), fs.normal_h.max(1));
        let (cw, ch) = clamp_surface_size(cx, cy, fs.normal_w.max(1), fs.normal_h.max(1));

        FRAMES[i] = Some(ShellFrame {
            frame_id: fs.frame_id,
            active_tab: fs.active_tab.min(valid_count - 1),
            tab_count: valid_count,
            tabs,
            scene_id: fs.scene_id.min(WORKSPACE_COUNT - 1),
            flags: fs.flags & (FRAME_FLAG_MINIMIZED | FRAME_FLAG_PARKED | FRAME_FLAG_ZOOMED | FRAME_FLAG_TOP_BAR),
            normal_x: cx,
            normal_y: cy,
            normal_w: cw,
            normal_h: ch,
        });
        restored_count += 1;
    }

    if restored_count == 0 {
        static mut SNAP_RESTORE_EMPTY_BUDGET: u32 = 1;
        let b = &mut SNAP_RESTORE_EMPTY_BUDGET;
        if *b > 0 { *b -= 1; serial_println!("[shell.snapshot.restore.reject] reason=no_valid_frames"); }
        return false;
    }

    // Restore active scene.
    ACTIVE_SCENE_IDX = snap.active_scene;
    // Notify silkbar of active scene.
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_WORKSPACE_ACTIVE, ACTIVE_SCENE_IDX as u64, 0, 0);

    // Sync visibility: show surfaces in active scene, hide others.
    sync_scene_visibility();

    // Clear stale focus/hover/drag.
    clear_focus_if_dead();
    clear_focus_if_wrong_scene();
    clear_drag_if_dead();
    clear_drag_if_wrong_scene();
    clear_hover_if_wrong_scene();

    // Re-tile visible frames.
    tile_active_scene_frames();

    static mut SNAP_RESTORE_OK_BUDGET: u32 = 1;
    let b = &mut SNAP_RESTORE_OK_BUDGET;
    if *b > 0 { *b -= 1; serial_println!("[shell.snapshot.restore.ok] frames={} scene={}",
        restored_count, ACTIVE_SCENE_IDX); }
    true
}
