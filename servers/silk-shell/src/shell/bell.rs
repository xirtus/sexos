// SPDX-License-Identifier: GPL-3.0-only
//! Bell event ring and the Bell panel.
use crate::*;

/// Send an app event notification to the Bell server.
/// fire-and-forget via pdx_call (non-blocking, AsyncEnqueue edge).
/// arg0: category=0(Info) | urgency=1(Normal) at byte 1
pub(crate) unsafe fn bell_send_app_event(source: &str, event_id: u64) {
    let arg0: u64 = 0x00000100; // Info, Normal urgency, Public, StructuralMeta
    let arg1: u64 = event_id & 0xFF; // low 8 bits as action_id hint
    let arg2: u64 = 0;
    let (status, _) = pdx_call(SLOT_BELL, OP_BELL_NOTIFY, arg0, arg1, arg2);
    serial_println!(
        "[bell.app.event] source={} event_id={} ok={} reason={}",
        source, event_id,
        if status == 0 { 1u8 } else { 0u8 },
        if status == 0 { "fire_and_forget" } else { "enqueue_fail" }
    );
}

// ── J7: Bell Object Link Event Stub ──────────────────────────────────────────
// Shell-local Bell placeholder event for Linen→Quil buffer links.
// No real queue, no notification UI, no new PDX ops, no renderer changes.
// See docs/handoff/J7_BELL_OBJECT_LINK_EVENT_V1.md

/// Kinds of Bell events that can be emitted as shell-local stubs.
/// Real Bell will have a richer category/priority system (see G1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum BellEventKind {
    ObjectLinkedToBuffer = 0,
    ObjectOpenRequested = 1,
    OperationNeedsGrant = 2,
    DiagnosticOnly = 3,
}

/// A single Bell event record stored in the shell-local ring buffer.
/// V1 supports only ObjectLinkedToBuffer. Fixed-size scalars only.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct BellEvent {
    /// Monotonic event ID (incremented per stored event).
    pub(crate) event_id: u64,
    /// Event kind (V1: only ObjectLinkedToBuffer is actually emitted).
    pub(crate) kind: BellEventKind,
    /// The Linen object_id involved (0 if not applicable).
    pub(crate) object_id: u64,
    /// The Quil buffer_id involved (0 if not applicable).
    pub(crate) buffer_id: u64,
    /// Monotonic counter at time of event (for ordering).
    pub(crate) sequence: u64,
}

/// Shell-local Bell event ring buffer (size = power of 2 for efficient modulo).
/// Overwrites oldest entry when full. Mirrors TOMBSTONE_RING pattern.
const BELL_RING_CAP: usize = 16;
/// Ring buffer of Bell events. Index = write_index % BELL_RING_CAP.
static mut BELL_EVENTS: [Option<BellEvent>; BELL_RING_CAP] = [None; BELL_RING_CAP];
/// Next write index into the ring (monotonic, wraps via modulo).
static mut BELL_RING_WRITE_INDEX: u64 = 0;

/// Write an ObjectLinkedToBuffer event into the shell-local Bell ring.
/// Overwrites oldest entry when ring is full. Emits proof markers.
pub(crate) unsafe fn bell_record_event(object_id: u64, buffer_id: u64) {
    let idx = (BELL_RING_WRITE_INDEX as usize) % BELL_RING_CAP;
    let seq = BELL_EVENT_SEQUENCE;
    BELL_EVENT_SEQUENCE += 1;
    let prev = BELL_EVENTS[idx].replace(BellEvent {
        event_id: seq,
        kind: BellEventKind::ObjectLinkedToBuffer,
        object_id,
        buffer_id,
        sequence: BELL_RING_WRITE_INDEX,
    });
    BELL_RING_WRITE_INDEX += 1;
    if prev.is_some() {
        serial_println!("[bell.ring.overwrite] idx={} prev_event_id={}",
            idx, prev.unwrap().event_id);
    }
    serial_println!("[bell.ring.write] idx={} event_id={} object_id={} buffer_id={}",
        idx, seq, object_id, buffer_id);
}

/// Return the number of Bell events currently in the ring.
pub(crate) unsafe fn bell_ring_count() -> usize {
    let total = BELL_RING_WRITE_INDEX;
    if total == 0 { return 0; }
    core::cmp::min(total as usize, BELL_RING_CAP)
}

/// Iterate Bell events from newest to oldest, calling `f` for each.
/// Read-only. Does not mutate the ring. Bounded by BELL_RING_CAP.
unsafe fn bell_for_each_event<F>(mut f: F) where F: FnMut(&BellEvent) {
    let total = BELL_RING_WRITE_INDEX;
    let count = bell_ring_count();
    if count == 0 { return; }
    // Newest-first: iterate backwards from (total-1) % cap.
    let start = (total as usize).wrapping_sub(1) % BELL_RING_CAP;
    for i in 0..count {
        let idx = (start + BELL_RING_CAP - i) % BELL_RING_CAP;
        if let Some(ref ev) = BELL_EVENTS[idx] {
            f(ev);
        }
    }
}

/// Emit a shell-local Bell event for a Linen→Quil object link.
///
/// Validates object_id and buffer_id via existing local helpers, then writes
/// to the shell-local Bell ring and emits proof markers.
pub(crate) unsafe fn bell_emit_object_link_event(object_id: u64, buffer_id: u64) {
    serial_println!("[bell.event.stub] kind=ObjectLinkedToBuffer object_id={} buffer_id={}", object_id, buffer_id);

    // Validate object exists.
    let obj = linen_object_by_id(object_id);
    let obj_valid = obj.is_some();

    // Validate buffer exists and references the expected object.
    let buf = quil_buffer_by_id(buffer_id);
    let buf_valid = buf.is_some();

    if !obj_valid || !buf_valid {
        serial_println!("[bell.event.reject.missing] object_valid={} buffer_valid={}", obj_valid, buf_valid);
        serial_println!("[bell.event.done] reason=rejected");
        return;
    }

    let obj = obj.unwrap();
    let buf = buf.unwrap();

    // Verify the buffer actually references this object (cross-check).
    if buf.linen_object_ref != object_id {
        serial_println!("[bell.event.reject.missing] reason=buffer_ref_mismatch expected={} actual={}", object_id, buf.linen_object_ref);
        serial_println!("[bell.event.done] reason=rejected");
        return;
    }

    serial_println!(
        "[bell.event.object_link] object_id={} object_kind={} buffer_id={} buffer_kind={}",
        object_id,
        linen_object_kind_name(obj.kind),
        buffer_id,
        quil_buffer_kind_name(buf.kind),
    );

    // Write to shell-local ring buffer.
    bell_record_event(object_id, buffer_id);
    serial_println!("[bell.ring.done] count={} event_id={}",
        bell_ring_count(), BELL_EVENT_SEQUENCE - 1);

    // Refresh Bell surface if it is currently visible in the active scene.
    if bell_is_visible_in_active_scene() {
        serial_println!("[bell.render.refresh] reason=visible_after_link object_id={} buffer_id={}", object_id, buffer_id);
        bell_render_event_list();
    }

    serial_println!("[bell.event.done] reason=emitted");
}

/// Fill color for the Bell visual placeholder surface (attention red-orange).
const BELL_PLACEHOLDER_COLOR: u32 = 0x00402020;
/// Header bar height for the Bell event list, in pixels.
const BELL_LIST_HEADER_H: u32 = 28;
/// Height of each event row in the Bell list, in pixels.
const BELL_LIST_ROW_H: u32 = 26;
/// Gap between row fill rects in the Bell list, in pixels.
const BELL_LIST_ROW_GAP: u32 = 2;
/// Max rows with visual fill rects. Header takes rect_index=0; rows get 1-7.
const BELL_LIST_ROW_RECTS: u8 = 7;

static mut BELL_SELECTED_LANE: u8 = 0;

/// Return a deterministic accent color for a Bell event row based on event kind.
/// V1 only supports ObjectLinkedToBuffer. Color derived from linked object kind.
unsafe fn bell_row_color(ev: &BellEvent) -> u32 {
    match ev.kind {
        BellEventKind::ObjectLinkedToBuffer => {
            // Derive color from the linked object's kind if available.
            if let Some(obj) = linen_object_by_id(ev.object_id) {
                linen_kind_color(obj.kind)
            } else {
                0x00404060 // fallback muted blue-grey
            }
        }
        _ => 0x00404060, // fallback for unimplemented event kinds
    }
}

/// Count events visible in the Bell list (capped at BELL_LIST_ROW_RECTS).
pub(crate) unsafe fn bell_visible_event_count() -> u8 {
    let count = bell_ring_count();
    if count == 0 { return 0; }
    core::cmp::min(count as u8, BELL_LIST_ROW_RECTS)
}

/// Brighten a 0x00RRGGBB color for selected row highlighting.
/// Adds 0x40 (~25%) to each RGB component with per-channel clamping.
fn bell_selected_row_highlight(color: u32) -> u32 {
    let r = core::cmp::min(((color >> 16) & 0xFF).wrapping_add(0x40), 0xFF);
    let g = core::cmp::min(((color >> 8) & 0xFF).wrapping_add(0x40), 0xFF);
    let b = core::cmp::min((color & 0xFF).wrapping_add(0x40), 0xFF);
    (r << 16) | (g << 8) | b
}

/// Advance Bell selection to the next visible event row. Wraps around.
pub(crate) unsafe fn bell_select_next_row() {
    let count = bell_visible_event_count();
    if count <= 1 {
        serial_println!("[bell.selection.reject] reason=single_or_empty count={}", count);
        serial_println!("[bell.nav.move] old={} new={} total={}", BELL_SELECTED_ROW, BELL_SELECTED_ROW, count);
        return;
    }
    let current = BELL_SELECTED_ROW;
    let next = if current + 1 >= count { 0 } else { current + 1 };
    BELL_SELECTED_ROW = next;
    serial_println!("[bell.selection.next] prev={} next={}", current, next);
    serial_println!("[bell.nav.move] old={} new={} total={}", current, next, count);
    bell_render_event_list();
}

/// Move Bell selection to the previous visible event row. Wraps around.
pub(crate) unsafe fn bell_select_prev_row() {
    let count = bell_visible_event_count();
    if count <= 1 {
        serial_println!("[bell.selection.reject] reason=single_or_empty count={}", count);
        serial_println!("[bell.nav.move] old={} new={} total={}", BELL_SELECTED_ROW, BELL_SELECTED_ROW, count);
        return;
    }
    let current = BELL_SELECTED_ROW;
    let prev = if current == 0 { count - 1 } else { current - 1 };
    BELL_SELECTED_ROW = prev;
    serial_println!("[bell.selection.prev] prev={} next={}", current, prev);
    serial_println!("[bell.nav.move] old={} new={} total={}", current, prev, count);
    bell_render_event_list();
}

/// Return a copy of the Bell event at the currently selected visible row.
/// Iterates the ring newest-first (same order as bell_for_each_event)
/// to map BELL_SELECTED_ROW to the corresponding event. Returns None if
/// the ring is empty or the selected index has no event.
pub(crate) unsafe fn bell_selected_event_snapshot() -> Option<BellEvent> {
    let total = BELL_RING_WRITE_INDEX;
    let count = bell_ring_count();
    if count == 0 { return None; }
    let start = (total as usize).wrapping_sub(1) % BELL_RING_CAP;
    for i in 0..count {
        let idx = (start + BELL_RING_CAP - i) % BELL_RING_CAP;
        if let Some(ev) = BELL_EVENTS[idx] {
            if (i as u8) == BELL_SELECTED_ROW {
                return Some(ev);
            }
        }
    }
    None
}

/// Emit proof markers for the currently selected Bell event.
/// No action, no ack, no delete, no Bell PD. Proof-marker-only stub.
pub(crate) unsafe fn bell_emit_selected_event_detail_proof() {
    if FOCUSED_SURFACE_ID != SURFACE_ID_BELL_PLACEHOLDER {
        serial_println!("[bell.detail.reject] reason=not_focused");
        serial_println!("[bell.detail.open] event_id=0 ok=0 reason=not_focused");
        return;
    }
    let ev = match bell_selected_event_snapshot() {
        Some(e) => e,
        None => {
            serial_println!("[bell.detail.reject] reason=no_event");
            serial_println!("[bell.detail.open] event_id=0 ok=0 reason=no_event");
            return;
        }
    };
    serial_println!("[bell.detail.open] event_id={} kind={:?}", ev.event_id, ev.kind);
    BELL_DETAIL_OPEN = true;
    match ev.kind {
        BellEventKind::ObjectLinkedToBuffer => {
            serial_println!("[bell.detail.event] event_id={} kind=ObjectLinkedToBuffer object_id={} buffer_id={}",
                ev.event_id, ev.object_id, ev.buffer_id);
            serial_println!("[bell.detail.object_link] object_id={} buffer_id={}", ev.object_id, ev.buffer_id);
            serial_println!("[bell.detail.open] event_id={} ok=1 reason=ok", ev.event_id);
        }
        _ => {
            serial_println!("[bell.detail.reject] reason=unsupported_kind kind={:?}", ev.kind);
            serial_println!("[bell.detail.open] event_id={} ok=0 reason=unsupported_kind", ev.event_id);
        }
    }
    serial_println!("[bell.detail.done] event_id={}", ev.event_id);
}

pub(crate) unsafe fn bell_close_detail() {
    if BELL_DETAIL_OPEN {
        BELL_DETAIL_OPEN = false;
        serial_println!("[bell.detail.close] ok=1 reason=ok");
    } else {
        serial_println!("[bell.detail.close] ok=0 reason=not_open");
    }
}

pub(crate) unsafe fn bell_cycle_lane() -> bool {
    let old = BELL_SELECTED_LANE;
    BELL_SELECTED_LANE = if old >= 5 { 0 } else { old + 1 };
    serial_println!("[bell.lane.cycle] old={} new={} ok=1", old, BELL_SELECTED_LANE);
    true
}

/// Check whether the Bell surface is currently visible in the active scene.
/// Returns true only when the Bell frame exists in the active scene,
/// is not minimized, and the surface is alive/focusable.
unsafe fn bell_is_visible_in_active_scene() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == BELL_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
            {
                if let Some(sid) = active_surface_for_frame(BELL_FRAME_ID) {
                    if surface_is_alive(sid) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Render the Bell event list as row fill rects inside the Bell placeholder surface.
/// Uses existing multi-rect pattern (header + event rows). Read-only over ring.
pub(crate) unsafe fn bell_render_event_list() {
    let w = SURFACE_204_W;
    let h = SURFACE_204_H;
    if w == 0 || h == 0 { return; }

    // Clamp selected row to valid range after ring changes.
    let visible = bell_visible_event_count();
    if visible == 0 {
        BELL_SELECTED_ROW = 0;
    } else if BELL_SELECTED_ROW >= visible {
        let old = BELL_SELECTED_ROW;
        BELL_SELECTED_ROW = visible.wrapping_sub(1);
        serial_println!("[bell.selection.repair] old={} new={} count={}", old, BELL_SELECTED_ROW, visible);
    }
    serial_println!("[bell.selection.current] row={} visible={}", BELL_SELECTED_ROW, visible);

    serial_println!("[bell.event_list.render] w={} h={} count={}", w, h, bell_ring_count());

    // Draw header bar at top of surface (rect_index=0).
    // arg2 format: (rect_index<<56)|(color_rgb<<32)|(sh<<16)|sw
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_BELL_PLACEHOLDER,
        (0u64 << 32) | 0u64,  // position (0,0)
        ((BELL_PLACEHOLDER_COLOR as u64) << 32)
            | ((BELL_LIST_HEADER_H as u64) << 16)
            | w as u64);

    // Emit row markers and visual fill rects, newest-first.
    let mut rows_emitted: u8 = 0;
    let mut rects_sent: u8 = 0;
    bell_for_each_event(|ev| {
        if rows_emitted >= BELL_LIST_ROW_RECTS {
            serial_println!("[bell.event_list.skip] event_id={} reason=max_rows", ev.event_id);
            return;
        }
        let kind_name = match ev.kind {
            BellEventKind::ObjectLinkedToBuffer => "ObjectLinkedToBuffer",
            _ => "Unknown",
        };
        serial_println!("[bell.event_list.row] event_id={} kind={} object_id={} buffer_id={}",
            ev.event_id, kind_name, ev.object_id, ev.buffer_id);

        // Send visual row rect if within fill-rect slot budget (slots 1-7; slot 0 = header).
        if rows_emitted < BELL_LIST_ROW_RECTS {
            let rect_index = (rows_emitted as u64 + 1) & 0xF;
            let row_y = BELL_LIST_HEADER_H
                + rows_emitted as u32 * (BELL_LIST_ROW_H + BELL_LIST_ROW_GAP);
            let base_color = bell_row_color(ev);
            let row_color = if rows_emitted == BELL_SELECTED_ROW {
                let highlighted = bell_selected_row_highlight(base_color);
                serial_println!("[bell.selection_visual.row] event_id={} index={} base={:#010x} highlight={:#010x}",
                    ev.event_id, rows_emitted, base_color, highlighted);
                highlighted
            } else {
                base_color
            };
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_BELL_PLACEHOLDER,
                (row_y as u64) << 32 | 0u64,
                (rect_index << 56)
                    | ((row_color as u64) << 32)
                    | ((BELL_LIST_ROW_H as u64) << 16)
                    | w as u64);
            serial_println!("[bell.row_visual.rect] index={} event_id={} kind={} color={:#010x}",
                rect_index, ev.event_id, kind_name, row_color);
            rects_sent += 1;
        } else {
            serial_println!("[bell.row_visual.skip] event_id={} reason=rect_budget", ev.event_id);
        }
        rows_emitted += 1;
    });
    serial_println!("[bell.event_list.done] count={} rows={} rects={}", bell_ring_count(), rows_emitted, rects_sent);
    bell_render_lane_text();
}

pub(crate) unsafe fn bell_render_lane_text() {
    const ROW_W: usize = 20;
    let mut buf = [b' '; ROW_W * 3];
    let total = bell_ring_count();

    buf[0..11].copy_from_slice(b"BELL EVENTS");
    buf[12] = b'0' + ((total / 10) % 10) as u8;
    buf[13] = b'0' + (total % 10) as u8;

    // Latest event (newest write) — object/buffer ids, 2 digits each.
    if total > 0 {
        let idx = ((BELL_RING_WRITE_INDEX - 1) as usize) % BELL_RING_CAP;
        if let Some(ev) = BELL_EVENTS[idx] {
            let base = ROW_W;
            buf[base..base + 8].copy_from_slice(b"LAST OBJ");
            buf[base + 9] = b'0' + ((ev.object_id / 10) % 10) as u8;
            buf[base + 10] = b'0' + (ev.object_id % 10) as u8;
            buf[base + 12..base + 15].copy_from_slice(b"BUF");
            // buffer ids are QUIL_DYNAMIC_BUFFER_ID_BASE + obj — show low 2 digits.
            buf[base + 16] = b'0' + ((ev.buffer_id / 10) % 10) as u8;
            buf[base + 17] = b'0' + (ev.buffer_id % 10) as u8;
            let base2 = 2 * ROW_W;
            buf[base2..base2 + 4].copy_from_slice(b"ROW ");
            buf[base2 + 4] = b'0' + (BELL_SELECTED_ROW % 10);
        }
    } else {
        buf[ROW_W..ROW_W + 8].copy_from_slice(b"NO LINKS");
    }

    pdx_call(SLOT_DISPLAY, sex_pdx::OP_TEXT_CLEAR, SURFACE_ID_BELL_PLACEHOLDER, 0, 0);
    let mut history = [0u8; 512];
    let history_len = if NOTIFY_TOTAL > 0 { notify_history_text(&mut history) } else { 0 };
    let text: &[u8] = if history_len > 0 { &history[..history_len] } else { &buf };
    // The sound panel above the notifications.
    let mut all = [0u8; 1024];
    let panel = SOUND_PANEL.text(&mut all);
    let n = (panel + text.len()).min(all.len());
    all[panel..n].copy_from_slice(&text[..n - panel]);
    sex_pdx::serial_record!("[shell.sound.panel] {}", core::str::from_utf8(&all[..panel]).unwrap_or("?").replace('\n', " | "));
    let (_drawn, ok) = shell_draw_text(SURFACE_ID_BELL_PLACEHOLDER, &all[..n], 0x00E8FFFF);
    if history_len > 0 { sex_pdx::serial_record!("[shell.notify.history] count={} bytes={}", NOTIFY_TOTAL.min(NOTIFY_HISTORY), history_len); }
    static mut BELL_LANE_TEXT_BUDGET: u32 = 8;
    if BELL_LANE_TEXT_BUDGET > 0 {
        BELL_LANE_TEXT_BUDGET -= 1;
        serial_println!("[bell.lane.render.ok] total={} ok={}", total, ok as u8);
    }
}
