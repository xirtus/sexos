// SPDX-License-Identifier: GPL-3.0-only
//! Mesh fact ring and graph.
use crate::*;

// Shell-local fact ring for topology/relationship data. Replaces proof-marker-only
// diagnostics with real bounded Mesh fact memory. No Mesh PD, no IPC/ABI changes,
// no rendering.
// See docs/handoff/J6_MESH_OBJECT_LINKS_V1.md
// See docs/handoff/N2_MESH_SHELL_LOCAL_FACT_RING_V1.md

/// Kinds of Mesh facts stored in the shell-local fact ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum MeshFactKind {
    /// A Linen object was linked to a Quil buffer.
    ObjectLinkedToBuffer = 0,
}

/// A single Mesh fact record stored in the shell-local ring buffer.
/// Fixed-size scalars only. No pointers, no strings, no heap.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct MeshFact {
    /// Monotonic fact ID (incremented per stored fact).
    pub(crate) fact_id: u64,
    /// Fact kind (V1: only ObjectLinkedToBuffer).
    pub(crate) kind: MeshFactKind,
    /// Primary subject ID (Linen object_id for ObjectLinkedToBuffer).
    pub(crate) subject_id: u64,
    /// Primary object ID (Quil buffer_id for ObjectLinkedToBuffer).
    pub(crate) object_id: u64,
    /// Secondary reference (linked_surface_id for ObjectLinkedToBuffer).
    pub(crate) ref_id: u64,
    /// Monotonic counter for ordering (MESH_FACT_WRITE_INDEX at write time).
    pub(crate) sequence: u64,
}

/// Capacity of the Mesh fact ring buffer (power of 2 for efficient modulo).
const MESH_FACT_RING_CAP: usize = 32;
/// Ring buffer of Mesh facts. Index = write_index % MESH_FACT_RING_CAP.
static mut MESH_FACTS: [Option<MeshFact>; MESH_FACT_RING_CAP] = [None; MESH_FACT_RING_CAP];
/// Next write index into the ring (monotonic, wraps via modulo).
static mut MESH_FACT_WRITE_INDEX: u64 = 0;
/// Global fact sequence counter (incremented per written fact).
static mut MESH_FACT_SEQUENCE: u64 = 0;

/// Write a Mesh fact into the shell-local fact ring.
/// Overwrites oldest entry when ring is full. Emits proof markers.
unsafe fn mesh_record_fact(kind: MeshFactKind, subject_id: u64, object_id: u64, ref_id: u64) {
    let idx = (MESH_FACT_WRITE_INDEX as usize) % MESH_FACT_RING_CAP;
    let seq = MESH_FACT_SEQUENCE;
    MESH_FACT_SEQUENCE += 1;
    let prev = MESH_FACTS[idx].replace(MeshFact {
        fact_id: seq,
        kind,
        subject_id,
        object_id,
        ref_id,
        sequence: MESH_FACT_WRITE_INDEX,
    });
    MESH_FACT_WRITE_INDEX += 1;
    if prev.is_some() {
        serial_println!("[mesh.fact.overwrite] idx={} prev_fact_id={}",
            idx, prev.unwrap().fact_id);
    }
    serial_println!("[mesh.fact.write] idx={} fact_id={} kind={:?} subject_id={} object_id={} ref_id={}",
        idx, seq, kind, subject_id, object_id, ref_id);
    serial_println!("[mesh.fact.done] count={} fact_id={}",
        core::cmp::min(MESH_FACT_WRITE_INDEX as usize, MESH_FACT_RING_CAP), seq);
    // N4: Live refresh Mesh fact list if Mesh surface is visible.
    if mesh_is_visible_in_active_scene() {
        serial_println!("[mesh.render.refresh] reason=visible_after_fact kind={:?}", kind);
        mesh_render_fact_list();
    }
}

/// Return the number of Mesh facts currently in the ring.
unsafe fn mesh_fact_count() -> usize {
    let total = MESH_FACT_WRITE_INDEX;
    if total == 0 { return 0; }
    core::cmp::min(total as usize, MESH_FACT_RING_CAP)
}

/// Iterate Mesh facts from newest to oldest, calling `f` for each.
/// Read-only. Does not mutate the ring. Bounded by MESH_FACT_RING_CAP.
unsafe fn mesh_for_each_fact<F>(mut f: F) where F: FnMut(&MeshFact) {
    let total = MESH_FACT_WRITE_INDEX;
    let count = mesh_fact_count();
    if count == 0 { return; }
    // Newest-first: iterate backwards from (total-1) % cap.
    let start = (total as usize).wrapping_sub(1) % MESH_FACT_RING_CAP;
    for i in 0..count {
        let idx = (start + MESH_FACT_RING_CAP - i) % MESH_FACT_RING_CAP;
        if let Some(ref fact) = MESH_FACTS[idx] {
            f(fact);
        }
    }
}

/// Scan the Quil buffer table and emit diagnostic link facts for Mesh.
///
/// For each buffer with a non-zero linen_object_ref:
/// - If the referenced LinenObject exists, emit a [mesh.object_link.row] proof
///   marker AND record an ObjectLinkedToBuffer fact in the shell-local ring.
/// - If the referenced LinenObject is missing (stale ref), emit a
///   [mesh.object_link.reject.missing_object] marker. No fact recorded.
///
/// Link facts are IDs and kind names only — no object contents, no file paths,
/// no raw pointers, no authority mutation.
pub(crate) unsafe fn mesh_emit_linen_quil_links() {
    serial_println!("[mesh.object_link.start]");
    let mut link_count: usize = 0;
    let mut stale_count: usize = 0;
    for slot in QUIL_BUFFERS.iter() {
        if let Some(buf) = slot {
            if buf.linen_object_ref != 0 {
                let obj = linen_object_by_id(buf.linen_object_ref);
                match obj {
                    Some(o) => {
                        serial_println!(
                            "[mesh.object_link.row] object_id={} object_kind={} buffer_id={} buffer_kind={} surface_id={}",
                            o.object_id,
                            linen_object_kind_name(o.kind),
                            buf.buffer_id,
                            quil_buffer_kind_name(buf.kind),
                            buf.linked_surface_id,
                        );
                        // Record fact in shell-local ring for valid links only.
                        mesh_record_fact(
                            MeshFactKind::ObjectLinkedToBuffer,
                            o.object_id,
                            buf.buffer_id,
                            buf.linked_surface_id,
                        );
                        link_count += 1;
                    }
                    None => {
                        serial_println!(
                            "[mesh.object_link.reject.missing_object] buffer_id={} linen_object_ref={}",
                            buf.buffer_id,
                            buf.linen_object_ref,
                        );
                        stale_count += 1;
                    }
                }
            }
        }
    }
    serial_println!("[mesh.object_link.done] links={} stale={}", link_count, stale_count);
}

/// Derive a deterministic row color from a Mesh fact.
/// For ObjectLinkedToBuffer, derives color from the linked Linen object's kind.
/// Falls back to Mesh amber diagnostic color if object is not found.
unsafe fn mesh_fact_row_color(fact: &MeshFact) -> u32 {
    match fact.kind {
        MeshFactKind::ObjectLinkedToBuffer => {
            if let Some(obj) = linen_object_by_id(fact.subject_id) {
                linen_kind_color(obj.kind)
            } else {
                0x00383010 // Mesh amber fallback
            }
        }
    }
}

/// Returns true if the Mesh placeholder surface is currently visible
/// in the active scene (frame exists, not minimized, surface alive).
pub(crate) unsafe fn mesh_is_visible_in_active_scene() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == MESH_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_HIDDEN_FLAGS) == 0
            {
                if let Some(sid) = active_surface_for_frame(MESH_FRAME_ID) {
                    if surface_is_alive(sid) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Render the Mesh fact ring as row fill rects inside the Mesh placeholder surface.
/// Uses existing multi-rect pattern (header + fact rows). Read-only over ring.
pub(crate) unsafe fn mesh_render_fact_list() {
    let w = SURFACE_202_W;
    let h = SURFACE_202_H;
    if w == 0 || h == 0 { return; }

    // Clamp selected row to valid range after ring changes.
    let visible = mesh_visible_fact_count();
    if visible == 0 {
        MESH_SELECTED_ROW = 0;
    } else if MESH_SELECTED_ROW >= visible {
        let old = MESH_SELECTED_ROW;
        MESH_SELECTED_ROW = visible.wrapping_sub(1);
        serial_println!("[mesh.selection.repair] old={} new={} count={}", old, MESH_SELECTED_ROW, visible);
    }
    serial_println!("[mesh.selection.current] row={} visible={}", MESH_SELECTED_ROW, visible);

    serial_println!("[mesh.fact_list.render] w={} h={} count={}", w, h, mesh_fact_count());

    // Draw header bar at top of surface (rect_index=0).
    // arg2 format: (rect_index<<56)|(color_rgb<<32)|(sh<<16)|sw
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_MESH,
        (0u64 << 32) | 0u64,  // position (0,0)
        ((MESH_PLACEHOLDER_COLOR as u64) << 32)
            | ((MESH_LIST_HEADER_H as u64) << 16)
            | w as u64);

    // Emit row markers and visual fill rects, newest-first.
    let mut rows_emitted: u8 = 0;
    let mut rects_sent: u8 = 0;
    mesh_for_each_fact(|fact| {
        if rows_emitted >= MESH_LIST_ROW_RECTS {
            serial_println!("[mesh.fact_list.skip] fact_id={} reason=max_rows", fact.fact_id);
            return;
        }
        serial_println!("[mesh.fact_list.row] fact_id={} kind={:?} subject_id={} object_id={} ref_id={}",
            fact.fact_id, fact.kind, fact.subject_id, fact.object_id, fact.ref_id);

        // Send visual row rect if within fill-rect slot budget (slots 1-7; slot 0 = header).
        if rows_emitted < MESH_LIST_ROW_RECTS {
            let rect_index = (rows_emitted as u64 + 1) & 0xF;
            let row_y = MESH_LIST_HEADER_H
                + rows_emitted as u32 * (MESH_LIST_ROW_H + MESH_LIST_ROW_GAP);
            let base_color = mesh_fact_row_color(fact);
            let row_color = if rows_emitted == MESH_SELECTED_ROW {
                let highlighted = mesh_selected_row_highlight(base_color);
                serial_println!("[mesh.selection_visual.row] fact_id={} index={} base={:#010x} highlight={:#010x}",
                    fact.fact_id, rows_emitted, base_color, highlighted);
                highlighted
            } else {
                base_color
            };
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_MESH,
                (row_y as u64) << 32 | 0u64,
                (rect_index << 56)
                    | ((row_color as u64) << 32)
                    | ((MESH_LIST_ROW_H as u64) << 16)
                    | w as u64);
            serial_println!("[mesh.row_visual.rect] index={} fact_id={} kind={:?} color={:#010x}",
                rect_index, fact.fact_id, fact.kind, row_color);
            rects_sent += 1;
        } else {
            serial_println!("[mesh.row_visual.skip] fact_id={} reason=rect_budget", fact.fact_id);
        }
        rows_emitted += 1;
    });
    serial_println!("[mesh.fact_list.done] count={} rows={} rects={}", mesh_fact_count(), rows_emitted, rects_sent);
}

/// MESH_READONLY_PD_GRAPH_V1: render a read-only PD/app surface list as text
/// on the shell-owned Mesh surface (sid 202). Data comes from the existing
/// shell frame/registry model (frame_for_surface + FRAME_FLAG_MINIMIZED +
/// FOCUSED_SURFACE_ID) — no new IPC, no kernel queries, no writes back.
/// 6 lines x 20 chars = 120 bytes, fits sexdisplay's 128-byte text_buf;
/// uppercase only (5x7 glyph coverage ends at 0x5A).
pub(crate) unsafe fn mesh_render_pd_graph() {
    const ROW_W: usize = 20;
    const ROWS: usize = 6;
    let mut buf = [b' '; ROW_W * ROWS];

    // Row state from the live frame model: V=visible frame, M=minimized,
    // -=no frame in any scene. Focus column: F when sid holds keyboard focus.
    let state_char = |sid: u64| -> u8 {
        match frame_for_surface(sid) {
            Some(fid) => {
                for f in FRAMES.iter() {
                    if let Some(frame) = f {
                        if frame.frame_id == fid {
                            return if (frame.flags & FRAME_FLAG_MINIMIZED) != 0 {
                                b'M'
                            } else {
                                b'V'
                            };
                        }
                    }
                }
                b'-'
            }
            None => b'-',
        }
    };

    buf[0..11].copy_from_slice(b"PD GRAPH RO");
    let rows: [(&[u8], u64); 5] = [
        (b"SPINDLE", SURFACE_ID_SPINDLE),
        (b"QUIL", SURFACE_ID_QUIL),
        (b"LINEN", SURFACE_ID_LINEN),
        (b"MESH", SURFACE_ID_MESH),
        (b"BELL", SURFACE_ID_BELL_PLACEHOLDER),
    ];
    for (i, (name, sid)) in rows.iter().enumerate() {
        let base = (i + 1) * ROW_W;
        let n = name.len().min(8);
        buf[base..base + n].copy_from_slice(&name[..n]);
        // 3-digit sid at col 8.
        buf[base + 8] = b'0' + ((sid / 100) % 10) as u8;
        buf[base + 9] = b'0' + ((sid / 10) % 10) as u8;
        buf[base + 10] = b'0' + (sid % 10) as u8;
        buf[base + 12] = state_char(*sid);
        buf[base + 14] = if FOCUSED_SURFACE_ID == *sid { b'F' } else { b'-' };
    }

    pdx_call(SLOT_DISPLAY, sex_pdx::OP_TEXT_CLEAR, SURFACE_ID_MESH, 0, 0);
    let (drawn, ok) = shell_draw_text(SURFACE_ID_MESH, &buf, 0x00E8FFFF);
    serial_println!("[mesh.pd_graph.render.ok] rows={} bytes={} ok={}",
        ROWS, drawn, ok as u8);
}

/// Count facts visible in the Mesh list (capped at MESH_LIST_ROW_RECTS).
pub(crate) unsafe fn mesh_visible_fact_count() -> u8 {
    let count = mesh_fact_count();
    if count == 0 { return 0; }
    core::cmp::min(count as u8, MESH_LIST_ROW_RECTS)
}

/// Brighten a 0x00RRGGBB color for selected row highlighting.
/// Adds 0x40 (~25%) to each RGB component with per-channel clamping.
fn mesh_selected_row_highlight(color: u32) -> u32 {
    let r = core::cmp::min(((color >> 16) & 0xFF).wrapping_add(0x40), 0xFF);
    let g = core::cmp::min(((color >> 8) & 0xFF).wrapping_add(0x40), 0xFF);
    let b = core::cmp::min((color & 0xFF).wrapping_add(0x40), 0xFF);
    (r << 16) | (g << 8) | b
}

/// Advance Mesh selection to the next visible fact row. Wraps around.
pub(crate) unsafe fn mesh_select_next_row() {
    let count = mesh_visible_fact_count();
    if count <= 1 {
        serial_println!("[mesh.selection.reject] reason=single_or_empty count={}", count);
        return;
    }
    let current = MESH_SELECTED_ROW;
    let next = if current + 1 >= count { 0 } else { current + 1 };
    MESH_SELECTED_ROW = next;
    serial_println!("[mesh.selection.next] prev={} next={}", current, next);
    mesh_render_fact_list();
}

/// Move Mesh selection to the previous visible fact row. Wraps around.
pub(crate) unsafe fn mesh_select_prev_row() {
    let count = mesh_visible_fact_count();
    if count <= 1 {
        serial_println!("[mesh.selection.reject] reason=single_or_empty count={}", count);
        return;
    }
    let current = MESH_SELECTED_ROW;
    let prev = if current == 0 { count - 1 } else { current - 1 };
    MESH_SELECTED_ROW = prev;
    serial_println!("[mesh.selection.prev] prev={} next={}", current, prev);
    mesh_render_fact_list();
}

/// Return a copy of the Mesh fact at the currently selected visible row.
/// Iterates the ring newest-first (same order as mesh_for_each_fact)
/// to map MESH_SELECTED_ROW to the corresponding fact. Returns None if
/// the ring is empty or the selected index has no fact.
pub(crate) unsafe fn mesh_selected_fact_snapshot() -> Option<MeshFact> {
    let total = MESH_FACT_WRITE_INDEX;
    let count = mesh_fact_count();
    if count == 0 { return None; }
    let start = (total as usize).wrapping_sub(1) % MESH_FACT_RING_CAP;
    for i in 0..count {
        let idx = (start + MESH_FACT_RING_CAP - i) % MESH_FACT_RING_CAP;
        if let Some(fact) = MESH_FACTS[idx] {
            if (i as u8) == MESH_SELECTED_ROW {
                return Some(fact);
            }
        }
    }
    None
}

/// Emit proof markers for the currently selected Mesh fact.
/// Returns true if a valid fact was found and proof markers emitted.
/// Returns false if rejected (not focused, no fact).
/// No action, no ack, no delete, no Mesh PD. Proof-marker-only stub.
pub(crate) unsafe fn mesh_emit_selected_fact_detail_proof() -> bool {
    if FOCUSED_SURFACE_ID != SURFACE_ID_MESH {
        serial_println!("[mesh.detail.reject] reason=not_focused");
        return false;
    }
    let fact = match mesh_selected_fact_snapshot() {
        Some(f) => f,
        None => {
            serial_println!("[mesh.detail.reject] reason=no_fact");
            return false;
        }
    };
    serial_println!("[mesh.detail.open] fact_id={} kind={:?}", fact.fact_id, fact.kind);
    match fact.kind {
        MeshFactKind::ObjectLinkedToBuffer => {
            serial_println!("[mesh.detail.fact] fact_id={} kind=ObjectLinkedToBuffer subject_id={} object_id={} ref_id={}",
                fact.fact_id, fact.subject_id, fact.object_id, fact.ref_id);
            serial_println!("[mesh.detail.object_link] subject_id={} object_id={} ref_id={}",
                fact.subject_id, fact.object_id, fact.ref_id);
        }
    }
    serial_println!("[mesh.detail.done] fact_id={}", fact.fact_id);
    true
}

/// N11: Focus Linen surface and select the object referenced by a Mesh fact.
/// Only the subject_id (Linen object_id) from ObjectLinkedToBuffer facts is used.
/// No buffer creation, no linking, no Collar gate.
pub(crate) unsafe fn mesh_focus_linen_at_selected_fact(fact: &MeshFact) {
    serial_println!("[mesh.action.focus_linen] subject_id={}", fact.subject_id);
    open_linen_in_active_scene();
    SELECTED_LINEN_OBJECT_ID = fact.subject_id;
    // Redundant paint removed: open_linen_in_active_scene() already calls
    // linen_paint_surface_fast() which renders the Linen surface.
    serial_println!("[linen.open.nonblocking] path=mesh_detail ok=1 reason=no_redundant_paint");
}

/// Header bar height for the Mesh fact list, in pixels.
const MESH_LIST_HEADER_H: u32 = 28;
/// Height of each fact row in the Mesh list, in pixels.
const MESH_LIST_ROW_H: u32 = 26;
/// Gap between row fill rects in the Mesh list, in pixels.
const MESH_LIST_ROW_GAP: u32 = 2;
/// Max rows with visual fill rects. Header takes rect_index=0; rows get 1-7.
const MESH_LIST_ROW_RECTS: u8 = 7;
