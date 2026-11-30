// SPDX-License-Identifier: GPL-3.0-only
//! Frame tabs, top bar and hover.
use crate::*;

const HOVER_FRAME_BODY: u32 = 1;    // app content area

/// Minimum width of a single tab block in the tab strip.
const FRAME_TAB_MIN_WIDTH_PX: i32 = SILK_CHROME_TEMPLATE_DEFAULT.tab_min_width_px;

/// Fourth title bar button: float / tile (decorations_glue.rs acts on it).
const FRAME_LIGHT_FLOAT: u32 = 4;

// ── Frame Tab Strip Helpers ─────────────────────────────────────────────────

/// Returns the number of valid tabs for the given frame.
pub(crate) unsafe fn frame_tab_count(frame_id: u32) -> u32 {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                return frame.tab_count as u32;
            }
        }
    }
    0
}

/// Returns the active tab index for the given frame, or 0 if no tabs.
unsafe fn frame_active_tab_index(frame_id: u32) -> u32 {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                return frame.active_tab as u32;
            }
        }
    }
    0
}

/// Detect which tab the pointer is over in the tab strip band.
/// Returns Some(tab_index) if the pointer is within a tab block in the
/// top rim band and outside the Frame Lights exclusion zone.
/// Tab blocks are sized as equal-width slots filling the available width.
/// Returns None if no tab is hit (lights zone, rim zone, content area).
pub(crate) unsafe fn frame_tab_at(frame_id: u32, x: i32, y: i32) -> Option<u32> {
    // Guard: only interactive tabs on frames that accept input.
    if !frame_accepts_input(frame_id) {
        return None;
    }
    let surface_id = active_surface_for_frame(frame_id)?;
    let bounds = get_surface_bounds(surface_id)?;
    let (sx, sy, sw, _sh) = bounds;

    // Determine chrome band height and light exclusion zone based on mode.
    let (band_height, exclusion) = if frame_has_top_bar(frame_id) {
        (frame_height(), frame_controls_end())
    } else {
        (FRAME_TAB_STRIP_PX, FRAME_TAB_LIGHT_EXCLUSION_PX)
    };

    // Must be in the chrome band (top bar or top rim).
    if y < sy || y >= sy + band_height {
        return None;
    }

    // Must be outside the Frame Lights exclusion zone.
    let tab_strip_start = sx + exclusion;
    if x < tab_strip_start {
        return None;
    }

    // Must not extend into the right rim edge band.
    let right_rim_start = sx + sw as i32 - frame_rim();
    if x >= right_rim_start {
        return None;
    }

    // Compute tab slot layout: equal-width slots.
    let tab_count = frame_tab_count(frame_id);
    if tab_count == 0 {
        return None;
    }

    let available_width = (right_rim_start - tab_strip_start).max(0);
    if available_width < FRAME_TAB_MIN_WIDTH_PX {
        // Available width too small for even one tab — treat entire area as tab 0.
        return Some(0);
    }

    let slot_w = available_width / tab_count as i32;
    let lx = x - tab_strip_start;
    let tab_index = (lx / slot_w.max(1)).min(tab_count as i32 - 1);
    Some(tab_index as u32)
}

/// Swap two tab slots within a frame's tab array.
/// Adjusts active_tab if the active tab is one of the swapped slots.
/// Returns false if indices are out-of-bounds, equal, or either slot is None.
pub(crate) unsafe fn swap_frame_tabs(frame_id: u32, idx_a: u8, idx_b: u8) -> bool {
    let frame = match FRAMES.iter_mut().find_map(|f| {
        if let Some(frame) = f {
            if frame.frame_id == frame_id { Some(frame) } else { None }
        } else {
            None
        }
    }) {
        Some(f) => f,
        None => return false,
    };
    if idx_a >= frame.tab_count || idx_b >= frame.tab_count {
        return false;
    }
    if idx_a == idx_b {
        return true;
    }
    if frame.tabs[idx_a as usize].is_none() || frame.tabs[idx_b as usize].is_none() {
        return false;
    }
    frame.tabs.swap(idx_a as usize, idx_b as usize);
    if frame.active_tab == idx_a {
        frame.active_tab = idx_b;
    } else if frame.active_tab == idx_b {
        frame.active_tab = idx_a;
    }
    serial_println!("[silk.tab.reorder.swap] frame={} a={} b={}", frame_id, idx_a, idx_b);
    true
}

/// Send current tab metadata for the given frame to sexdisplay via OP_SURFACE_TAB_INFO.
/// Called after frame init, on tab changes, and on hover state transitions.
/// Packs chrome flags into arg2 bits 8-15:
///   bit 0 (8): SURFACE_CHROME_TOP_BAR
///   bit 1 (9): SURFACE_CHROME_FRAME_HOVER
///   bit 2 (10): SURFACE_CHROME_LIGHT_HOVER
///   bits 3-4 (11-12): hovered light kind
///   bit 5 (13): close_allowed
pub(crate) unsafe fn frame_chrome_operation(frame_id: u32) -> Option<linen_text_delivery::Operation> {
    let surface_id = match active_surface_for_frame(frame_id) {
        Some(sid) => sid,
        None => return None,
    };
    let tab_count = frame_tab_count(frame_id);
    let active_tab = frame_active_tab_index(frame_id);
    // Chrome flag byte (packed into arg2 bits 8-15):
    // bit 0 = top bar enabled
    let chrome_byte: u64 = if frame_has_top_bar(frame_id) { 1 } else { 0 };
    // bit 1 = frame hovered
    let frame_hovered: u64 = if HOVERED_FRAME_ID != 0 && HOVERED_FRAME_ID == frame_id { 1 } else { 0 };
    // bit 2 = light hovered, bits 3-4 = light kind
    let light_hovered: u64 = if frame_hovered != 0 && HOVERED_FRAME_LIGHT != FRAME_LIGHT_NONE { 1 } else { 0 };
    let light_kind: u64 = if light_hovered != 0 {
        match HOVERED_FRAME_LIGHT {
            FRAME_LIGHT_CLOSE => 0,
            FRAME_LIGHT_MINIMIZE => 1,
            FRAME_LIGHT_ZOOM => 2,
            FRAME_LIGHT_FLOAT => 3,
            _ => 3,
        }
    } else { 3 };
    let close_allowed: u64 = if frame_close_allowed(frame_id) { 1 } else { 0 };
    let chrome_flags = chrome_byte
        | (frame_hovered << 1)
        | (light_hovered << 2)
        | (light_kind << 3)
        | (close_allowed << 5);
    // Pack: low 8 bits = active_tab, bits 8-15 = chrome_flags byte, bits 16-19 = candy_tint.
    let candy_tint = frame_candy_tint(frame_id) as u64;
    let arg2 = (active_tab as u64) | (chrome_flags << 8) | (candy_tint << 16);
    Some(linen_text_delivery::Operation {opcode:OP_SURFACE_TAB_INFO,surface:surface_id,packed:tab_count as u64,control:arg2})
}

pub(crate) unsafe fn send_frame_tab_info(frame_id: u32) {
    let Some(op)=frame_chrome_operation(frame_id) else {return;};
    let surface_id=op.surface;let tab_count=op.packed;let active_tab=op.control&255;
    let flags=op.control>>8;let chrome_byte=flags&1;let frame_hovered=(flags>>1)&1;let light_hovered=(flags>>2)&1;
    let arg2=op.control;
    pdx_call(SLOT_DISPLAY, OP_SURFACE_TAB_INFO, surface_id, tab_count as u64, arg2);
    unsafe {
        static mut SHELL_TAB_INFO_SEND_BUDGET: u32 = 8;
        let b = &mut SHELL_TAB_INFO_SEND_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[shell.frame.tab.info.send] frame={} surface={} tabs={} active={} top_bar={} hover={} light={}/{:?}",
                frame_id, surface_id, tab_count, active_tab,
                chrome_byte, frame_hovered, HOVERED_FRAME_LIGHT,
                if light_hovered != 0 { "some" } else { "none" });
        }
    }
}

/// Toggle the top bar flag on the frame containing the currently focused surface.
/// Resolves the frame via selected_frame_id(), flips FRAME_FLAG_TOP_BAR,
/// and notifies sexdisplay via send_frame_tab_info() with updated chrome_flags.
/// Does not change focus, surface geometry, drag state, minimize, or zoom state.
/// Returns true if the toggle was applied.
pub(crate) unsafe fn toggle_top_bar_for_active_frame() -> bool {
    let frame_id = match selected_frame_id() {
        Some(fid) => fid,
        None => {
            unsafe {
                static mut TOP_BAR_TOGGLE_REJECT_BUDGET: u32 = 4;
                let b = &mut TOP_BAR_TOGGLE_REJECT_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[shell.frame.topbar.toggle.reject] reason=no_active_frame");
                }
            }
            return false;
        }
    };

    let new_state = !frame_has_top_bar(frame_id);
    set_frame_top_bar(frame_id, new_state);
    send_frame_tab_info(frame_id);
    // Chrome mode changed (top bar ↔ minimal) — all light positions have
    // shifted. Clear hover light to prevent stale light from a different
    // chrome geometry. Hover is re-evaluated on the next pointer event.
    HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;

    unsafe {
        static mut TOP_BAR_TOGGLE_BUDGET: u32 = 8;
        let b = &mut TOP_BAR_TOGGLE_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[shell.frame.topbar.toggle] frame={} enabled={}",
                frame_id, new_state as u32);
        }
    }
    snap_capture_layout();
    true
}

/// Switch the active tab of the given frame to `tab_index`.
/// Hides the old tab's surface via 0xEE, shows the new tab's surface via 0xEC
/// at the current frame geometry, updates focus, and notifies sexdisplay.
/// Returns true if the switch succeeded.
pub(crate) unsafe fn switch_to_tab(frame_id: u32, tab_index: u32) -> bool {
    // Guard: frame must accept input (active scene, non-minimized, alive, non-tombstoned).
    // The mouse-click path (via frame_tab_at) checks this earlier, but keyboard
    // paths (focus_next_tab, focus_prev_tab) call switch_to_tab directly.
    if !frame_accepts_input(frame_id) {
        return false;
    }
    // Validate frame and tab_index.
    let frame = match FRAMES.iter_mut().find_map(|f| {
        if let Some(frame) = f {
            if frame.frame_id == frame_id { Some(frame) } else { None }
        } else { None }
    }) {
        Some(f) => f,
        None => return false,
    };
    if tab_index as u8 >= frame.tab_count {
        return false;
    }
    if tab_index as u8 == frame.active_tab {
        return true; // already on this tab — not an error
    }

    // Get old and new surface IDs.
    let old_surface_id = match active_surface_for_frame(frame_id) {
        Some(sid) => sid,
        None => return false,
    };
    let new_surface_id = match &frame.tabs[tab_index as usize] {
        Some(tab) => tab.surface_id,
        None => return false,
    };
    if new_surface_id == old_surface_id {
        return true;
    }

    // Capture current geometry from old surface before hiding.
    let bounds = get_surface_bounds(old_surface_id);
    let (sx, sy, sw, sh) = match bounds {
        Some(b) => b,
        None => (frame.normal_x, frame.normal_y, frame.normal_w, frame.normal_h),
    };

    // Update active_tab before sending 0xEE/0xEC so that sexdisplay
    // renders the correct highlight when tab info is sent below.
    frame.active_tab = tab_index as u8;
    // Drop mutable borrow before calling other helpers.
    drop(frame);

    // Hide old surface on display.
    if surface_is_alive(old_surface_id) {
        pdx_call(SLOT_DISPLAY, 0xEE, old_surface_id, 0, 0);
    }
    // The shown tab's display slot is recreated empty; as on restore, a
    // fresh viewport sequence makes its live client repaint.
    for (index,frame) in app_catalog::document_views().map(|i|i.frame()).enumerate(){
        if new_surface_id==frame {DOCUMENT_VIEWS[index].refresh();}
    }
    for (index,frame) in app_catalog::spindle_views().map(|i|i.frame()).enumerate(){
        if new_surface_id==frame {SPINDLE_VIEWS[index].refresh();}
    }

    // Show new surface at captured geometry.
    pdx_call(SLOT_DISPLAY, 0xEC, new_surface_id,
        (sy as u64) << 32 | sx as u64,
        (sh as u64) << 32 | sw as u64);
    update_local_geometry(new_surface_id, sx, sy, sw, sh);

    // Set focus to new surface.
    try_set_focus(new_surface_id);

    // Clear any stale drag targeting the old surface.
    clear_drag_if_dead();
    // Clear stale hover light — the new active surface may have different
    // chrome geometry, making the old light position invalid.
    HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;

    // Notify sexdisplay of updated tab metadata.
    send_frame_tab_info(frame_id);

    unsafe {
        static mut TAB_SWITCH_BUDGET: u32 = 8;
        let b = &mut TAB_SWITCH_BUDGET;
        if *b > 0 {
            *b -= 1;
            serial_println!("[shell.frame.tab.switch] frame={} old={} new={} tab={}",
                frame_id, old_surface_id, new_surface_id, tab_index);
        }
    }
    snap_capture_layout();
    true
}

/// Update frame chrome hover state from current pointer position.
/// Called once per event loop iteration. Skips during active drag.
/// Returns true if hover state changed (for diagnostic gating).
/// Does not modify focus, drag, or any interaction state.
/// Does not produce FrameChrome hits yet — V1 only maps Surface hits to frames.
pub(crate) unsafe fn update_frame_hover_at(x: i32, y: i32) -> bool {
    // Skip during active drag or tab reorder — pointer is captured.
    if matches!(INTERACTION, InteractionState::Dragging { .. } | InteractionState::TabDragging { .. }) {
        return false;
    }

    let new_light: u32;
    let (new_frame_id, new_kind) = if y < desktop_bar_height() {
        // SilkBar area: no frame hover, no light hover.
        new_light = FRAME_LIGHT_NONE;
        (0u32, HOVER_NONE)
    } else {
        let target = hit_test_at(x, y);
        match target {
            HitTarget::Surface(sid) => {
                match frame_for_surface(sid) {
                    Some(fid) => {
                        new_light = frame_light_at(fid, x, y);
                        (fid, HOVER_FRAME_BODY)
                    }
                    None => {
                        new_light = FRAME_LIGHT_NONE;
                        (0u32, HOVER_NONE)
                    }
                }
            }
            HitTarget::FrameChrome { frame_id, kind } => {
                // Detect which frame light (close/minimize/zoom) the pointer
                // is over within the top rim band of the frame's active surface.
                new_light = frame_light_at(frame_id, x, y);
                (frame_id, kind)
            }
            HitTarget::None => {
                new_light = FRAME_LIGHT_NONE;
                (0u32, HOVER_NONE)
            }
        }
    };

    let prev_frame_id = HOVERED_FRAME_ID;
    let changed = prev_frame_id != new_frame_id || HOVER_KIND != new_kind;
    let light_changed = HOVERED_FRAME_LIGHT != new_light;
    if changed || light_changed {
        unsafe {
            static mut INTERACT_HOVER_BUDGET: u32 = 8;
            let b = &mut INTERACT_HOVER_BUDGET;
            if *b > 0 {
                *b -= 1;
                serial_println!("[shell.interact.hover] frame={} kind={} light={} x={} y={}",
                    new_frame_id, new_kind, new_light, x, y);
            }
        }
        unsafe {
            static mut HOVER_STATE_CHANGE_BUDGET: u32 = 6;
            let b = &mut HOVER_STATE_CHANGE_BUDGET;
            if *b > 0 {
                *b -= 1;
                if new_frame_id != 0 {
                    serial_println!("[shell.frame.hover.set] frame={} kind={}", new_frame_id, new_kind);
                } else {
                    serial_println!("[shell.frame.hover.clear]");
                }
            }
        }
        HOVERED_FRAME_ID = new_frame_id;
        HOVER_KIND = new_kind;
        HOVERED_FRAME_LIGHT = new_light;
        if light_changed {
            unsafe {
                static mut FRAME_LIGHT_HOVER_BUDGET: u32 = 8;
                let b = &mut FRAME_LIGHT_HOVER_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[shell.frame.light.hover] frame={} light={}",
                        new_frame_id, new_light);
                }
            }
        }

        // B4: Update tab chrome visibility on hover change.
        if new_frame_id != 0 && frame_tab_count(new_frame_id) <= 1 {
            let chrome_on = frame_chrome_visible(new_frame_id);
            if chrome_on {
                unsafe {
                    static mut TAB_CHROME_SHOW_BUDGET: u32 = 8;
                    let b = &mut TAB_CHROME_SHOW_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!("[tab.chrome.show] frame={}", new_frame_id);
                    }
                }
            } else {
                unsafe {
                    static mut TAB_CHROME_HIDE_BUDGET: u32 = 4;
                    let b = &mut TAB_CHROME_HIDE_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!("[tab.chrome.hide] frame={}", new_frame_id);
                    }
                }
            }
        }
        // Multi-tab frames emit persist.multi on first hover if not already set.
        if new_frame_id != 0 && frame_tab_count(new_frame_id) > 1 && new_kind != HOVER_NONE {
            unsafe {
                static mut TAB_CHROME_PERSIST_BUDGET: u32 = 8;
                let b = &mut TAB_CHROME_PERSIST_BUDGET;
                if *b > 0 {
                    *b -= 1;
                    serial_println!("[tab.chrome.persist.multi] frame={}", new_frame_id);
                }
            }
        }
        // Notify sexdisplay immediately: clear hover on previous frame, set on new frame.
        if prev_frame_id != 0 && prev_frame_id != new_frame_id {
            send_frame_tab_info(prev_frame_id);
        }
        if new_frame_id != 0 {
            send_frame_tab_info(new_frame_id);
        }
    }
    changed || light_changed
}
