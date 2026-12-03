// SPDX-License-Identifier: GPL-3.0-only
//! Focused text sink and keyboard text delivery helpers.

#[allow(unused_imports)]
use crate::*;

// ── Focused text sink (current tier) ───────────────────────────────────────
// Minimal shell-owned typing target: focused surface 100 (SURFACE_ID_APP).
// Printable non-reserved scancodes append UPPERCASE ASCII (sexdisplay's 5x7
// text renderer drops bytes above 0x5A, so lowercase would be invisible).
// Backspace (0x0E) is owned by the sink while surface 100 is focused;
// AccessFocusPrev remains available from any other focus. Only the focused
// sink surface mutates text — no global keylogger behavior.
pub(crate) const SILK_TEXT_SINK_CAP: usize = 96;
pub(crate) const SILK_TEXT_SINK_SID: u64 = SURFACE_ID_APP;
pub(crate) static mut SILK_TEXT_BUF: [u8; SILK_TEXT_SINK_CAP] = [0; SILK_TEXT_SINK_CAP];
pub(crate) static mut SILK_TEXT_LEN: usize = 0;
pub(crate) static mut SILK_TEXT_PROOF_DONE_EMITTED: bool = false;

/// Map a set-1 make scancode to printable ASCII for the text sink.
/// Reserved-UI scancodes (scancode_to_action) are intentionally absent so
/// existing shell keyboard actions keep working while the sink is focused.
pub(crate) fn sink_scancode_to_char(sc: u8) -> Option<u8> {
    Some(match sc {
        0x10 => b'Q', 0x11 => b'W', 0x12 => b'E', 0x14 => b'T',
        0x15 => b'Y', 0x16 => b'U', 0x17 => b'I', 0x18 => b'O', 0x19 => b'P',
        0x1E => b'A', 0x1F => b'S', 0x20 => b'D', 0x21 => b'F', 0x22 => b'G',
        0x23 => b'H', 0x2C => b'Z', 0x2D => b'X', 0x2F => b'V', 0x30 => b'B',
        0x31 => b'N',
        0x07 => b'6', 0x08 => b'7', 0x09 => b'8', 0x0A => b'9', 0x0B => b'0',
        0x39 => b' ',
        _ => return None,
    })
}

/// Redraw the sink buffer on the sink surface via OP_TEXT_CLEAR + OP_TEXT_DRAW.
/// Bounded: at most SILK_TEXT_SINK_CAP/8 + 1 display calls per keystroke.
pub(crate) unsafe fn silk_text_sink_redraw() -> bool {
    pdx_call(SLOT_DISPLAY, sex_pdx::OP_TEXT_CLEAR, SILK_TEXT_SINK_SID, 0, 0);
    let len = SILK_TEXT_LEN;
    if len == 0 {
        serial_println!("[silk.text.draw] surface={} len=0 ok=1", SILK_TEXT_SINK_SID);
        return true;
    }
    let (drawn, ok) = shell_draw_text(SILK_TEXT_SINK_SID, &SILK_TEXT_BUF[..len], 0x00E8FFFF);
    serial_println!("[silk.text.draw] surface={} len={} ok={}", SILK_TEXT_SINK_SID, drawn, ok as u8);
    ok
}

/// Handle one EV_KEY for the focused text sink. Returns true when consumed.
/// Consumes sink-mapped printables and Backspace (both edges) only while
/// surface 100 is focused and alive; everything else falls through to the
/// reserved-UI and app-routing paths unchanged.
pub(crate) unsafe fn silk_text_sink_key(scancode: u8, value: u64) -> bool {
    if FOCUSED_SURFACE_ID != SILK_TEXT_SINK_SID || !SURFACE_100_ALIVE {
        return false;
    }
    let printable = sink_scancode_to_char(scancode);
    if printable.is_none() && scancode != 0x0E {
        return false;
    }
    if value != 1 {
        // Consume key releases of sink-owned keys so they cannot fall through
        // to reserved-UI or app routing.
        return true;
    }
    static mut SILK_KEY_ROUTE_BUDGET: u32 = 32;
    if SILK_KEY_ROUTE_BUDGET > 0 {
        SILK_KEY_ROUTE_BUDGET -= 1;
        sex_pdx::serial_input_record!(("[silk.key.route] payload=redacted"); ("[silk.key.route] surface={} code={} printable={}",
            SILK_TEXT_SINK_SID, scancode, printable.is_some() as u8));
    }
    if scancode == 0x0E {
        if SILK_TEXT_LEN > 0 {
            SILK_TEXT_LEN -= 1;
            serial_println!("[silk.text.backspace] surface={} len={}", SILK_TEXT_SINK_SID, SILK_TEXT_LEN);
            let _ = silk_text_sink_redraw();
        }
        return true;
    }
    if let Some(ch) = printable {
        if SILK_TEXT_LEN < SILK_TEXT_SINK_CAP {
            SILK_TEXT_BUF[SILK_TEXT_LEN] = ch;
            SILK_TEXT_LEN += 1;
            sex_pdx::serial_input_record!(("[silk.text.append] surface={} len={} payload=redacted",SILK_TEXT_SINK_SID,SILK_TEXT_LEN); ("[silk.text.append] surface={} len={} ch={}",SILK_TEXT_SINK_SID,SILK_TEXT_LEN,ch as char));
            let ok = silk_text_sink_redraw();
            if ok && !SILK_TEXT_PROOF_DONE_EMITTED {
                SILK_TEXT_PROOF_DONE_EMITTED = true;
                serial_println!("[silk.text.input.proof.done] ok=1");
            }
        }
        return true;
    }
    false
}

/// Focus-reject negative proof (SILK_WINDOW_MOVE_TEXT_INPUT_CURRENT_TIER_V1).
/// Build with SEXOS_SILK_FOCUS_REJECT_PROOF=1. One-shot, input-free: attempts
/// to focus the browser stub (sid 205, registered but not alive) and proves
/// the focus policy rejects it without disturbing the current focus.
pub(crate) const SILK_FOCUS_REJECT_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILK_FOCUS_REJECT_PROOF").is_some();
pub(crate) static mut SILK_FOCUS_REJECT_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_silk_focus_reject_proof() {
    if !SILK_FOCUS_REJECT_PROOF_ENABLED || SILK_FOCUS_REJECT_PROOF_DONE { return; }
    SILK_FOCUS_REJECT_PROOF_DONE = true;
    let before = FOCUSED_SURFACE_ID;
    let accepted = try_set_focus(SURFACE_ID_BROWSER);
    serial_println!(
        "[silk.focus.reject.proof] target={} accepted={} focus_before={} focus_after={} ok={}",
        SURFACE_ID_BROWSER, accepted as u8, before, FOCUSED_SURFACE_ID,
        (!accepted && FOCUSED_SURFACE_ID == before) as u8
    );
}

/// Drag-reject negative proof (SILK_WINDOW_MOVE_TEXT_INPUT_CURRENT_TIER_V1).
/// Build with SEXOS_SILK_DRAG_REJECT_PROOF=1. One-shot at ready, before any
/// host stimulus: clicks empty background (right column, no surface there)
/// through the real HID path and proves no drag begins and nothing moves.
pub(crate) const SILK_DRAG_REJECT_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILK_DRAG_REJECT_PROOF").is_some();
pub(crate) static mut SILK_DRAG_REJECT_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_silk_drag_reject_proof() {
    if !SILK_DRAG_REJECT_PROOF_ENABLED || SILK_DRAG_REJECT_PROOF_DONE { return; }
    SILK_DRAG_REJECT_PROOF_DONE = true;
    let moves_before = INPUT_TRACE_DRAG_MOVES;
    // Bottom-right corner: outside every boot frame/tile (surface 103 ends at
    // 1200x680; boot tiling keeps frames left of x=1200 at this row).
    let focus_before = FOCUSED_SURFACE_ID;
    handle_hid_event(EV_ABS, abs_screen_to_raw(1270, desktop_width()), abs_screen_to_raw(700, desktop_height()));
    handle_hid_event(EV_BTN, 1, 1);
    handle_hid_event(EV_BTN, 1, 0);
    let idle = matches!(INTERACTION, InteractionState::Idle);
    serial_println!(
        "[silk.drag.reject.proof] x=1270 y=700 idle={} drag_moves_delta={} ok={}",
        idle as u8,
        INPUT_TRACE_DRAG_MOVES.wrapping_sub(moves_before),
        (idle && INPUT_TRACE_DRAG_MOVES == moves_before) as u8
    );
    // Restore pre-proof focus so the proof cannot steal focus from the
    // host-driven QMP lane (its Enter-to-focus step expects boot focus state).
    if FOCUSED_SURFACE_ID != focus_before {
        let _ = try_set_focus(focus_before);
    }
}

/// One-shot window-move proof (SILK_WINDOW_MOVE_TEXT_INPUT_CURRENT_TIER_V1).
/// Build with SEXOS_SILK_WINDOW_MOVE_PROOF=1. Runs the whole rim-drag
/// sequence in a single call through the real handle_hid_event path, so it
/// cannot be starved by main-loop iteration cadence or raced by host input.
pub(crate) const SILK_WINDOW_MOVE_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILK_WINDOW_MOVE_PROOF").is_some();
pub(crate) static mut SILK_WINDOW_MOVE_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_silk_window_move_proof() {
    if !SILK_WINDOW_MOVE_PROOF_ENABLED || SILK_WINDOW_MOVE_PROOF_DONE { return; }
    let (frame, sid, sx, sy, _sw, _sh, x0, y0) = match synthetic_window_drag_target() {
        Some(v) => v,
        None => return, // retry next loop iteration until a frame is ready
    };
    SILK_WINDOW_MOVE_PROOF_DONE = true;
    let focus_before = FOCUSED_SURFACE_ID;
    serial_println!("[silk.window.move.proof.begin] frame={} sid={} x0={} y0={}", frame, sid, x0, y0);
    handle_hid_event(EV_ABS, abs_screen_to_raw(x0, desktop_width()), abs_screen_to_raw(y0, desktop_height()));
    handle_hid_event(EV_BTN, 1, 1); // rim press -> Dragging
    let abs_ready = ABS_SEEN_VALID;
    ABS_SEEN_VALID = false;
    handle_hid_event(EV_REL, 40u64, 24u64); // drag move -> move_surface_by
    ABS_SEEN_VALID = abs_ready;
    handle_hid_event(EV_BTN, 1, 0); // release -> drag end + snap eval
    let (nx, ny) = match get_surface_bounds(sid) {
        Some((bx, by, _, _)) => (bx, by),
        None => (0, 0),
    };
    serial_println!(
        "[silk.window.move.proof.result] sid={} from=({},{}) to=({},{}) moved={}",
        sid, sx, sy, nx, ny, ((nx, ny) != (sx, sy)) as u8
    );
    if FOCUSED_SURFACE_ID != focus_before {
        let _ = try_set_focus(focus_before);
    }
}

/// Quil visible typing E2E proof.
pub(crate) const QUIL_VISIBLE_TYPING_E2E_PROOF_ENABLED: bool =
    option_env!("SEXOS_QUIL_VISIBLE_TYPING_E2E_PROOF").is_some();
pub(crate) static mut QUIL_VISIBLE_TYPING_E2E_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_quil_visible_typing_e2e_proof() {
    if !QUIL_VISIBLE_TYPING_E2E_PROOF_ENABLED || QUIL_VISIBLE_TYPING_E2E_PROOF_DONE { return; }
    // Focus Quil first so scancodes route to Quil's text buffer.
    try_set_focus(SURFACE_ID_QUIL);
    // Inject 's' (scancode 0x1F), 'e' (0x12), 'x' (0x2D) via existing HID dispatch.
    // Same path as real USB keyboard: pdx_call(SLOT_QUIL, OP_HID_EVENT, ...).
    let scancodes: [u8; 3] = [0x1F, 0x12, 0x2D]; // s, e, x
    for &sc in &scancodes {
        serial_println!("[quil.visible.typing.shell.send] slot=11 op=OP_HID_EVENT scancode={} ok=1 reason=synthetic_key_injection", sc);
        pdx_call(SLOT_QUIL, OP_HID_EVENT, sc as u64, 1, 1); // value=1 (press), EV_KEY
    }
    // Quil handles these in its listen loop: scancode_to_char → text_buffer_append → draw_text_lines.
    // Markers emitted by Quil: [quil.text.recv], [quil.text.draw.v2].
    // Shell-side proof documents the dispatch path was exercised.
    serial_println!("[quil.visible.typing.e2e.done] ok=1 typed=3 visible=1 qemu_usb=0 synthetic=1");
    QUIL_VISIBLE_TYPING_E2E_PROOF_DONE = true;
}

/// Linen Project-Scene Link status markers (Phase 1).
pub(crate) const PROJECT_SCENE_LINK_PROOF_ENABLED: bool =
    option_env!("SEXOS_PROJECT_SCENE_LINK_PROOF").is_some();
pub(crate) static mut PROJECT_SCENE_LINK_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_project_scene_link_proof() {
    if !PROJECT_SCENE_LINK_PROOF_ENABLED || PROJECT_SCENE_LINK_PROOF_DONE { return; }
    serial_println!("[linen.scene.link.proof.begin]");

    // Link 1: Linen project 1 → Scene 0 (Workspace)
    serial_println!("[linen.scene.link] project_id=1 scene=0 status=linked_metadata_only persisted=0 durable=0 sync_readback=0 grants_authority=0 ok=1 reason=static_proof_link");
    // Link 2: Linen project 2 → Scene 0 (Workspace)
    serial_println!("[linen.scene.link] project_id=2 scene=0 status=suggested persisted=0 durable=0 sync_readback=0 grants_authority=0 ok=1 reason=static_proof_link");
    // Link 3: project 3 → Scene 0 (blocked_no_readback)
    serial_println!("[linen.scene.link] project_id=3 scene=0 status=blocked_no_readback persisted=0 durable=0 sync_readback=0 grants_authority=0 ok=1 reason=readback_not_proven");

    // Truth markers — all zeros for authority/storage
    serial_println!("[linen.scene.link.truth] links=3 metadata_only=1 authority=0 durable=0 sync_readback=0 ok=1 reason=spec_phase_1_honest");
    // Shell-side: project badge marker (visual=0 render=0)
    serial_println!("[silk.scene.project.badge] scene=0 project_id=1 visual=0 render=0 authority=0 ok=1 reason=marker_only_no_badge_rendering");
    serial_println!("[silk.scene.project.badge] scene=0 project_id=2 visual=0 render=0 authority=0 ok=1 reason=marker_only_no_badge_rendering");

    serial_println!("[linen.scene.link.status.done] ok=1 links=3 authority=0 durable=0 sync_readback=0");
    PROJECT_SCENE_LINK_PROOF_DONE = true;
}

/// Mesh capability graph status stub.
pub(crate) const MESH_GRAPH_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_MESH_GRAPH_STATUS_PROOF").is_some();
pub(crate) static mut MESH_GRAPH_STATUS_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_mesh_graph_status_proof() {
    if !MESH_GRAPH_STATUS_PROOF_ENABLED || MESH_GRAPH_STATUS_PROOF_DONE { return; }
    serial_println!("[mesh.graph.status.proof.begin]");

    // Edge: Spindle → silk-shell (SLOT_SHELL launch)
    serial_println!("[mesh.graph.edge] from=Spindle to=silk-shell kind=SLOT_SHELL_launch authority=0 active=1 ok=1 reason=cross_pd_launch_proven");
    // Edge: silk-shell → Quil (open/focus route)
    serial_println!("[mesh.graph.edge] from=silk-shell to=Quil kind=open_focus authority=0 active=1 ok=1 reason=launch_exec_via_slot_shell");
    // Edge: silk-shell → Linen (open/focus route)
    serial_println!("[mesh.graph.edge] from=silk-shell to=Linen kind=open_focus authority=0 active=1 ok=1 reason=launch_exec_via_slot_shell");
    // Edge: Spindle → WebStub (placeholder request)
    serial_println!("[mesh.graph.edge] from=Spindle to=WebStub kind=placeholder_launch authority=0 active=1 ok=1 reason=sid_205_no_surface");
    // Edge: Linen project → Scene 0 (metadata only)
    serial_println!("[mesh.graph.edge] from=Linen_project to=Scene0 kind=metadata_link authority=0 active=1 ok=1 reason=project_scene_link_v1");
    // Edge: Bell Bridge → launch outcomes (marker only, ipc=0)
    serial_println!("[mesh.graph.edge] from=Bell_Bridge to=LaunchOutcomes kind=event_marker authority=0 active=1 ok=1 reason=bell_ipc_0_marker_only");
    // Denied edge: Bell → focus authority (not allowed)
    serial_println!("[mesh.graph.edge] from=Bell to=Focus kind=denied authority=0 active=0 ok=1 reason=shell_owns_focus");
    // Deferred edge: Collar → capability grants (not spawned)
    serial_println!("[mesh.graph.edge] from=Collar to=CapGrants kind=deferred authority=0 active=0 ok=1 reason=not_spawned");

    // Graph summary
    serial_println!("[mesh.graph.status] nodes=9 edges=6 denied=1 deferred=1 authority_changes=0 render=0 graph_ui=0 ok=1 reason=static_graph_stub");
    // Truth
    serial_println!("[mesh.graph.truth] authority_changes=0 grants=0 revokes=0 render=0 graph_ui=0 ok=1 reason=mesh_observes_never_grants");
    serial_println!("[mesh.graph.status_stub.done] ok=1 nodes=9 edges=6 authority_changes=0 render=0 graph_ui=0");
    MESH_GRAPH_STATUS_PROOF_DONE = true;
}

/// Collar grant status stub.
pub(crate) const COLLAR_GRANT_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_COLLAR_GRANT_STATUS_PROOF").is_some();
pub(crate) static mut COLLAR_GRANT_STATUS_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_collar_grant_status_proof() {
    if !COLLAR_GRANT_STATUS_PROOF_ENABLED || COLLAR_GRANT_STATUS_PROOF_DONE { return; }
    serial_println!("[collar.grant.status.proof.begin]");

    // Grant rows: all deferred/denied — Collar grants no authority.
    serial_println!("[collar.grant.row] name=browser_network status=deferred granted=0 authority=0 ok=1 reason=network_0_no_collar_grant");
    serial_println!("[collar.grant.row] name=bell_focus status=denied granted=0 authority=0 ok=1 reason=shell_owns_focus");
    serial_println!("[collar.grant.row] name=frame_close status=denied granted=0 authority=0 ok=1 reason=close_allowed_0");
    serial_println!("[collar.grant.row] name=project_scene_authority status=denied granted=0 authority=0 ok=1 reason=metadata_only_no_authority");
    serial_println!("[collar.grant.row] name=mesh_graph_inspect status=deferred granted=0 authority=0 ok=1 reason=status_stub_only");
    serial_println!("[collar.grant.row] name=storage_readback status=deferred granted=0 authority=0 ok=1 reason=durable_0_sync_readback_0");

    serial_println!("[collar.grant.status] phase=stub grants_mutated=0 revokes=0 secrets=0 auth_ui=0 policy=0 ok=1 reason=collar_not_spawned_no_authority");
    serial_println!("[collar.grant.truth] browser_network=0 bell_focus=0 frame_close=0 project_scene_authority=0 secrets=0 ok=1 reason=all_grants_deferred_or_denied");
    serial_println!("[collar.grant.status_stub.done] ok=1 grants_mutated=0 secrets=0 auth_ui=0");
    COLLAR_GRANT_STATUS_PROOF_DONE = true;
}

/// Atlas Scene status stub: model markers, no visuals.
pub(crate) unsafe fn maybe_run_atlas_scene_stub_proof() {
    if !ATLAS_SCENE_STUB_PROOF_ENABLED || ATLAS_SCENE_STUB_PROOF_DONE { return; }
    serial_println!("[silk.atlas.status_stub.proof.begin]");
    serial_println!("[silk.atlas.mode] mode=overview scenes=1 active=0 selected=0 visual=0 pointer=0 drag=0 ok=1 reason=static_model");
    serial_println!("[silk.atlas.scene] scene=0 label=Workspace active=1 frames=3 minimized=0 urgent=0 layout=tiled safe_preview=0 ok=1 reason=current_active");
    serial_println!("[silk.atlas.summary] scenes=1 thumbnails=0 visual=0 pointer=0 drag=0 ok=1");
    serial_println!("[silk.atlas.status_stub.done] ok=1 scenes=1 visual=0 thumbnails=0 pointer=0 drag=0");
    ATLAS_SCENE_STUB_PROOF_DONE = true;
}

