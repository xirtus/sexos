// SPDX-License-Identifier: GPL-3.0-only
//! Linen object table, Quil buffer table/UI, and Linen-to-Quil link model.

#[allow(unused_imports)]
use crate::*;

// ── J1: Linen Object Table ────────────────────────────────────────────────────
// In-memory, static-only Linen object model. No filesystem, no storage, no PDX.
// See docs/handoff/J1_LINEN_OBJECT_TABLE_V1.md

/// Maximum number of tracked Linen objects.
pub(crate) const LINEN_MAX_OBJECTS: usize = 16;

/// Kind of Linen object. Maps to H1 §2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum LinenObjectKind {
    Project = 0,
    Document = 1,
    CodeFile = 2,
    MediaAsset = 3,
    BuildArtifact = 4,
    Folder = 5,
    Reference = 6,
    ImportPlaceholder = 7,
    BellEventReference = 8,
    QuilWorkspaceReference = 9,
    MeshDiagnosticReference = 10,
}

/// Lifecycle state of a Linen object. Maps to H1 §3 lifecycle_state field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum LinenObjectState {
    Allocated = 0,
    Loaded = 1,
    Modified = 2,
    Saved = 3,
    Archived = 4,
}

/// Fixed-size Linen object record. All fields are scalar or fixed-cap.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LinenObject {
    pub(crate) object_id: u64,
    pub(crate) kind: LinenObjectKind,
    pub(crate) state: LinenObjectState,
    pub(crate) parent_id: u64,
    pub(crate) project_id: u64,
    pub(crate) grant_ref: u64,
    pub(crate) linked_surface_id: u64,
    pub(crate) flags: u32,
    pub(crate) display_name: &'static str,
    /// Raw name bytes fetched from Linen PD (remote objects only).
    /// name_len == 0 means use display_name. Sanitized to printable ASCII.
    pub(crate) name: [u8; 24],
    pub(crate) name_len: u8,
    /// LINEN_LIVE_V1: DiskFS V3 path_id + 1 (0 = not disk-backed).
    pub(crate) disk_path: u8,
}

/// In-memory Linen object table. No heap, no filesystem, no storage.
/// Indexed linearly; searched by object_id on access.
pub(crate) static mut LINEN_OBJECTS: [Option<LinenObject>; LINEN_MAX_OBJECTS] = [None; LINEN_MAX_OBJECTS];

/// Shell-local selection state for Linen objects.
/// 0 = unset (repaired to first valid on first access via linen_selected_object_id()).
/// Only meaningful when Linen surface is focused (FOCUSED_SURFACE_ID == SURFACE_ID_LINEN).
pub(crate) static mut SELECTED_LINEN_OBJECT_ID: u64 = 0;
/// Linen object detail panel open flag (non-blocking, local metadata only).
pub(crate) static mut LINEN_OBJECT_DETAIL_OPEN: bool = false;

/// Set to true after the first successful remote snapshot fetch from Linen PD.
/// Prevents re-fetch on every paint; fetch is one-shot per boot.
pub(crate) static mut LINEN_REMOTE_FETCHED: bool = false;
/// LINEN_DISK_OBJECTS_V1: true once a snapshot returned real session
/// entries (not the seed fallback); gates the per-paint re-fetch.
pub(crate) static mut LINEN_REMOTE_REAL: bool = false;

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

/// Initialize the Linen object table with seed objects.
/// Called once during boot. Emits proof markers for each seed object.
pub(crate) unsafe fn linen_object_table_init() {
    for (i, obj) in LINEN_SEED_OBJECTS.iter().enumerate() {
        if i < LINEN_MAX_OBJECTS {
            LINEN_OBJECTS[i] = Some(*obj);
            serial_println!("[linen.object.seed] id={} kind={} name={}", obj.object_id, obj.kind as u8, obj.display_name);
        }
    }
    serial_println!("[linen.object_table.init] count={}", LINEN_SEED_OBJECTS.len());
}

/// Return the number of Linen objects currently in the table.
pub(crate) unsafe fn linen_object_count() -> usize {
    let mut count = 0;
    for slot in LINEN_OBJECTS.iter() {
        if slot.is_some() {
            count += 1;
        }
    }
    count
}

/// Find a Linen object by its object_id. Returns None if not found.
pub(crate) unsafe fn linen_object_by_id(id: u64) -> Option<LinenObject> {
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            if obj.object_id == id {
                return Some(*obj);
            }
        }
    }
    None
}

/// Return a human-readable name for a LinenObjectKind.
pub(crate) fn linen_object_kind_name(kind: LinenObjectKind) -> &'static str {
    match kind {
        LinenObjectKind::Project => "Project",
        LinenObjectKind::Document => "Document",
        LinenObjectKind::CodeFile => "CodeFile",
        LinenObjectKind::MediaAsset => "MediaAsset",
        LinenObjectKind::BuildArtifact => "BuildArtifact",
        LinenObjectKind::Folder => "Folder",
        LinenObjectKind::Reference => "Reference",
        LinenObjectKind::ImportPlaceholder => "ImportPlaceholder",
        LinenObjectKind::BellEventReference => "BellEventRef",
        LinenObjectKind::QuilWorkspaceReference => "QuilWorkspaceRef",
        LinenObjectKind::MeshDiagnosticReference => "MeshDiagRef",
    }
}

/// Return a human-readable name for a LinenObjectState.
pub(crate) fn linen_object_state_name(state: LinenObjectState) -> &'static str {
    match state {
        LinenObjectState::Allocated => "Allocated",
        LinenObjectState::Loaded => "Loaded",
        LinenObjectState::Modified => "Modified",
        LinenObjectState::Saved => "Saved",
        LinenObjectState::Archived => "Archived",
    }
}

/// Return the currently selected Linen object ID.
/// If SELECTED_LINEN_OBJECT_ID is 0 (unset), repairs to first valid object.
/// Always returns a valid object_id (≥1) or 0 if no objects exist.
pub(crate) unsafe fn linen_selected_object_id() -> u64 {
    if SELECTED_LINEN_OBJECT_ID == 0 {
        linen_select_first_valid_object();
        if SELECTED_LINEN_OBJECT_ID == 0 {
            serial_println!("[linen.object_select.reject] reason=no_objects");
            return 0;
        }
        serial_println!("[linen.object_select.repair] id={}", SELECTED_LINEN_OBJECT_ID);
    }
    serial_println!("[linen.object_select.current] id={}", SELECTED_LINEN_OBJECT_ID);
    SELECTED_LINEN_OBJECT_ID
}

/// Set selection to the first valid Linen object (lowest object_id).
pub(crate) unsafe fn linen_select_first_valid_object() {
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            SELECTED_LINEN_OBJECT_ID = obj.object_id;
            serial_println!("[linen.object_select.current] id={}", obj.object_id);
            return;
        }
    }
    SELECTED_LINEN_OBJECT_ID = 0;
}

/// Advance selection to the next valid Linen object. Wraps around.
/// No-op if fewer than 2 objects exist. Guarded to only fire when
/// Linen is focused (see K4 doc — temporary global debug keys otherwise).
pub(crate) unsafe fn linen_select_next_object() {
    let current = SELECTED_LINEN_OBJECT_ID;
    let mut found_current = false;
    let mut first_valid: u64 = 0;
    let mut next_valid: u64 = 0;
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            if first_valid == 0 { first_valid = obj.object_id; }
            if found_current && next_valid == 0 {
                next_valid = obj.object_id;
                break;
            }
            if obj.object_id == current {
                found_current = true;
            }
        }
    }
    if next_valid != 0 {
        SELECTED_LINEN_OBJECT_ID = next_valid;
        serial_println!("[linen.object_select.next] prev={} next={}", current, next_valid);
    } else if first_valid != 0 && current != first_valid {
        // Wrap around to first valid.
        SELECTED_LINEN_OBJECT_ID = first_valid;
        serial_println!("[linen.object_select.next] prev={} next={} wrap", current, first_valid);
    } else {
        serial_println!("[linen.object_select.reject] reason=single_object id={}", current);
    }
}

/// Move selection to the previous valid Linen object. Wraps around.
/// No-op if fewer than 2 objects exist. Guarded to only fire when
/// Linen is focused (see K4 doc — temporary global debug keys otherwise).
pub(crate) unsafe fn linen_select_prev_object() {
    let current = SELECTED_LINEN_OBJECT_ID;
    let mut prev_valid: u64 = 0;
    let mut last_valid: u64 = 0;
    let mut first_valid: u64 = 0;
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            if first_valid == 0 { first_valid = obj.object_id; }
            if obj.object_id == current {
                break;
            }
            prev_valid = obj.object_id;
            last_valid = obj.object_id;
        }
    }
    if prev_valid != 0 && prev_valid != current {
        SELECTED_LINEN_OBJECT_ID = prev_valid;
        serial_println!("[linen.object_select.prev] prev={} current={}", prev_valid, current);
    } else if last_valid != 0 && last_valid != current {
        // Wrap around to last valid.
        SELECTED_LINEN_OBJECT_ID = last_valid;
        serial_println!("[linen.object_select.prev] prev={} current={} wrap", last_valid, current);
    } else {
        serial_println!("[linen.object_select.reject] reason=single_object id={}", current);
    }
}

/// Open Linen object detail panel for the currently selected object.
/// Non-blocking: reads local LINEN_OBJECTS table only, no PDX calls.
/// Shows object_id, kind, name, state, parent_id via serial/log markers.
pub(crate) unsafe fn linen_object_detail_open() {
    if FOCUSED_SURFACE_ID != SURFACE_ID_LINEN {
        serial_println!("[linen.detail.reject] reason=not_focused");
        serial_println!("[linen.detail.open] idx=0 object_id=0 ok=0 reason=not_focused");
        return;
    }
    let obj_id = linen_selected_object_id();
    if obj_id == 0 {
        serial_println!("[linen.detail.reject] reason=no_object");
        serial_println!("[linen.detail.open] idx=0 object_id=0 ok=0 reason=no_object");
        return;
    }
    let obj = match linen_object_by_id(obj_id) {
        Some(o) => o,
        None => {
            serial_println!("[linen.detail.reject] reason=object_not_found id={}", obj_id);
            serial_println!("[linen.detail.open] idx=0 object_id={} ok=0 reason=object_not_found", obj_id);
            return;
        }
    };
    LINEN_OBJECT_DETAIL_OPEN = true;
    let kind_name = linen_object_kind_name(obj.kind);
    let state_name = linen_object_state_name(obj.state);
    serial_println!(
        "[linen.detail.open] idx={} object_id={} ok=1 reason=ok",
        linen_selected_index(), obj_id
    );
    serial_println!(
        "[linen.detail.metadata] object_id={} kind={} state={} parent_id={} grant_ref={}",
        obj_id, kind_name, state_name, obj.parent_id, obj.grant_ref
    );
}

/// Close the Linen object detail panel.
pub(crate) unsafe fn linen_object_detail_close() {
    if LINEN_OBJECT_DETAIL_OPEN {
        LINEN_OBJECT_DETAIL_OPEN = false;
        serial_println!("[linen.detail.close] ok=1 reason=ok");
    } else {
        serial_println!("[linen.detail.close] ok=0 reason=not_open");
    }
}

/// Return the index of the currently selected Linen object in LINEN_OBJECTS.
pub(crate) unsafe fn linen_selected_index() -> usize {
    let obj_id = SELECTED_LINEN_OBJECT_ID;
    for (i, slot) in LINEN_OBJECTS.iter().enumerate() {
        if let Some(obj) = slot {
            if obj.object_id == obj_id {
                return i;
            }
        }
    }
    0
}

/// Maximum visible rows in the Linen object list placeholder UI.
pub(crate) const LINEN_LIST_MAX_ROWS: u8 = 8;
/// Height of each object row in the list, in pixels.
pub(crate) const LINEN_LIST_ROW_H: u32 = 24;
/// Gap between rows.
pub(crate) const LINEN_LIST_ROW_GAP: u32 = 2;
/// Header bar color: teal-green, top of Linen surface.
pub(crate) const LINEN_LIST_HEADER_COLOR: u32 = 0x0038563A;
/// Header bar height.
pub(crate) const LINEN_LIST_HEADER_H: u32 = 28;
/// Number of rows with visual accent bars (rect_indices 3-7 within MAX_RECTS=8).
pub(crate) const LINEN_LIST_ACCENT_BARS: u8 = 5;
/// Background color for the Linen list area behind all rows.
pub(crate) const LINEN_LIST_BG_COLOR: u32 = 0x000C1420; // dark slate
/// Width of the left accent bar per row, in pixels.
pub(crate) const LINEN_ACCENT_BAR_W: u32 = 5;

// V1 static browser UI — rendered when LINEN_OBJECTS is empty.
pub(crate) const LINEN_UI_ROW_COUNT: usize = 5;
pub(crate) const LINEN_UI_ROW_COLORS: [u32; 5] = [
    0x00_3060A0,  // PROJECTS
    0x00_6040A0,  // SEX MICROKERNEL
    0x00_306060,  // HANDOUTS
    0x00_805030,  // HANDOFFS
    0x00_204060,  // QUIL DRAFTS
];
pub(crate) static mut LINEN_UI_SELECTED: u8 = 0;
/// Linen surface height sized to fit all visual row rects without clipping.
/// = HEADER_H + ACCENT_BARS * (ROW_H + ROW_GAP) + 10px margin = 28 + 5*26 + 10 = 168.
pub(crate) const LINEN_SURFACE_VISUAL_H: u32 =
    LINEN_LIST_HEADER_H + LINEN_LIST_ACCENT_BARS as u32 * (LINEN_LIST_ROW_H + LINEN_LIST_ROW_GAP) + 10;

/// Kind-to-visual-color mapping for object list rows.
/// Each LinenObjectKind gets a distinctive accent color for its row indicator.
pub(crate) fn linen_kind_color(kind: LinenObjectKind) -> u32 {
    match kind {
        LinenObjectKind::Project => 0x004080C0,           // blue
        LinenObjectKind::Document => 0x0040C080,          // green
        LinenObjectKind::CodeFile => 0x00C0A040,          // amber
        LinenObjectKind::MediaAsset => 0x00C04080,        // magenta
        LinenObjectKind::BuildArtifact => 0x00806040,     // brown
        LinenObjectKind::Folder => 0x00808080,            // grey
        LinenObjectKind::Reference => 0x006060C0,         // indigo
        LinenObjectKind::ImportPlaceholder => 0x00C06040, // orange
        LinenObjectKind::BellEventReference => 0x00C04040,// red
        LinenObjectKind::QuilWorkspaceReference => 0x0040C0C0, // cyan
        LinenObjectKind::MeshDiagnosticReference => 0x00A060C0, // violet
    }
}

/// Return the accent color for the currently selected Linen object.
/// Derives from the selected object's kind via linen_kind_color().
/// Falls back to the default header color if no object is selected.
pub(crate) unsafe fn linen_selected_object_accent() -> u32 {
    let id = SELECTED_LINEN_OBJECT_ID;
    if id == 0 {
        return LINEN_LIST_HEADER_COLOR;
    }
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            if obj.object_id == id {
                return linen_kind_color(obj.kind);
            }
        }
    }
    LINEN_LIST_HEADER_COLOR
}

/// Render the Linen object list using the Silk list row visual canon.
/// rect_index allocation (fits within sexdisplay MAX_RECTS=8):
///   0: header bar (selected-object accent color)
///   1: shared list background (neutral dark slate)
///   2: selected row highlight (full-width bright accent)
///   3-7: per-row left accent bars (5px wide, kind-colored)
pub(crate) unsafe fn linen_render_object_list() {
    set_frame_top_bar(LINEN_FRAME_ID,true);
    send_frame_tab_info(LINEN_FRAME_ID);
    // Build exclusively from the last complete publication; backend staging is
    // never visible here, including while HID changes selection during refresh.
    let mut items = [desktop_content::Item { id:0, name:b"" }; LINEN_MAX_OBJECTS];
    let mut count=0;
    for obj in LINEN_OBJECTS.iter().flatten() {
        let name = if obj.name_len != 0 { &obj.name[..(obj.name_len as usize).min(obj.name.len())] }
            else { obj.display_name.as_bytes() };
        items[count]=desktop_content::Item{id:obj.object_id,name}; count+=1;
    }
    let view=desktop_content::list(&items[..count],SELECTED_LINEN_OBJECT_ID,SURFACE_200_W,SURFACE_200_H);
    // Fixed 8-rect budget: header, background, selection, five kind accents.
    for index in 0..8 { pdx_call(SLOT_DISPLAY,0xEF,SURFACE_ID_LINEN,0,(index as u64)<<56); }
    let w=SURFACE_200_W as u64;
    pdx_call(SLOT_DISPLAY,0xEF,SURFACE_ID_LINEN,28u64<<32,
        (0x0022384Au64<<32)|((view.row_y.saturating_sub(28) as u64)<<16)|w);
    pdx_call(SLOT_DISPLAY,0xEF,SURFACE_ID_LINEN,(view.row_y as u64)<<32,
        (1u64<<56)|(0x000C1420u64<<32)|(((view.rows as u32*view.row_h)as u64)<<16)|w);
    if let Some(row)=view.selected_row {
        let y=view.row_y+row as u32*view.row_h;
        pdx_call(SLOT_DISPLAY,0xEF,SURFACE_ID_LINEN,(y as u64)<<32,
            (2u64<<56)|(0x002A4960u64<<32)|((view.row_h as u64)<<16)|w);
    }
    for row in 0..view.rows {
        let y=view.row_y+row as u32*view.row_h;
        pdx_call(SLOT_DISPLAY,0xEF,SURFACE_ID_LINEN,(y as u64)<<32,
            (((row+3)as u64)<<56)|(0x005ED9C3u64<<32)|((view.row_h as u64)<<16)|3);
    }
    linen_queue_text(&view.text[..view.len],0x00F0F8FF,
        linen_text_delivery::Metadata { count, first:view.first, rows:view.rows, selected:SELECTED_LINEN_OBJECT_ID });
    sex_pdx::serial_record!("[linen.list.text] x={} y={} w={} h={} scale={} text_color=0xf0f8ff rows={} selected={} row_y={} row_h={} first={} committed_view=1",SURFACE_200_X,SURFACE_200_Y,SURFACE_200_W,SURFACE_200_H,(if SURFACE_200_W>=256 {2}else{1})*sex_pdx::desktop_style::ui_scale(),view.rows,SELECTED_LINEN_OBJECT_ID,view.row_y,view.row_h,view.first);
    for row in 0..view.rows {
        let line=view.text[..view.len].split(|b|*b==b'\n').nth(2+row*2).unwrap_or(b"");
        let label=core::str::from_utf8(line.get(2..).unwrap_or(b"")).unwrap_or("?");
        sex_pdx::serial_record!("[linen.list.label] id={} row={} text={}",items[view.first+row].id,row,label);
    }
    sex_pdx::serial_record!("[linen.object_select.current] id={}",SELECTED_LINEN_OBJECT_ID);
    serial_println!("[linen.object_list.done] count={} rows={}",count,view.rows);
}

/// V1 static browser UI for surface 200.
/// Renders 5 fixed category rows when no real Linen objects exist.
/// Rect index layout mirrors linen_render_object_list:
///   0=header, 1=list_bg, 2=selected_highlight, 3-7=accent_bars.
pub(crate) unsafe fn linen_render_static_ui() {
    let w = SURFACE_200_W;
    let h = SURFACE_200_H;
    if w == 0 || h == 0 { return; }
    let sel = (LINEN_UI_SELECTED as usize).min(LINEN_UI_ROW_COUNT - 1);
    let header_color = LINEN_UI_ROW_COLORS[sel];

    // index 0: header band with selected row's accent color
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_LINEN,
        0u64,
        ((header_color as u64) << 32)
            | ((LINEN_LIST_HEADER_H as u64) << 16)
            | w as u64);

    // index 1: list background
    let list_bg_h = LINEN_LIST_ACCENT_BARS as u32 * (LINEN_LIST_ROW_H + LINEN_LIST_ROW_GAP)
        - LINEN_LIST_ROW_GAP;
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_LINEN,
        (LINEN_LIST_HEADER_H as u64) << 32,
        (1u64 << 56)
            | ((LINEN_LIST_BG_COLOR as u64) << 32)
            | ((list_bg_h as u64) << 16)
            | w as u64);

    // index 2: selected row highlight (full width)
    let sel_y = LINEN_LIST_HEADER_H + sel as u32 * (LINEN_LIST_ROW_H + LINEN_LIST_ROW_GAP);
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_LINEN,
        (sel_y as u64) << 32,
        (2u64 << 56)
            | ((header_color as u64) << 32)
            | ((LINEN_LIST_ROW_H as u64) << 16)
            | w as u64);

    // indices 3-7: left accent bars (5px wide, per row)
    let row_labels: [[u8; 8]; LINEN_UI_ROW_COUNT] = [
        *b"PROJECTS",
        *b"SEX MICR",
        *b"HANDOUTS",
        *b"HANDOFFS",
        *b"QUIL DFT",
    ];
    for i in 0..LINEN_UI_ROW_COUNT {
        let row_y = LINEN_LIST_HEADER_H + i as u32 * (LINEN_LIST_ROW_H + LINEN_LIST_ROW_GAP);
        let accent_idx = (i as u64 + 3) & 0x7;
        let bar_color = if i == sel { header_color } else { LINEN_UI_ROW_COLORS[i] };
        pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_LINEN,
            (row_y as u64) << 32,
            (accent_idx << 56)
                | ((bar_color as u64) << 32)
                | ((LINEN_LIST_ROW_H as u64) << 16)
                | LINEN_ACCENT_BAR_W as u64);
    }

    // Preserve the legacy sparse twenty-column layout, but deliver through
    // the same outbox so fallback and object-list text cannot interleave.
    let mut text = [0u8; (LINEN_UI_ROW_COUNT + 1) * 20];
    text[..5].copy_from_slice(b"LINEN");
    for i in 0..LINEN_UI_ROW_COUNT { text[(i+1)*20..(i+1)*20+8].copy_from_slice(&row_labels[i]); }
    linen_queue_text(&text[..LINEN_UI_ROW_COUNT*20+8],0x00B8CCE0,
        linen_text_delivery::Metadata { count:0, first:0, rows:LINEN_UI_ROW_COUNT, selected:sel as u64 });

    serial_println!("[linen.ui.render] rows={} selected={}", LINEN_UI_ROW_COUNT, sel);
}

pub(crate) static mut LINEN_REPAINT_AFTER_CREATE: bool = false;
pub(crate) static mut SPINDLE_HISTORY_STATUS:[Option<sex_pdx::spindle_status::Receiver>;app_catalog::SPINDLE_COUNT]=[const{None};app_catalog::SPINDLE_COUNT];
pub(crate) unsafe fn spindle_history_status_receive(msg:&sex_pdx::PdxMessage)->bool{
 if msg.type_id!=sex_pdx::spindle_status::OP{return false}
 let Some(index)=app_catalog::SPINDLE_TARGETS.iter().position(|target|*target==msg.caller_pd)else{return true};
 let Some(e)=APP_CUSTODY.iter().flatten().find(|e|e.target==msg.caller_pd)else{return true};
 if e.dead||e.retired||e.close_pending{
  if let Some(receiver)=SPINDLE_HISTORY_STATUS[index].as_mut(){receiver.retire();}
  return true;
 }
 let live=matches!(sex_pdx::app_lifecycle::catalog(e.slot),Ok(c) if (c.target_pd,c.task_id,c.surface_id,c.coordinator_pd)==(e.target,e.task,e.surface,3))
    &&sex_pdx::app_lifecycle::info(e.slot)==Err(sex_pdx::app_lifecycle::LIVE);
 if !live||msg.caller_task!=e.task{return true}
 // Bind once from held custody, never a caller-selected packed task or domain.
 let receiver=SPINDLE_HISTORY_STATUS[index].get_or_insert_with(||sex_pdx::spindle_status::Receiver::new(e.target,e.task));
 if receiver.accept(msg.caller_pd,live,[msg.arg0,msg.arg1,msg.arg2]){
  sex_pdx::serial_record!("[shell.spindle.status.accepted] target={} sequence={} state={} live=1",msg.caller_pd,msg.arg1,msg.arg2);
  if COMMAND_PALETTE_OPEN{palette_render_list();}
 }true
}
pub(crate) unsafe fn spindle_history_label(fallback:&'static str,available:bool,reason:&str)->&'static str{
 if !available||reason!="original_incarnation_live"{return fallback}
 let target=spindle_active_frame().map_or(app_catalog::boot_incarnation(app_catalog::App::Spindle).target,|(target,_)|target);
 let Some(index)=app_catalog::SPINDLE_TARGETS.iter().position(|candidate|*candidate==target)else{return fallback};
 use sex_pdx::spindle_status::State as S;
 match SPINDLE_HISTORY_STATUS[index].as_ref().and_then(|receiver|receiver.state()){None=>"OPENING / HISTORY CHECK",Some(S::Ready)=>"RUNNING / FOCUS",Some(S::Loading)=>"LOADING HISTORY",Some(S::Saving|S::Queued)=>"SAVING HISTORY",Some(S::Cancelling)=>"CANCELLING HISTORY / FOCUS",Some(S::Uncertain)=>"HISTORY UNCERTAIN / CANCEL",Some(S::Denied)=>"HISTORY DENIED",Some(S::RetryReady)=>"HISTORY QUIESCENT / RETRY",Some(S::ProbeRunning)=>"DISK JOB / INPUT ACTIVE",Some(S::ProbeCancelling)=>"CANCELLING DISK JOB",Some(S::ProbeUncertain)=>"DISK UNCERTAIN / CANCEL",Some(S::ProbeReady)=>"DISK QUIESCENT / INSPECT",Some(S::ProbeDenied)=>"DISK ACCESS DENIED"}
}
pub(crate) static mut DOCUMENT_VIEWS:[sex_pdx::document_view::Delivery;app_catalog::DOCUMENT_COUNT]=[const{sex_pdx::document_view::Delivery::new()};app_catalog::DOCUMENT_COUNT];
pub(crate) static mut DOCUMENT_POINTER_SEQUENCE:u64=0;
pub(crate) static mut DOCUMENT_POINTER:Option<(u64,u32,u8,u64)>=None;
pub(crate) unsafe fn document_view_poll() {
    if let Some((slot, target, action, sequence)) = DOCUMENT_POINTER {
        if !APP_CUSTODY
            .iter()
            .flatten()
            .any(|e| e.target == target && !e.dead && !e.close_pending)
        {
            DOCUMENT_POINTER = None;
        } else {
            let (s, _) = raw_pdx_call(
                slot,
                sex_pdx::document_view::ACTION,
                (APP_CUSTODY.iter().flatten().find(|e|e.target==target).unwrap().task as u64) << 32 | target as u64,
                action as u64,
                sequence,
            );
            if s != sex_pdx::ERR_SERVICE_NOT_READY {
                DOCUMENT_POINTER = None;
                sex_pdx::serial_record!(
                    "[shell.document.pointer] target={} action={} status={}",
                    target,
                    action,
                    s
                );
            }
        }
    }
    for (i, incarnation) in app_catalog::document_views().enumerate() {
        let (target, frame, slot) = (incarnation.target, incarnation.frame(), incarnation.route_slot);
        let live = APP_CUSTODY
            .iter()
            .flatten()
            .any(|e| e.target == target && !e.dead && !e.close_pending);
        let inset=incarnation.shell_surface.is_some();
        let origin=get_surface_bounds(frame).and_then(|(x,y,w,h)|if inset{desktop_content::child_origin(frame,incarnation.surface,x,y,w,h)}else{Some((x,y))});
        DOCUMENT_VIEWS[i].poll(live, desktop_content_ready(frame), |n| {
            let a = n.args();
            let (s, _) = raw_pdx_call(slot, sex_pdx::document_view::OP, a[0], a[1], a[2]);
            if s == 0 {
                if let Some((x,y))=origin {
                    sex_pdx::serial_record!("[shell.document.viewport] target={} task={} surface={} sequence={} x={} y={} w={} h={} enqueued=1",n.target,n.task,incarnation.surface,n.sequence,x,y,n.w,n.h);
                }
                Ok(())
            } else {
                Err(s)
            }
        });
    }
}
pub(crate) static mut SPINDLE_VIEWS:[sex_pdx::spindle_view::Delivery;app_catalog::SPINDLE_COUNT]=[const{sex_pdx::spindle_view::Delivery::new()};app_catalog::SPINDLE_COUNT];
pub(crate) static mut DISPLAY_SCALE:sex_pdx::desktop_style::chrome::ScaleClient=sex_pdx::desktop_style::chrome::ScaleClient::new();
pub(crate) unsafe fn display_scale_poll(){
    let Some((sequence,step))=DISPLAY_SCALE.request()else{return;};
    let(status,_)=raw_pdx_call(SLOT_DISPLAY,sex_pdx::desktop_style::OP_DISPLAY_SCALE,step as u64,sequence,0);
    if status==0 {DISPLAY_SCALE.admitted();}
    else if status!=sex_pdx::ERR_SERVICE_NOT_READY {DISPLAY_SCALE.cancel();}
}
pub(crate) unsafe fn display_scale_receive(msg:&sex_pdx::PdxMessage)->bool {
    if msg.type_id!=1{return false;}
    let Some(scale)=DISPLAY_SCALE.receive(msg.caller_pd,sex_pdx::display_ready::DISPLAY_PD_ID,msg.arg0)else{return false;};
    sex_pdx::desktop_style::set_ui_scale(scale);
    for delivery in &mut SPINDLE_VIEWS {delivery.refresh();}
    for delivery in &mut DOCUMENT_VIEWS {delivery.refresh();}
    tile_active_scene_frames();
    if COMMAND_PALETTE_OPEN {palette_show();palette_render_list();}
    for row in app_catalog::INCARNATIONS {
        if let Some((x,y,w,h))=get_surface_bounds(row.frame()){native_child_geometry(row.frame(),x,y,w,h);program_resize_note(row.frame(),w,h);}
    }
    sex_pdx::serial_record!("[shell.display.scale.applied] scale={} receipt={:#x} cpu_publication=1",scale,msg.arg0);
    true
}
pub(crate) static mut DISPLAY_FOCUS: linen_text_delivery::FocusDelivery = linen_text_delivery::FocusDelivery::new();
pub(crate) static mut LAST_DISPLAY_FOCUS_RESULT:Option<(u64,u64)>=None;
#[derive(Clone,Copy)]pub(crate) struct LauncherFocus {
    pub(crate) target:u32,pub(crate) task:u32,pub(crate) frame:u64,pub(crate) action:launcher::LiveAction,pub(crate) from:u8,pub(crate) to:u8,
    pub(crate) expected_focus:u64,pub(crate) requested:bool,pub(crate) turns:u32,pub(crate) start:u64,pub(crate) last:u64,
}
pub(crate) static mut LAUNCHER_FOCUS:Option<LauncherFocus>=None;
pub(crate) static mut DESKTOP_STATES: linen_text_delivery::DesktopStates = linen_text_delivery::DesktopStates::new();
/// Preserve the syscall's real status while retaining only bounded desktop
/// state operations that encountered display backpressure.
pub(crate) fn pdx_call(slot:u64, opcode:u64, arg0:u64, arg1:u64, arg2:u64)->(u64,u64) {
    let slot=if slot==SLOT_QUIL {quil_route_slot()}else if slot==SLOT_SPINDLE {spindle_route_slot()}else{slot};
    let result=raw_pdx_call(slot,opcode,arg0,arg1,arg2);
    if slot==SLOT_DISPLAY && opcode==0xED {
        unsafe{LAST_DISPLAY_FOCUS_RESULT=Some((arg0,result.0));}
        let admission=match result.0 {0=>linen_text_delivery::Admission::Accepted,
            sex_pdx::ERR_SERVICE_NOT_READY=>linen_text_delivery::Admission::Full,
            error=>linen_text_delivery::Admission::Rejected(error)};
        unsafe{DISPLAY_FOCUS.observe(arg0,admission);}
    }
    if slot==SLOT_DISPLAY && matches!(opcode,0xEC|0xEE|0xFD) && linen_text_delivery::DesktopStates::tracks(arg0) {
        let admission=match result.0 {0=>linen_text_delivery::Admission::Accepted,
            sex_pdx::ERR_SERVICE_NOT_READY=>linen_text_delivery::Admission::Full,
            error=>linen_text_delivery::Admission::Rejected(error)};
        unsafe {
            DESKTOP_STATES.observe(linen_text_delivery::Operation {opcode,surface:arg0,packed:arg1,control:arg2},admission);
            if arg0==SURFACE_ID_LINEN && opcode==0xEC && !matches!(admission,linen_text_delivery::Admission::Rejected(_)) {LINEN_REPAINT_AFTER_CREATE=true;}
        }
    }
    result
}
pub(crate) unsafe fn desktop_state_validate(mut op:linen_text_delivery::Operation)->Option<linen_text_delivery::Operation> {
    if op.opcode==0xEE {return Some(op);}
    if let Some(parent)=desktop_content::parent_frame(op.surface){
        if !surface_is_alive(parent) || !APP_CUSTODY.iter().flatten().any(|e|
            e.owns_surface(parent)&&!e.dead&&!e.close_pending){return None;}
        if !matches!(lifecycle_state(parent),Some(LifecycleState::Visible)) ||
            frame_for_surface(parent).map_or(false,|f|frame_is_minimized(f)){return None;}
        if op.opcode!=0xEC{return None;} // child panes have no shell chrome
        let(x,y,w,h)=get_surface_bounds(parent)?;
        let child=desktop_content::children(parent,x,y,w,h).into_iter().flatten().find(|c|c.sid==op.surface)?;
        if child.w==0||child.h==0{return None;}
        op.packed=((child.y as u32 as u64)<<32)|child.x as u32 as u64;
        op.control=((child.h as u64)<<32)|child.w as u64;return Some(op);
    }
    if !surface_is_alive(op.surface) || APP_CUSTODY.iter().flatten().any(|e|
        (e.dead || e.close_pending) && e.owns_surface(op.surface)) {return None;}
    if matches!(lifecycle_state(op.surface),Some(LifecycleState::Hidden | LifecycleState::Minimized |
        LifecycleState::Closing | LifecycleState::Tombstoned | LifecycleState::Destroyed)) {return None;}
    if frame_for_surface(op.surface).map_or(false,|frame|frame_is_minimized(frame)) {return None;}
    if op.opcode==0xFD {
        if let Some(frame)=frame_for_surface(op.surface) {return frame_chrome_operation(frame);}
        // Boot chrome may precede lazy shell-frame metadata. The outbox keeps
        // the exact observed FD payload through a failed EC; never send the
        // zero placeholder when no real metadata has existed.
        return if op.packed!=0 || op.control!=0 {Some(op)} else {None};
    }
    let (x,y,w,h)=get_surface_bounds(op.surface)?;
    if w==0 || h==0 {return None;}
    op.packed=((y as u32 as u64)<<32)|(x as u32 as u64);op.control=((h as u64)<<32)|w as u64;
    Some(op)
}
/// A viewport notice follows all retained frame/child create admissions.
pub(crate) unsafe fn desktop_content_ready(frame:u64)->bool {
    if !DESKTOP_STATES.ready(frame) || !surface_is_alive(frame)
        || !matches!(lifecycle_state(frame),Some(LifecycleState::Visible))
        || frame_for_surface(frame).map_or(false,|f|frame_is_minimized(f)){return false;}
    let Some((x,y,w,h))=get_surface_bounds(frame)else{return false;};
    desktop_content::children(frame,x,y,w,h).iter().flatten()
        .all(|child|child.w==0||child.h==0||DESKTOP_STATES.ready(child.sid))
}
/// The first condition keeping a frame's content from being ready, for
/// diagnostics only; desktop_content_ready remains the decision.
pub(crate) unsafe fn desktop_content_blocker(frame:u64)->(&'static str,u64) {
    if DESKTOP_STATES.pending_surface(frame){return("frame_state_pending",frame)}
    if !DESKTOP_STATES.ready(frame){return("frame_state_denied",frame)}
    if !surface_is_alive(frame){return("frame_dead",frame)}
    if !matches!(lifecycle_state(frame),Some(LifecycleState::Visible)){return("frame_not_visible",frame)}
    if frame_for_surface(frame).map_or(false,|f|frame_is_minimized(f)){return("frame_minimized",frame)}
    let Some((x,y,w,h))=get_surface_bounds(frame)else{return("no_bounds",frame)};
    for child in desktop_content::children(frame,x,y,w,h).iter().flatten(){
        if child.w==0||child.h==0{continue}
        if DESKTOP_STATES.pending_surface(child.sid){return("child_state_pending",child.sid)}
        if !DESKTOP_STATES.ready(child.sid){return("child_state_denied",child.sid)}
    }
    ("ready",0)
}
pub(crate) unsafe fn desktop_state_poll() {
    DESKTOP_STATES.poll(4,|op|desktop_state_validate(op),|op| {
        let(status,_)=raw_pdx_call(SLOT_DISPLAY,op.opcode,op.surface,op.packed,op.control);
        match status {
            0=>{
                sex_pdx::serial_record!("[shell.desktop.state.admitted] sid={} opcode={:#x} retry=1",op.surface,op.opcode);
                linen_text_delivery::Admission::Accepted
            }
            sex_pdx::ERR_SERVICE_NOT_READY=>linen_text_delivery::Admission::Full,
            error=>{
                sex_pdx::serial_record!("[shell.desktop.state.rejected] sid={} status={:#x}",op.surface,error);
                linen_text_delivery::Admission::Rejected(error)
            }
        }
    });
    match DISPLAY_FOCUS.poll(FOCUSED_SURFACE_ID,
        |sid|surface_is_alive(sid) && surface_is_lifecycle_focusable(sid) && !is_tombstoned(sid),
        |sid|!DESKTOP_STATES.pending_surface(sid) && launcher_focus_retry_ready(sid),
        |op|match raw_pdx_call(SLOT_DISPLAY,op.opcode,op.surface,0,0).0 {
            0=>linen_text_delivery::Admission::Accepted,
            sex_pdx::ERR_SERVICE_NOT_READY=>linen_text_delivery::Admission::Full,
            error=>linen_text_delivery::Admission::Rejected(error),
        }) {
        linen_text_delivery::LatestPoll::Applied(op)=>{LAST_DISPLAY_FOCUS_RESULT=Some((op.surface,0));sex_pdx::serial_record!("[shell.desktop.focus.admitted] sid={} retry=1",op.surface);},
        linen_text_delivery::LatestPoll::Rejected(error)=>{LAST_DISPLAY_FOCUS_RESULT=Some((FOCUSED_SURFACE_ID,error));sex_pdx::serial_record!("[shell.desktop.focus.rejected] status={:#x}",error);},
        _=>{},
    }
}

/// Each window of the active scene: its geometry, terminals and documents lay out
/// again, panes come back, and programs get a resize so they draw again.
pub(crate) unsafe fn lay_out_windows_again() -> u32 {
    let mut shown = 0u32;
    for frame in FRAMES.iter().flatten().filter(|f| f.scene_id == ACTIVE_SCENE_IDX && f.flags & FRAME_HIDDEN_FLAGS == 0) {
        for tab in frame.tabs.iter().flatten() {
            let sid = tab.surface_id;
            let Some((x, y, w, h)) = get_surface_bounds(sid).filter(|_| surface_is_alive(sid)) else { continue };
            apply_window_geometry(sid, x, y, w, h);
            native_child_geometry(sid, x, y, w, h);
            program_resize_note(sid, w, h);
            shown += 1;
        }
    }
    shown
}

/// Apps this Shell took over after a restart (by custody index).
pub(crate) static mut ADOPTED: [bool; sex_pdx::app_lifecycle::SLOTS.len()] = [false; sex_pdx::app_lifecycle::SLOTS.len()];

/// A Shell started again finds the catalog's running apps (the kernel's catalog is
/// the authority): each gets a frame and a visible window as registration gives it.
pub(crate) unsafe fn adopt_running_apps() {
    let mut adopted = 0u32;
    for index in 0..APP_CUSTODY.len() {
        let Some(entry) = APP_CUSTODY[index].as_ref() else { continue };
        if entry.dead || entry.close_pending || restricted_pool::reserved(entry.target) { continue; }
        if sex_pdx::app_lifecycle::info(entry.slot) != Err(sex_pdx::app_lifecycle::LIVE) { continue; }
        // A row the person never opened is running but has no window: leave it be.
        let Some(row) = app_catalog::by_target(entry.target) else { continue };
        let activation = row.activation_slot.map(|slot| sex_pdx::app_lifecycle::activation(slot, false).map_or(u64::MAX, |a| a.state));
        if activation.is_some_and(|state| state != sex_pdx::app_lifecycle::ACTIVATION_ACTIVE) { continue; }
        let frame_surface = entry.shell_surface().unwrap_or(entry.surface);
        if lifecycle_state(frame_surface).is_some() { continue; }
        let Some(slot_idx) = FRAMES.iter().position(|f| f.is_none()) else { break };
        let mut tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] = [None; MAX_TABS_PER_FRAME as usize];
        tabs[0] = Some(ShellTab { surface_id: frame_surface, title_id: entry.surface, flags: 0 });
        FRAMES[slot_idx] = Some(ShellFrame { frame_id: (slot_idx + 10) as u32, active_tab: 0, tab_count: 1, tabs,
            scene_id: ACTIVE_SCENE_IDX, flags: FRAME_FLAG_TOP_BAR, normal_x: 200, normal_y: 100, normal_w: 600, normal_h: 400 });
        if let Some(e) = APP_CUSTODY[index].as_mut() { e.bounds = Some((200, 100, 600, 400)); }
        lifecycle_register(frame_surface, LifecycleState::Visible);
        pdx_call(SLOT_DISPLAY, 0xEC, frame_surface, (100u64) << 32 | 200u64, (400u64) << 32 | 600u64);
        ADOPTED[index] = true;
        adopted += 1;
        sex_pdx::serial_record!("[shell.app.adopted] target={} surface={} frame={}", APP_CUSTODY[index].as_ref().map_or(0, |e| e.target), frame_surface, slot_idx + 10);
    }
    tile_active_scene_frames();
    let shown = lay_out_windows_again();
    sex_pdx::serial_record!("[shell.restarted] restarts={} adopted={} windows={}", sex_pdx::crash_log::restarts(), adopted, shown);
}

/// Display was started again (it announces itself ready a second time). Its scene is
/// empty: register as window manager again, put the cursor and the active scene's
/// windows back, and send every view's content and the focus again.
pub(crate) unsafe fn display_came_back() {
    DISPLAY_SCALE.cancel();
    if let Ok(physical)=sex_pdx::display_boot::physical(){sex_pdx::desktop_style::set_ui_scale(sex_pdx::desktop_style::chrome::fit_scale(desktop_width()as u32,physical.scale,silkbar_model::MIN_CHROME_WIDTH));}
    static mut COMEBACKS: u32 = 0;
    COMEBACKS += 1;
    // Display forgot what was shared: the share ends, and its program hears so.
    if SHARE.picking.is_some() { share_finish(None); }
    if SHARE.sharing.is_some() { share_effect(SHARE.stop(true)); }
    let _ = raw_pdx_call(SLOT_DISPLAY, OP_REGISTER_WM, sex_pdx::crash_log::restarts(), 0, 0);
    let (cx, cy) = (desktop_width() / 2, desktop_height() / 2);
    let _ = raw_pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_CURSOR, (cy as u64) << 32 | cx as u64, (18u64 << 32) | 12u64);
    send_scene_render_tokens();
    // SilkBar draws the bar from what it is told: tell it the workspace and focus again.
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_WORKSPACE_ACTIVE, ACTIVE_SCENE_IDX as u64, 0, 0);
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_FOCUS_STATE, 1, selected_window_options_mask() as u64, 0);
    sync_scene_visibility();
    for view in SPINDLE_VIEWS.iter_mut() { view.refresh(); }
    for view in DOCUMENT_VIEWS.iter_mut() { view.refresh(); }
    let shown = lay_out_windows_again();
    linen_paint_surface();
    if FOCUSED_SURFACE_ID != 0 { pdx_call(SLOT_DISPLAY, 0xED, FOCUSED_SURFACE_ID, 0, 0); }
    sex_pdx::serial_record!("[shell.display.back] times={} windows={} focus={}", COMEBACKS, shown, FOCUSED_SURFACE_ID);
}

pub(crate) unsafe fn spindle_view_poll(){
    for (i,(target,frame,slot)) in app_catalog::spindle_views().map(|s|(s.target,s.frame(),s.route_slot)).enumerate(){
        let live=APP_CUSTODY.iter().flatten().any(|e|e.target==target && !e.dead && !e.close_pending);
        let ready=desktop_content_ready(frame);
        SPINDLE_VIEWS[i].poll(live,ready,|notice|{
            let a=notice.args();let(status,_)=raw_pdx_call(slot,sex_pdx::spindle_view::OP,a[0],a[1],a[2]);
            if status==0 {sex_pdx::serial_record!("[shell.spindle.view.admitted] target={} task={} sequence={} w={} h={}",notice.target,notice.task,notice.sequence,notice.w,notice.h);Ok(())}else{Err(status)}
        });
    }
}

pub(crate) static mut LINEN_TEXT: linen_text_delivery::Outbox = linen_text_delivery::Outbox::atomic(SURFACE_ID_LINEN);
pub(crate) static mut PALETTE_TEXT: linen_text_delivery::Outbox = linen_text_delivery::Outbox::atomic(SURFACE_ID_COMMAND_PALETTE);
pub(crate) static mut PALETTE_VISIBILITY: linen_text_delivery::LatestOperation = linen_text_delivery::LatestOperation::new();
pub(crate) unsafe fn linen_queue_text(text: &[u8], color: u32, metadata: linen_text_delivery::Metadata) {
    assert!(LINEN_TEXT.queue(text,color,metadata), "Linen text exceeds fixed buffer");
}
pub(crate) fn display_admit(op: linen_text_delivery::Operation) -> linen_text_delivery::Admission {
    let (status,_) = pdx_call(SLOT_DISPLAY,op.opcode,op.surface,op.packed,op.control);
    match status {
        0 => linen_text_delivery::Admission::Accepted,
        sex_pdx::ERR_SERVICE_NOT_READY => linen_text_delivery::Admission::Full,
        error => linen_text_delivery::Admission::Rejected(error),
    }
}
pub(crate) unsafe fn linen_text_can_progress() -> bool {
    (LINEN_TEXT.pending() || LINEN_REPAINT_AFTER_CREATE) && desktop_state_validate(linen_text_delivery::Operation {
        opcode:0xEC,surface:SURFACE_ID_LINEN,packed:0,control:0 }).is_some()
}
pub(crate) unsafe fn desktop_text_receive(msg:&sex_pdx::PdxMessage)->bool {
    if msg.type_id!=1 {return false;}
    if let Some(receipt)=LINEN_TEXT.receive(msg.caller_pd,msg.arg0) {
        let m=receipt.metadata;
        sex_pdx::serial_record!("[linen.text.present] count={} first={} rows={} selected={} bytes={} committed_view=1 admitted=1 applied=1 pixels=unconfirmed",m.count,m.first,m.rows,m.selected,receipt.bytes);
        return true;
    }
    if let Some(receipt)=PALETTE_TEXT.receive(msg.caller_pd,msg.arg0) {
        sex_pdx::serial_record!("[launcher.text.admitted] complete=1 selected={} bytes={} applied=1 pixels=unconfirmed",receipt.metadata.selected,receipt.bytes);
        return true;
    }
    false
}
pub(crate) unsafe fn linen_text_poll() {
    // No admission receipt for text directed at an absent/minimized surface.
    // A restored slot has lost its payload; repaint the latest published view
    // only after create AND current chrome have both entered the display FIFO.
    if DESKTOP_STATES.pending_surface(SURFACE_ID_LINEN) || desktop_state_validate(linen_text_delivery::Operation {
        opcode:0xEC,surface:SURFACE_ID_LINEN,packed:0,control:0 }).is_none() {return;}
    if LINEN_REPAINT_AFTER_CREATE {
        LINEN_REPAINT_AFTER_CREATE=false;
        LINEN_TEXT.cancel();
        linen_paint_surface_fast();
        if DESKTOP_STATES.pending_surface(SURFACE_ID_LINEN) {return;}
    }
    match LINEN_TEXT.poll(4,display_admit) {
        linen_text_delivery::Poll::Complete(receipt) => {
            let m=receipt.metadata;
            sex_pdx::serial_record!("[linen.text.present] count={} first={} rows={} selected={} bytes={} committed_view=1 admitted=1",m.count,m.first,m.rows,m.selected,receipt.bytes);
        }
        linen_text_delivery::Poll::Rejected(error) => {
            sex_pdx::serial_record!("[linen.text.rejected] status={:#x} admitted=0",error);
        }
        _ => {}
    }
}
pub(crate) unsafe fn palette_text_poll() {
    if !COMMAND_PALETTE_OPEN || PALETTE_VISIBILITY.pending() {return;}
    if let linen_text_delivery::Poll::Complete(_) = PALETTE_TEXT.poll(4,display_admit) {
        sex_pdx::serial_record!("[launcher.text.admitted] complete=1");
    }
}
pub(crate) unsafe fn palette_visibility_poll() {
    match PALETTE_VISIBILITY.poll(display_admit) {
        linen_text_delivery::LatestPoll::Applied(op) => {
            if op.opcode==0xEC && COMMAND_PALETTE_OPEN {
                PALETTE_TEXT.cancel();
                if let Some(chrome)=frame_chrome_operation(COMMAND_PALETTE_FRAME_ID) {PALETTE_VISIBILITY.set(chrome);}
            } else if op.opcode==0xFD && COMMAND_PALETTE_OPEN { palette_render_list(); }
            sex_pdx::serial_record!("[shell.palette.visibility] open={} admitted=1",(op.opcode!=0xEE) as u8);
        }
        linen_text_delivery::LatestPoll::Rejected(error) => {
            sex_pdx::serial_record!("[shell.palette.visibility.rejected] status={:#x}",error);
        }
        _ => {}
    }
}

pub(crate) static mut LINEN_ASYNC: linen_async::Snapshot = linen_async::Snapshot::new();

/// Queue refresh; transport is serviced once per main-loop pass.
pub(crate) unsafe fn linen_fetch_remote_snapshot() {
    if !LINEN_ASYNC.busy() {
        LINEN_ASYNC.refresh(false);
        LINEN_REMOTE_FETCHED = true;
        sex_pdx::serial_record!("[linen.remote.snapshot.begin] async=1");
    }
}
pub(crate) unsafe fn linen_queue_open(object: u64, choice: u64) {
    let queued = LINEN_ASYNC.queue_open(object, choice);
    sex_pdx::serial_record!("[linen.open.queued] id={} accepted={}", object, queued as u8);
}
pub(crate) static mut WORKSPACE_REFRESH_PENDING:[bool;sex_pdx::app_lifecycle::SLOTS.len()]=[false;sex_pdx::app_lifecycle::SLOTS.len()];
/// An invalidation carries no selected object authority. Bind its request to
/// the immutable app/task catalog; actual liveness is checked before effects.
pub(crate) unsafe fn workspace_refresh_receive(msg:&sex_pdx::PdxMessage)->bool {
    if msg.type_id!=sex_pdx::document_view::WORKSPACE_CHANGED {return false;}
    let Some(index)=APP_CUSTODY.iter().position(|entry|entry.as_ref().map_or(false,|e|e.target==msg.caller_pd && e.allows_operation(msg.caller_task,msg.type_id,[msg.arg0,msg.arg1,msg.arg2]))) else {return true;};
    WORKSPACE_REFRESH_PENDING[index]=true;
    workspace_refresh_poll();
    true
}
/// At most one query per pending catalog member per turn. Transient custody
/// contention retains the read-only invalidation; Close/death cancels it.
pub(crate) unsafe fn workspace_refresh_poll() {
    for index in 0..WORKSPACE_REFRESH_PENDING.len() {
        if !WORKSPACE_REFRESH_PENDING[index]{continue;}
        let Some(entry)=APP_CUSTODY[index].as_ref().filter(|e|!e.dead&&!e.close_pending) else {WORKSPACE_REFRESH_PENDING[index]=false;continue;};
        match sex_pdx::app_lifecycle::info(entry.slot) {
            Err(sex_pdx::app_lifecycle::LIVE)=>{
                WORKSPACE_REFRESH_PENDING[index]=false;
                LINEN_ASYNC.refresh(true);
                sex_pdx::serial_record!("[linen.workspace.changed] target={} task={} refresh=queued read_only=1",entry.target,entry.task);
            }
            Err(sex_pdx::app_lifecycle::RETRY)=>{}
            _=>WORKSPACE_REFRESH_PENDING[index]=false,
        }
    }
}
pub(crate) unsafe fn linen_async_poll() {
    if let Some(request) = LINEN_ASYNC.request() {
        if pdx_call_checked(sex_pdx::SLOT_LINEN, request.opcode, request.args[0], request.args[1], request.args[2]).is_ok() {
            LINEN_ASYNC.sent();
        }
    }
}
/// A complete staged table is published once, retaining the latest HID selection.
pub(crate) unsafe fn linen_async_reply(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != 1 { return false; }
    if msg.caller_pd != 7 {
        if LINEN_ASYNC.busy() { sex_pdx::serial_record!("[linen.snapshot.foreign_reply] caller={} ignored=1",msg.caller_pd); }
        return false;
    }
    match LINEN_ASYNC.reply(msg.caller_pd, msg.type_id, msg.arg0) {
        linen_async::Reply::Published => {
            let mut next = [None; LINEN_MAX_OBJECTS];
            for (i, row) in LINEN_ASYNC.objects.iter().enumerate() {
                if let Some(o) = row {
                    next[i] = Some(LinenObject { object_id:o.id,
                        kind:if o.kind==1 {LinenObjectKind::Project}else{LinenObjectKind::Document},
                        state:LinenObjectState::Saved,parent_id:0,project_id:0,grant_ref:0,
                        linked_surface_id:0,flags:0,display_name:"[linen.remote]",
                        name:o.name,name_len:o.len,disk_path:o.disk });
                    sex_pdx::serial_record!("[linen.remote.entry] slot={} id={} kind={} name_len={}", i,o.id,o.kind,o.len);
                }
            }
            LINEN_REMOTE_REAL = LINEN_ASYNC.count != 0;
            if !LINEN_REMOTE_REAL {
                for (i,o) in LINEN_SEED_OBJECTS.iter().enumerate().take(LINEN_MAX_OBJECTS) { next[i]=Some(*o); }
            }
            let previous_selection = SELECTED_LINEN_OBJECT_ID;
            LINEN_OBJECTS = next;
            LINEN_REMOTE_FETCHED = true;
            if !LINEN_OBJECTS.iter().flatten().any(|o|o.object_id==previous_selection) { linen_select_first_valid_object(); }
            sex_pdx::serial_record!("[linen.remote.snapshot.ok] count={} unique=1 complete=1 selection_preserved={}", LINEN_ASYNC.count, (SELECTED_LINEN_OBJECT_ID==previous_selection && previous_selection!=0) as u8);
            linen_paint_surface_fast();
        }
        linen_async::Reply::Rejected => {
            LINEN_REMOTE_FETCHED = false;
            sex_pdx::serial_record!("[linen.remote.snapshot.rejected] preserve_view=1 async=1");
        }
        linen_async::Reply::OpenComplete(status) => { sex_pdx::serial_record!("[linen.open.complete] status={}",status); }
        _ => {}
    }
    true
}

/// Paint the current complete view and schedule a bounded asynchronous refresh.
/// An empty initial session can retry on a later paint event.
pub(crate) unsafe fn linen_paint_surface() {
    // Startup FIFO dispatch precedes initiating storage refreshes.
    if !startup_messages_pending() && (!LINEN_REMOTE_FETCHED || !LINEN_REMOTE_REAL) {
        LINEN_REMOTE_FETCHED = true;
        linen_fetch_remote_snapshot();
    }
    if linen_object_count() == 0 {
        linen_render_static_ui();
    } else {
        linen_render_object_list();
    }
}

/// Fast paint path: renders from current LINEN_OBJECTS (seeds or remote) without
/// blocking fetch. Safe for all dispatch paths (keyboard, mesh, palette).
/// Falls through to render helpers which are pure pdx_call fire-and-forget.
/// No linen_sync_reply(), no linen_fetch_remote_snapshot().
pub(crate) unsafe fn linen_paint_surface_fast() {
    let remote = LINEN_REMOTE_FETCHED;
    let count = linen_object_count();
    serial_println!("[linen.fast_paint] sid=200 objects={} ok=1 reason={}",
        count, if remote { "remote_ready" } else { "seeds_only" });
    if count == 0 {
        linen_render_static_ui();
    } else {
        linen_render_object_list();
    }
}

// ── J3: Quil Buffer Table ────────────────────────────────────────────────────
// In-memory, static-only Quil buffer model. No editor, parser, compiler, build.
// See docs/handoff/J3_QUIL_BUFFER_TABLE_V1.md

/// Maximum number of tracked Quil buffers.
pub(crate) const QUIL_MAX_BUFFERS: usize = 16;

/// Dynamic J4-created buffer IDs start here to avoid colliding with seed buffer IDs (1-6).
/// Seed buffers: 1-6 (manually curated, low namespace).
/// Dynamic buffers: QUIL_DYNAMIC_BUFFER_ID_BASE + object_id (high namespace, no overlap).
pub(crate) const QUIL_DYNAMIC_BUFFER_ID_BASE: u64 = 1000;

/// Maximum visible rows in the Quil buffer list placeholder UI.
pub(crate) const QUIL_LIST_MAX_ROWS: u8 = 8;
/// Header bar color: deep blue-purple, distinct from Linen teal-green header.
pub(crate) const QUIL_LIST_HEADER_COLOR: u32 = 0x00302E56;
/// Header bar height in pixels.
pub(crate) const QUIL_LIST_HEADER_H: u32 = 28;
/// Number of rows with visual accent bars (rect_indices 3-7 within MAX_RECTS=8).
pub(crate) const QUIL_LIST_ACCENT_BARS: u8 = 5;
/// Height of each buffer row in the list, in pixels.
pub(crate) const QUIL_LIST_ROW_H: u32 = 24;
/// Vertical gap between row fill rects, in pixels.
pub(crate) const QUIL_LIST_ROW_GAP: u32 = 2;
/// Background color for the Quil list area behind all rows.
pub(crate) const QUIL_LIST_BG_COLOR: u32 = 0x000C1420; // dark slate (matching Linen)
/// Width of the left accent bar per row, in pixels.
pub(crate) const QUIL_ACCENT_BAR_W: u32 = 5;
/// Kind of Quil buffer. Maps to H2 §2 workstation object types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum QuilBufferKind {
    Text = 0,
    Code = 1,
    DesignNote = 2,
    ReviewNote = 3,
    Diagnostic = 4,
    BuildOutput = 5,
    AgentTask = 6,
    LinenObjectView = 7,
}

/// Lifecycle state of a Quil buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum QuilBufferState {
    Allocated = 0,
    Open = 1,
    Dirty = 2,
    ReadOnly = 3,
    Closed = 4,
    Missing = 5,
}

/// Fixed-size Quil buffer record. All fields are scalar or fixed-cap.
#[derive(Debug, Clone, Copy)]
pub(crate) struct QuilBuffer {
    pub(crate) buffer_id: u64,
    pub(crate) kind: QuilBufferKind,
    pub(crate) state: QuilBufferState,
    pub(crate) linen_object_ref: u64,
    pub(crate) project_id: u64,
    pub(crate) grant_ref: u64,
    pub(crate) linked_surface_id: u64,
    pub(crate) flags: u32,
    pub(crate) display_name: &'static str,
}

/// In-memory Quil buffer table. No heap, no filesystem, no storage.
/// Indexed linearly; searched by buffer_id on access.
pub(crate) static mut QUIL_BUFFERS: [Option<QuilBuffer>; QUIL_MAX_BUFFERS] = [None; QUIL_MAX_BUFFERS];

/// Seed buffers for initial Quil workspace. 6 buffers covering key kinds.
pub(crate) const QUIL_SEED_BUFFERS: [QuilBuffer; 6] = [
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
pub(crate) fn quil_buffer_state_name(state: QuilBufferState) -> &'static str {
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
pub(crate) fn quil_buffer_kind_color(kind: QuilBufferKind) -> u32 {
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

