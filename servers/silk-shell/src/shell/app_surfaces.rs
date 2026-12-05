// SPDX-License-Identifier: GPL-3.0-only
//! App surface requests: admit an app window into the desktop.
use crate::*;

// ── App Surface Request Handler (APP_SURFACE_LAUNCH_CONTRACT_V1) ────────────
// Contract: a userland app-like PD requests one surface via IPC to silk-shell.
// Silk-shell validates, creates ShellFrame+ShellTab, registers lifecycle,
// and upserts on sexdisplay via 0xEC. App never writes framebuffer.
// Focus ownership remains shell-only.

/// Handle an app surface creation request from a userland PD (or synthetic proof).
/// Returns true if accepted and surface was created, false if rejected.
/// Rejection reasons:
///   - manifest unpack failure (bad version, reserved bits, unknown caps)
///   - zero surface_id
///   - zero title_id
///   - surface_id already registered
///   - surface_id < 200 (OS reserved range)
///   - unknown/denied capability bits
///   - no free frame slot
///
/// The caller_pd is kernel-authoritative (from PDX message). The manifest's
/// capability bits are validated: any unknown bit is rejected, and display
/// framebuffer ownership / shell policy ownership are NOT representable as
/// capability bits (they are denied-by-default).
pub(crate) unsafe fn handle_app_surface_req(surface_id: u64, title_id: u64, arg2: u64, caller_pd: u32) -> bool {
    handle_app_surface_req_inner(surface_id, title_id, arg2, caller_pd, false)
}

pub(crate) unsafe fn handle_app_surface_req_inner(surface_id: u64, title_id: u64, arg2: u64, caller_pd: u32, combined: bool) -> bool {
    // Unpack and validate manifest from combined args.
    let manifest = match AppManifest::unpack(surface_id, title_id, arg2) {
        Ok(m) => m,
        Err(()) => {
            serial_println!("[shell.app_surface.reject] reason=manifest_invalid sid={} arg2={:#x} caller={}",
                surface_id, arg2, caller_pd);
            return false;
        }
    };

    if !APP_CUSTODY.iter().flatten().any(|e| e.allows(caller_pd, manifest.surface_id, manifest.app_id)) {
        serial_println!("[shell.app_surface.reject] reason=catalog_authority sid={} caller={}", manifest.surface_id, caller_pd);
        return false;
    }
    let frame_surface=APP_CUSTODY.iter().flatten().find(|e|e.allows(caller_pd,manifest.surface_id,manifest.app_id)).unwrap().shell_surface().unwrap_or(manifest.surface_id);
    // Validate: non-zero surface_id
    if manifest.surface_id == 0 {
        serial_println!("[shell.app_surface.reject] reason=zero_surface_id caller={}", caller_pd);
        return false;
    }
    // Validate: non-zero title_id
    if manifest.title_id == 0 {
        serial_println!("[shell.app_surface.reject] reason=zero_title_id sid={} caller={}", manifest.surface_id, caller_pd);
        return false;
    }
    // An app this Shell took over after a restart may register again: answer it.
    if lifecycle_state(frame_surface).is_some() && APP_CUSTODY.iter().position(|e|e.as_ref().is_some_and(|e|e.target==caller_pd && e.surface==manifest.surface_id)).is_some_and(|i|ADOPTED[i]) {
        if let Some(entry) = APP_CUSTODY.iter_mut().flatten().find(|e|e.target==caller_pd && e.surface==manifest.surface_id) { entry.registration_reply=true; }
        shell_registration_reply_poll();
        return true;
    }
    // Validate: not already registered in lifecycle
    if lifecycle_state(frame_surface).is_some() {
        serial_println!("[shell.app_surface.reject] reason=already_registered sid={} caller={}", manifest.surface_id, caller_pd);
        return false;
    }
    // Validate: surface_id in user range (>= 200 avoids OS surface collision)
    if manifest.surface_id < 200 {
        serial_println!("[shell.app_surface.reject] reason=reserved_range sid={} caller={}", manifest.surface_id, caller_pd);
        return false;
    }
    // Validate: capability bits all known (implicitly denies display/shell ownership)
    // AppCapabilityBits::validate() already rejected unknown bits during unpack.
    // Log the declared capabilities for audit.
    if manifest.capabilities.bits() != 0 {
        serial_println!("[shell.app_surface.capabilities] sid={} caps={:#x} desc={} app_id={}",
            manifest.surface_id, manifest.capabilities.bits(),
            manifest.capabilities.describe(), manifest.app_id);
    }

    // Find free frame slot
    let mut frame_id: u32 = 0;
    let mut slot_idx: usize = 0;
    for (idx, slot) in FRAMES.iter_mut().enumerate() {
        if slot.is_none() {
            frame_id = (idx + 10) as u32; // dynamic frame IDs start at 10 to avoid collision with boot frames
            slot_idx = idx;
            break;
        }
    }
    if frame_id == 0 {
        serial_println!("[shell.app_surface.reject] reason=no_frame_slot sid={} caller={}", manifest.surface_id, caller_pd);
        return false;
    }

    // A hidden helper's frame lives off every workspace: no tile, no focus, not drawn.
    let scene = if sex_pdx::display_boot::quiet_desktop() && app_catalog::is_browser(caller_pd) {
        HIDDEN_SCENE
    } else {
        launch_place(caller_pd).unwrap_or(ACTIVE_SCENE_IDX)
    };
    let hidden = scene != ACTIVE_SCENE_IDX;
    // Create the frame with one tab
    FRAMES[slot_idx] = Some(ShellFrame {
        frame_id,
        active_tab: 0,
        tab_count: 1,
        tabs: {
            let mut t: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] = [None; MAX_TABS_PER_FRAME as usize];
            t[0] = Some(ShellTab {
                surface_id: frame_surface,
                title_id: manifest.title_id,
                flags: 0,
            });
            t
        },
        scene_id: scene,
        flags: FRAME_FLAG_TOP_BAR,
        normal_x: 200,
        normal_y: 100,
        normal_w: 600,
        normal_h: 400,
    });

    if let Some(e) = APP_CUSTODY.iter_mut().flatten().find(|e| e.surface == manifest.surface_id) {
        e.bounds = Some((200, 100, 600, 400));
    }
    // Register lifecycle as Visible
    lifecycle_register(frame_surface, if hidden { LifecycleState::Hidden } else { LifecycleState::Visible });

    // Upsert on sexdisplay via 0xEC (or combined upsert+clear+present via OP_WINDOW_OPEN_COMBINED)
    if hidden {
        pdx_call(SLOT_DISPLAY, 0xEE, frame_surface, 0, 0);
        sex_pdx::serial_record!("[shell.launch.placed] target={} surface={} scene={}", caller_pd, frame_surface, scene);
    } else if combined {
        let mut sent = false;
        for _ in 0..64 {
            match pdx_call(SLOT_DISPLAY, sex_pdx::app_lifecycle::OP_WINDOW_OPEN_COMBINED, frame_surface,
                (100u64) << 32 | 200u64,
                (400u64) << 32 | 600u64) {
                (0, _) => { sent = true; break; }
                (sex_pdx::ERR_SERVICE_NOT_READY, _) => sys_yield(),
                _ => break,
            }
        }
        if !sent { return false; }
    } else {
        pdx_call(SLOT_DISPLAY, 0xEC, frame_surface,
            (100u64) << 32 | 200u64,
            (400u64) << 32 | 600u64);
    }

    // A program's window carries its program's name until the program gives it one.
    if let Some(name) = bg_apps_glue::launch_title(caller_pd) {
        let words = (u64::from_le_bytes(name[..8].try_into().unwrap()), u64::from_le_bytes(name[8..].try_into().unwrap()));
        pdx_call(SLOT_DISPLAY, sex_pdx::app_lifecycle::OP_APP_TITLE, frame_surface, words.0, words.1);
    }

    // V3 Collar: auto-create grants from manifest capability bits.
    collar_auto_grant_from_manifest(&manifest);

    // Re-tile and focus the new surface
    tile_active_scene_frames();
    if !hidden { try_set_focus(frame_surface); }
    if scene != HIDDEN_SCENE { session_placed(frame_surface, scene); }

    sex_pdx::serial_record!("[shell.app_surface.accept] sid={} title_id={} frame={} caps={:#x} app_id={} caller={}",
        manifest.surface_id, manifest.title_id, frame_id,
        manifest.capabilities.bits(), manifest.app_id, caller_pd);
    if let Some(entry) = APP_CUSTODY.iter_mut().flatten().find(|e|e.target==caller_pd && e.surface==manifest.surface_id) {
        entry.registration_reply=true;
    }
    shell_registration_reply_poll();
    true
}
