// SPDX-License-Identifier: GPL-3.0-only
//! Linen object table and list.
use crate::*;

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
const LINEN_LIST_MAX_ROWS: u8 = 8;

/// Header bar color: teal-green, top of Linen surface.
const LINEN_LIST_HEADER_COLOR: u32 = 0x0038563A;

/// Width of the left accent bar per row, in pixels.
const LINEN_ACCENT_BAR_W: u32 = 5;
const LINEN_UI_ROW_COLORS: [u32; 5] = [
    0x00_3060A0,  // PROJECTS
    0x00_6040A0,  // SEX MICROKERNEL
    0x00_306060,  // HANDOUTS
    0x00_805030,  // HANDOFFS
    0x00_204060,  // QUIL DRAFTS
];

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
unsafe fn linen_selected_object_accent() -> u32 {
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
