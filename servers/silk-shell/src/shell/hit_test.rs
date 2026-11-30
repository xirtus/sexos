// SPDX-License-Identifier: GPL-3.0-only
//! Hit testing of surfaces and frame chrome.
use crate::*;

/// Check if (x, y) hits frame chrome (rim or tab strip) for a given surface.
/// Priority: tab strip > rim > None (content area).
/// Returns None if the surface has no frame, or point is in content area.
unsafe fn hit_test_surface_chrome(x: i32, y: i32, sid: u64) -> Option<HitTarget> {
    let bounds = get_surface_bounds(sid)?;
    let (sx, sy, sw, sh) = bounds;
    // One-shot frame bounds marker.
    unsafe {
        static mut CHROME_BOUNDS_BUDGET: u32 = 8;
        if CHROME_BOUNDS_BUDGET > 0 {
            CHROME_BOUNDS_BUDGET -= 1;
            serial_println!("[shell.frame.chrome.bounds] sid={} x={} y={} w={} h={} topbar_h={}",
                sid, sx, sy, sw, sh, frame_height());
        }
    }
    // Find the frame that owns this surface — no chrome for unowned surfaces (linen, standalone).
    let frame_id = frame_for_surface(sid)?;

    // Guard: only provide chrome hit-targets for frames that accept input
    // (active scene, non-minimized, alive, non-tombstoned).
    if !frame_accepts_input(frame_id) {
        return None;
    }

    // Determine chrome mode: top bar (default) vs minimal (4px rim).
    let top_bar = frame_has_top_bar(frame_id);
    let band_height = if top_bar { frame_height() } else { frame_rim() };
    let tab_exclusion = if top_bar { frame_controls_end() } else { FRAME_TAB_LIGHT_EXCLUSION_PX };
    unsafe {
        static mut DRAG_BOUNDS_BUDGET: u32 = 24;
        let b = &mut DRAG_BOUNDS_BUDGET;
        if *b > 0 {
            *b -= 1;
            let topbar_y0 = sy;
            let topbar_y1 = sy + band_height - 1;
            let rim_y0 = sy;
            let rim_y1 = sy + sh as i32 - 1;
            let draggable_x0 = sx;
            let draggable_x1 = sx + sw as i32 - 1;
            serial_println!(
                "[shell.drag.bounds] sid={} frame={} sx={} sy={} sw={} sh={} topbar_y0={} topbar_y1={} rim_y0={} rim_y1={} draggable_x0={} draggable_x1={}",
                sid, frame_id, sx, sy, sw, sh, topbar_y0, topbar_y1, rim_y0, rim_y1, draggable_x0, draggable_x1
            );
        }
    }

    // Tab strip (top band): highest priority. Gated on FRAME_TAB_STRIP_PX > 0.
    // In default mode, the tab strip uses the full top bar height.
    // The tab strip excludes the Frame Lights zone and the right rim band.
    // Lights are handled separately with higher priority in the click handler.
    if FRAME_TAB_STRIP_PX > 0 || top_bar {
        let strip_bot = sy + if top_bar { frame_height() } else { FRAME_TAB_STRIP_PX };
        let tab_strip_start = sx + tab_exclusion;
        let right_rim_start = sx + sw as i32 - frame_rim();
        if y >= sy && y < strip_bot
            && x >= tab_strip_start
            && x < right_rim_start
        {
            // Verify a tab exists at this position (not empty gap).
            if frame_tab_at(frame_id, x, y).is_some() {
                return Some(HitTarget::FrameChrome { frame_id, kind: FRAME_CHROME_TAB_STRIP });
            }
        }
    }

    // Title-bar window control buttons (Close, Minimise, Maximise, Float):
    // always take priority over the top-left resize corner so clicks on the
    // Red Close button are never stolen by resize.
    if top_bar && y >= sy && y < sy + band_height && x >= sx && x < sx + tab_exclusion {
        return Some(HitTarget::FrameChrome { frame_id, kind: FRAME_CHROME_RIM });
    }

    // Resize edge/corner zones: left, right, bottom edges and top-rim corners.
    // Top bar (band_height) is the drag handle; other rim zones become resize handles.
    let right = sx + sw as i32 - 1;
    let bottom = sy + sh as i32 - 1;
    let rz = FRAME_RESIZE_ZONE_PX;
    let on_left   = x >= sx && x < sx + rz;
    let on_right  = x > right - rz && x <= right;
    let on_top    = y >= sy && y < sy + rz;
    let on_bottom = y > bottom - rz && y <= bottom;
    let in_resize =
        on_bottom
        || ((on_left || on_right) && y >= sy + band_height)
        || ((on_left || on_right) && on_top);
    if in_resize {
        return Some(HitTarget::FrameChrome { frame_id, kind: FRAME_CHROME_RESIZE });
    }
    // Rim (drag band): top bar area is the drag handle after resize zones are intercepted.
    let in_rim =
        (x >= sx && x < sx + frame_rim())
        || (x > right - frame_rim() && x <= right)
        || (y >= sy && y < sy + band_height)
        || (y > bottom - frame_rim() && y <= bottom);
    if in_rim {
        return Some(HitTarget::FrameChrome { frame_id, kind: FRAME_CHROME_RIM });
    }

    None // content area — not a chrome hit
}

/// Perform a pure hit-test at (x, y), returning the typed target.
/// Priority order: focused surface (with chrome check) → z-order (with chrome check) → None.
/// Produces FrameChrome targets for rim/tab-strip hits on frame-owned surfaces.
/// Does NOT check SilkBar or trigger any side effects.
/// SilkBar intercept is handled separately by handle_silkbar_click().
pub(crate) unsafe fn hit_test_at(x: i32, y: i32) -> HitTarget {
    let focused = FOCUSED_SURFACE_ID;
    let is_parked_sid = |sid: u64| frame_for_surface(sid).is_some_and(|fid| frame_is_parked(fid));
    // A group's background tab keeps its old bounds but is not on screen.
    if !is_parked_sid(focused) && point_in_surface(x, y, focused) && shaped(x, y, focused) && layouts_glue::behind(focused).is_none() {
        // Chrome check: rim/tab-strip takes priority over content area.
        if let Some(chrome_target) = hit_test_surface_chrome(x, y, focused) {
            if let HitTarget::FrameChrome { frame_id, kind } = chrome_target {
                unsafe {
                    static mut CHROME_HIT_PRODUCED_BUDGET: u32 = 6;
                    let b = &mut CHROME_HIT_PRODUCED_BUDGET;
                    if *b > 0 {
                        *b -= 1;
                        serial_println!("[shell.hit_target.chrome] frame={} kind={} x={} y={}",
                            frame_id, kind, x, y);
                    }
                }
            }
            return chrome_target;
        }
        // Content-area hit on focused surface: verify frame accepts input.
        if let Some(fid) = frame_for_surface(focused) {
            if frame_accepts_input(fid) {
                return HitTarget::Surface(focused);
            }
            // Frame doesn't accept input — fall through to z-order.
        } else {
            // Non-frame surface (linen, standalone) — always hittable.
            return HitTarget::Surface(focused);
        }
    }
    for entry in APP_CUSTODY.iter().flatten() {
        let sid=entry.shell_surface().unwrap_or(entry.surface);
        if entry.dead || sid == focused || is_parked_sid(sid) || !point_in_surface(x,y,sid) || !shaped(x,y,sid) || layouts_glue::behind(sid).is_some() { continue; }
        if let Some(fid) = frame_for_surface(sid) {
            if frame_accepts_input(fid) {
                if let Some(chrome) = hit_test_surface_chrome(x,y,sid) { return chrome; }
                return HitTarget::Surface(sid);
            }
        }
    }
    let z_order = [SURFACE_ID_QUIL, SURFACE_ID_MESH, SURFACE_ID_COLLAR, SURFACE_ID_BELL_PLACEHOLDER, SURFACE_ID_LINEN, SURFACE_ID_TEST4,
                   SURFACE_ID_TEST3, SURFACE_ID_STATIC, SURFACE_ID_APP];
    for &sid in &z_order {
        if sid == focused || is_parked_sid(sid) || layouts_glue::behind(sid).is_some() { continue; }
        if !surface_is_alive(sid) {
            serial_println!("[shell.hit_test.skip] id={} reason=dead", sid);
            continue;
        }
        if point_in_surface(x, y, sid) && shaped(x, y, sid) {
            // Chrome check for z-order surfaces too (if frame-owned).
            if let Some(chrome_target) = hit_test_surface_chrome(x, y, sid) {
                if let HitTarget::FrameChrome { frame_id, kind } = chrome_target {
                    unsafe {
                        static mut CHROME_HIT_Z_BUDGET: u32 = 4;
                        let b = &mut CHROME_HIT_Z_BUDGET;
                        if *b > 0 {
                            *b -= 1;
                            serial_println!("[shell.hit_target.chrome] frame={} kind={} x={} y={} z=1",
                                frame_id, kind, x, y);
                        }
                    }
                }
                return chrome_target;
            }
            // Content-area hit on z-order surface: verify frame accepts input.
            if let Some(fid) = frame_for_surface(sid) {
                if frame_accepts_input(fid) {
                    return HitTarget::Surface(sid);
                }
                // Frame doesn't accept input — skip to next z-order.
                continue;
            } else {
                // Non-frame surface (linen, standalone) — always hittable.
                return HitTarget::Surface(sid);
            }
        }
    }
    HitTarget::None
}
/// Rounded-corner hit mask: a click in a see-through corner falls through.
unsafe fn shaped(x: i32, y: i32, sid: u64) -> bool { animations::in_shape(x, y, get_surface_bounds(sid), sex_pdx::desktop_style::ui_scale())
}

/// Extract the surface_id from a HitTarget, if it represents a surface hit.
unsafe fn hit_target_surface(target: HitTarget) -> Option<u64> {
    match target {
        HitTarget::Surface(sid) => Some(sid),
        _ => None,
    }
}

/// Classify a hit-target + silkbar flag into the diagnostic label used by
/// budgeted [shell.click.real.target] markers.
pub(crate) fn hit_target_label(target: HitTarget, silkbar_handled: bool) -> (&'static str, u64) {
    if silkbar_handled {
        ("chrome", 0u64)
    } else {
        match target {
            HitTarget::Surface(sid) => ("app", sid),
            HitTarget::FrameChrome { frame_id, .. } => ("chrome_frame", frame_id as u64),
            HitTarget::None => ("none", 0u64),
        }
    }
}
