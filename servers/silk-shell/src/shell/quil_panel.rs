// SPDX-License-Identifier: GPL-3.0-only
//! Quil buffer table and list.
use crate::*;

/// Dynamic J4-created buffer IDs start here to avoid colliding with seed buffer IDs (1-6).
/// Seed buffers: 1-6 (manually curated, low namespace).
/// Dynamic buffers: QUIL_DYNAMIC_BUFFER_ID_BASE + object_id (high namespace, no overlap).
const QUIL_DYNAMIC_BUFFER_ID_BASE: u64 = 1000;

/// Maximum visible rows in the Quil buffer list placeholder UI.
const QUIL_LIST_MAX_ROWS: u8 = 8;
/// Header bar color: deep blue-purple, distinct from Linen teal-green header.
const QUIL_LIST_HEADER_COLOR: u32 = 0x00302E56;
/// Header bar height in pixels.
const QUIL_LIST_HEADER_H: u32 = 28;
/// Number of rows with visual accent bars (rect_indices 3-7 within MAX_RECTS=8).
const QUIL_LIST_ACCENT_BARS: u8 = 5;
/// Height of each buffer row in the list, in pixels.
const QUIL_LIST_ROW_H: u32 = 24;
/// Vertical gap between row fill rects, in pixels.
const QUIL_LIST_ROW_GAP: u32 = 2;
/// Background color for the Quil list area behind all rows.
const QUIL_LIST_BG_COLOR: u32 = 0x000C1420; // dark slate (matching Linen)
/// Width of the left accent bar per row, in pixels.
const QUIL_ACCENT_BAR_W: u32 = 5;

/// Seed buffers for initial Quil workspace. 6 buffers covering key kinds.
const QUIL_SEED_BUFFERS: [QuilBuffer; 6] = [
    QuilBuffer {
        buffer_id: 1,
        kind: QuilBufferKind::Code,
        state: QuilBufferState::Open,
        linen_object_ref: 0,
        project_id: 1,
        grant_ref: 0,
        linked_surface_id: SURFACE_ID_QUIL,
        flags: 0,
        display_name: "main.rs",
    },
    QuilBuffer {
        buffer_id: 2,
        kind: QuilBufferKind::Text,
        state: QuilBufferState::Open,
        linen_object_ref: 2,
        project_id: 1,
        grant_ref: 0,
        linked_surface_id: SURFACE_ID_QUIL,
        flags: 0,
        display_name: "Compositor Lifecycle Spec",
    },
    QuilBuffer {
        buffer_id: 3,
        kind: QuilBufferKind::DesignNote,
        state: QuilBufferState::Open,
        linen_object_ref: 0,
        project_id: 1,
        grant_ref: 0,
        linked_surface_id: 0,
        flags: 0,
        display_name: "Frame Tiling Design",
    },
    QuilBuffer {
        buffer_id: 4,
        kind: QuilBufferKind::BuildOutput,
        state: QuilBufferState::ReadOnly,
        linen_object_ref: 5,
        project_id: 1,
        grant_ref: 0,
        linked_surface_id: 0,
        flags: 0,
        display_name: "Current ISO Build",
    },
    QuilBuffer {
        buffer_id: 5,
        kind: QuilBufferKind::ReviewNote,
        state: QuilBufferState::Open,
        linen_object_ref: 0,
        project_id: 1,
        grant_ref: 0,
        linked_surface_id: 0,
        flags: 0,
        display_name: "Review: A7 Opcode Audit",
    },
    QuilBuffer {
        buffer_id: 6,
        kind: QuilBufferKind::AgentTask,
        state: QuilBufferState::Allocated,
        linen_object_ref: 0,
        project_id: 0,
        grant_ref: 0,
        linked_surface_id: 0,
        flags: 0,
        display_name: "Refactor tiling loop",
    },
];

/// Initialize the Quil buffer table with seed buffers.
/// Called once during boot. Emits proof markers for each seed buffer.
pub(crate) unsafe fn quil_buffer_table_init() {
    for (i, buf) in QUIL_SEED_BUFFERS.iter().enumerate() {
        if i < QUIL_MAX_BUFFERS {
            QUIL_BUFFERS[i] = Some(*buf);
            serial_println!("[quil.buffer.seed] id={} kind={} name={}", buf.buffer_id, buf.kind as u8, buf.display_name);
        }
    }
    serial_println!("[quil.buffer_table.init] count={}", QUIL_SEED_BUFFERS.len());
}

/// Return the number of Quil buffers currently in the table.
pub(crate) unsafe fn quil_buffer_count() -> usize {
    let mut count = 0;
    for slot in QUIL_BUFFERS.iter() {
        if slot.is_some() {
            count += 1;
        }
    }
    count
}

/// Find a Quil buffer by its buffer_id. Returns None if not found.
pub(crate) unsafe fn quil_buffer_by_id(id: u64) -> Option<QuilBuffer> {
    for slot in QUIL_BUFFERS.iter() {
        if let Some(buf) = slot {
            if buf.buffer_id == id {
                return Some(*buf);
            }
        }
    }
    None
}

/// Return a human-readable name for a QuilBufferKind.
pub(crate) fn quil_buffer_kind_name(kind: QuilBufferKind) -> &'static str {
    match kind {
        QuilBufferKind::Text => "Text",
        QuilBufferKind::Code => "Code",
        QuilBufferKind::DesignNote => "DesignNote",
        QuilBufferKind::ReviewNote => "ReviewNote",
        QuilBufferKind::Diagnostic => "Diagnostic",
        QuilBufferKind::BuildOutput => "BuildOutput",
        QuilBufferKind::AgentTask => "AgentTask",
        QuilBufferKind::LinenObjectView => "LinenObjectView",
    }
}

/// Return a human-readable name for a QuilBufferState.
fn quil_buffer_state_name(state: QuilBufferState) -> &'static str {
    match state {
        QuilBufferState::Allocated => "Allocated",
        QuilBufferState::Open => "Open",
        QuilBufferState::Dirty => "Dirty",
        QuilBufferState::ReadOnly => "ReadOnly",
        QuilBufferState::Closed => "Closed",
        QuilBufferState::Missing => "Missing",
    }
}

/// Return a deterministic accent color for a QuilBufferKind.
/// Mirrors linen_kind_color() palette but with distinct hues.
fn quil_buffer_kind_color(kind: QuilBufferKind) -> u32 {
    match kind {
        QuilBufferKind::Text => 0x00808080,            // grey
        QuilBufferKind::Code => 0x0040A060,            // green-teal
        QuilBufferKind::DesignNote => 0x004060C0,      // blue
        QuilBufferKind::ReviewNote => 0x00C06040,      // orange
        QuilBufferKind::Diagnostic => 0x00C04080,      // magenta
        QuilBufferKind::BuildOutput => 0x00806040,     // brown
        QuilBufferKind::AgentTask => 0x006080C0,       // steel blue
        QuilBufferKind::LinenObjectView => 0x00A060C0, // violet
    }
}

// ── K3: Quil Buffer List Placeholder UI ─────────────────────────────────────
// Minimal buffer list rendered via proof markers inside the Quil surface.
// Mirrors J2 linen_render_object_list pattern. No editor, no text rendering.
// See docs/handoff/K3_QUIL_BUFFER_LIST_PLACEHOLDER_UI_V1.md

/// Render the Quil buffer list using the Silk list row visual canon.
/// rect_index allocation (fits within sexdisplay MAX_RECTS=8):
///   0: header bar (static blue-purple)
///   1: shared list background (neutral dark slate)
///   2: selected row highlight — suppressed (no Quil selection model yet)
///   3-7: per-row left accent bars (5px wide, buffer-kind-colored)
pub(crate) unsafe fn quil_render_buffer_list() {
    let w = SURFACE_201_W;
    let h = SURFACE_201_H;
    if w == 0 || h == 0 { return; }

    serial_println!("[quil.buffer_list.render] w={} h={}", w, h);

    // Draw header bar at top of surface (rect_index=0).
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_QUIL,
        (0u64 << 32) | 0u64,
        ((QUIL_LIST_HEADER_COLOR as u64) << 32)
            | ((QUIL_LIST_HEADER_H as u64) << 16)
            | w as u64);

    let count = quil_buffer_count();

    // ── List background (rect_index=1) ───────────────────────────────────
    let list_bg_h = QUIL_LIST_ACCENT_BARS as u32 * (QUIL_LIST_ROW_H + QUIL_LIST_ROW_GAP) - QUIL_LIST_ROW_GAP;
    let list_bg_y = QUIL_LIST_HEADER_H;
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_QUIL,
        (list_bg_y as u64) << 32 | 0u64,
        (1u64 << 56)
            | ((QUIL_LIST_BG_COLOR as u64) << 32)
            | ((list_bg_h as u64) << 16)
            | w as u64);
    serial_println!("[quil.bg_rect] y={} h={}", list_bg_y, list_bg_h);

    // ── Selected row highlight (rect_index=2) ───────────────────────────
    // Suppressed — Quil has no buffer selection model. No OOB to guard.
    serial_println!("[quil.row.reject] reason=no_selection_model");

    // ── Emit row markers and accent bars (rect_indices 3-7) ─────────────
    let mut rows_emitted: u8 = 0;
    for i in 0..QUIL_MAX_BUFFERS {
        if let Some(buf) = QUIL_BUFFERS[i] {
            if rows_emitted >= QUIL_LIST_MAX_ROWS {
                serial_println!("[quil.buffer_list.skip] id={} reason=max_rows", buf.buffer_id);
                continue;
            }
            let kind_name = quil_buffer_kind_name(buf.kind);
            let state_name = quil_buffer_state_name(buf.state);
            serial_println!("[quil.buffer_list.row] buffer_id={} kind={} state={} linen_ref={} surface_id={} name={}",
                buf.buffer_id, kind_name, state_name, buf.linen_object_ref,
                buf.linked_surface_id, buf.display_name);

            // Left accent bar (rect_index = 3 + rows_emitted, max 5 rows).
            if rows_emitted < QUIL_LIST_ACCENT_BARS {
                let accent_index = (rows_emitted as u64 + 3) & 0x7;
                let row_y = QUIL_LIST_HEADER_H
                    + rows_emitted as u32 * (QUIL_LIST_ROW_H + QUIL_LIST_ROW_GAP);
                let accent_color = quil_buffer_kind_color(buf.kind);
                pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_QUIL,
                    (row_y as u64) << 32 | 0u64,
                    (accent_index << 56)
                        | ((accent_color as u64) << 32)
                        | ((QUIL_LIST_ROW_H as u64) << 16)
                        | QUIL_ACCENT_BAR_W as u64);
                serial_println!("[quil.row_visual.accent] index={} id={} kind={} color={:#010x}",
                    accent_index, buf.buffer_id, kind_name, accent_color);
            } else {
                serial_println!("[quil.row_visual.skip] id={} reason=accent_budget", buf.buffer_id);
            }

            rows_emitted += 1;
        }
    }
    serial_println!("[quil.buffer_list.done] count={} rows={}", count, rows_emitted);
}
// ── K2C: Seed Coherence Init ──────────────────────────────────────────────────
// Called once at boot after both tables init.
// For seed buffers that pre-declare a linen_object_ref AND a non-zero linked_surface_id,
// synchronize the matching LinenObject.linked_surface_id to match.
// This makes both tables agree on "this object is displayed on surface X"
// without requiring a full J4/J5/J7 proof trail for seed pre-links.
// See docs/handoff/K2C_SEED_COHERENCE_V1.md

pub(crate) unsafe fn linen_quil_seed_coherence_init() {
    let mut linked: usize = 0;
    for slot in QUIL_BUFFERS.iter() {
        if let Some(buf) = slot {
            if buf.linen_object_ref != 0 && buf.linked_surface_id != 0 {
                for obj_slot in LINEN_OBJECTS.iter_mut() {
                    if let Some(o) = obj_slot {
                        if o.object_id == buf.linen_object_ref && o.linked_surface_id != buf.linked_surface_id {
                            o.linked_surface_id = buf.linked_surface_id;
                            serial_println!("[linen.quil.seed_link] object_id={} buffer_id={} surface_id={}",
                                o.object_id, buf.buffer_id, buf.linked_surface_id);
                            linked += 1;
                        }
                        if o.object_id == buf.linen_object_ref { break; }
                    }
                }
            }
        }
    }
    serial_println!("[linen.quil.seed_coherence.done] linked={}", linked);
}

// ── J4: Linen → Quil Buffer Link ─────────────────────────────────────────────
// Shell-local ID linking: open a Linen object into a Quil buffer slot.
// No editor, no storage, no parser/compiler/build, no PDX calls.
// See docs/handoff/J4_LINEN_OBJECT_TO_QUIL_BUFFER_V1.md

/// Open a Linen object into a Quil buffer using shell-local IDs only.
/// Links LINEN_OBJECTS[object_id] <-> QUIL_BUFFERS[buffer_id] via ref fields.
/// Returns true if the link was established and Quil surface is focused.
pub(crate) unsafe fn open_linen_object_in_quil(object_id: u64) -> bool {
    serial_println!("[linen.quil.open.request] id={}", object_id);

    // 1. Find the LinenObject by ID.
    let mut found_obj: Option<LinenObject> = None;
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            if obj.object_id == object_id {
                found_obj = Some(*obj);
                break;
            }
        }
    }
    let obj = match found_obj {
        Some(o) => o,
        None => {
            serial_println!("[linen.quil.open.reject.missing] id={}", object_id);
            return false;
        }
    };

    // Protected storage fixtures are not documents; never let legacy zero
    // encoding turn selected slot0 into the unrelated legacy document2.
    if obj.disk_path!=0&&obj.disk_path<3{sex_pdx::serial_record!("[linen.quil.open.reject.workspace] object={} disk_path={} protected=1",object_id,obj.disk_path);return false;}

    // 2. Check grant_ref — still allow link but emit no_grant marker.
    if obj.grant_ref == 0 {
        serial_println!("[linen.quil.open.no_grant] id={} kind={}", object_id, obj.kind as u8);
    }

    // 2.25 C4: enforce AccessSexFiles capability for the active app surface.
    // Target is the caller subject surface, not the Linen object id.
    let cap_decision = collar_check_operation(CollarOperation::AccessSexFiles, FOCUSED_SURFACE_ID, 0);
    if cap_decision != CollarDecision::Allow {
        serial_println!("[linen.quil.open.reject.cap] op=AccessSexFiles decision={}", cap_decision as u8);
        return false;
    }

    // 2.5 C2: Check Collar gate before linking.
    // Grant table lookup replaces AllowStub with Allow/Deny.
    // Caller identity derived from FOCUSED_SURFACE_ID inside gate.
    let decision = collar_check_operation(CollarOperation::LinkObjectToBuffer, object_id, 0);
    if decision != CollarDecision::Allow {
        serial_println!("[linen.quil.open.reject.collar] decision={}", decision as u8);
        return false;
    }

    // 3. Map LinenObjectKind to QuilBufferKind for the linked buffer.
    let buf_kind = match obj.kind {
        LinenObjectKind::CodeFile => QuilBufferKind::Code,
        LinenObjectKind::MediaAsset => QuilBufferKind::LinenObjectView,
        LinenObjectKind::BuildArtifact => QuilBufferKind::BuildOutput,
        _ => QuilBufferKind::Text,
    };

    // 4. Find existing buffer for this object, or create one in an empty slot.
    // Dynamic buffer IDs use QUIL_DYNAMIC_BUFFER_ID_BASE + object_id to avoid
    // colliding with seed buffer IDs (1-6) which occupy the low namespace.
    let dynamic_buffer_id = QUIL_DYNAMIC_BUFFER_ID_BASE + object_id;
    let mut buffer_created = false;
    let mut found_buf = false;
    // BIG_APP_SPRINT_V2: the reuse path can land on a SEED buffer whose
    // buffer_id != dynamic_buffer_id; downstream steps (link marker, bell
    // event) must use the ACTUAL linked buffer id or the bell event fails
    // its buffer cross-check and the ring silently never grows on reuse.
    let mut linked_buffer_id = dynamic_buffer_id;
    for slot in QUIL_BUFFERS.iter_mut() {
        if let Some(buf) = slot {
            if buf.linen_object_ref == object_id {
                // Reuse existing dynamic buffer for this object.
                buf.state = QuilBufferState::Open;
                buf.linked_surface_id = SURFACE_ID_QUIL;
                found_buf = true;
                linked_buffer_id = buf.buffer_id;
                serial_println!("[linen.quil.open.reuse_existing] object_id={} buffer_id={}", object_id, buf.buffer_id);
                break;
            }
        }
    }
    if !found_buf {
        // Pre-flight: verify the dynamic_buffer_id is not already taken by a different ref.
        for slot in QUIL_BUFFERS.iter() {
            if let Some(buf) = slot {
                if buf.buffer_id == dynamic_buffer_id && buf.linen_object_ref != object_id {
                    serial_println!("[linen.quil.open.reject.buffer_id_collision] dynamic_id={} existing_ref={}", dynamic_buffer_id, buf.linen_object_ref);
                    return false;
                }
            }
        }
        // Allocate a free slot.
        for slot in QUIL_BUFFERS.iter_mut() {
            if slot.is_none() {
                serial_println!("[linen.quil.open.dynamic_id] object_id={} dynamic_buffer_id={}", object_id, dynamic_buffer_id);
                *slot = Some(QuilBuffer {
                    buffer_id: dynamic_buffer_id,
                    kind: buf_kind,
                    state: QuilBufferState::Open,
                    linen_object_ref: object_id,
                    project_id: obj.project_id,
                    grant_ref: obj.grant_ref,
                    linked_surface_id: SURFACE_ID_QUIL,
                    flags: 0,
                    display_name: obj.display_name,
                });
                buffer_created = true;
                found_buf = true;
                break;
            }
        }
    }
    if !found_buf {
        serial_println!("[linen.quil.open.reject.full] object_id={}", object_id);
        return false;
    }

    // 5. Update LinenObject's linked_surface_id in-place.
    for slot in LINEN_OBJECTS.iter_mut() {
        if let Some(o) = slot {
            if o.object_id == object_id {
                o.linked_surface_id = SURFACE_ID_QUIL;
                break;
            }
        }
    }

    // 6. Emit buffer link proof marker.
    serial_println!("[linen.quil.buffer.linked] object_id={} buffer_id={} kind={}",
        object_id, linked_buffer_id, buf_kind as u8);

    // 6.5 LINEN_DISK_OPEN_V1: if the opened object is the disk-backed quil
    // doc (published by linen from /disk/quil-object-v1 as "disk-nquil-v1"),
    // nudge the REAL quil PD to restore the document from DiskFS. Shell-side
    // link bookkeeping above is untouched; this is fire-and-forget.
    {
        // LINEN_LIVE_V1: any disk-backed object opens in quil with its own
        // DiskFS path_id (arg1). System object quil-object-v1 (path 2) uses
        // the legacy arg1=0 encoding for gate compatibility.
        if obj.disk_path > 0 {
            let pid = (obj.disk_path - 1) as u64;
            let arg1 = if pid == 2 { 0 } else { pid };
            pdx_call(SLOT_QUIL, sex_pdx::OP_QUIL_OPEN_DISK_DOC, object_id, arg1, 0);
            sex_pdx::serial_record!("[linen.quil.disk_doc.intent] object_id={} path_id={} ok=1",
                object_id, pid);
        }
    }

    // 7. Open Quil surface if not already visible.
    let quil_opened = open_quil_in_active_scene();
    if quil_opened {
        serial_println!("[linen.quil.quil_opened] object_id={}", object_id);
    }

    serial_println!("[linen.quil.done] object_id={} buffer_created={}", object_id, buffer_created);

    // 8. J6: Emit Mesh diagnostic link facts for all Linen↔Quil links.
    mesh_emit_linen_quil_links();

    // 9. J7: Emit Bell placeholder event for the new link.
    bell_emit_object_link_event(object_id, linked_buffer_id);

    // 10. K3: Refresh Quil buffer list to show the new dynamic buffer.
    quil_render_buffer_list();

    true
}
