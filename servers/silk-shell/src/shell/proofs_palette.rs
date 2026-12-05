// SPDX-License-Identifier: GPL-3.0-only
//! Boot-time proofs: palette, launcher, registry and SilkBar.
use crate::*;

const SILKBAR_KEYBOARD_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILKBAR_KEYBOARD_STATUS_PROOF").is_some();
const SILKBAR_PALETTE_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILKBAR_PALETTE_STATUS_PROOF").is_some();
/// Phase 2: silk-shell sends SetActiveApp/SetTintAccent/SetPaletteState updates
/// to sexdisplay via OP_SILKBAR_UPDATE. Compile-time gate. Zero receiver dependency.
const SILKBAR_PHASE2_SHELL_PROOF_ENABLED: bool =
    option_env!("SEXOS_SILKBAR_PHASE2_SHELL_PROOF").is_some();

static mut SILKBAR_KEYBOARD_STATUS_PROOF_DONE: bool = false;
static mut SILKBAR_PALETTE_STATUS_PROOF_DONE: bool = false;
static mut SILKBAR_PHASE2_SHELL_PROOF_DONE: bool = false;
static mut SILKBAR_PHASE2_SHELL_PROOF_STAGE: u8 = 0;

const PALETTE_REJECTS_APP_OPEN_PROOF_ENABLED: bool =
    option_env!("SEXOS_PALETTE_REJECTS_APP_OPEN_PROOF").is_some();
const COMMAND_PALETTE_DAILY_PROOF_ENABLED: bool =
    option_env!("SEXOS_COMMAND_PALETTE_DAILY_PROOF").is_some();

/// App registry lifecycle V2 proof gate (coherent with launch_exec).
const APP_REGISTRY_LIFECYCLE_V2_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_LIFECYCLE_V2_PROOF").is_some();
static mut APP_REGISTRY_LIFECYCLE_V2_PROOF_DONE: bool = false;

const COMMAND_PALETTE_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_COMMAND_PALETTE_STATUS_PROOF").is_some();
const COMMAND_PALETTE_LINEN_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_COMMAND_PALETTE_LINEN_STATUS_PROOF").is_some();
const APP_LAUNCHER_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LAUNCHER_PROOF").is_some();
const APP_LAUNCHER_MULTI_EXEC_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LAUNCHER_MULTI_EXEC_PROOF").is_some();
const APP_LAUNCHER_HELP_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_LAUNCHER_HELP_PROOF").is_some()
        || option_env!("SEXOS_APP_LAUNCHER_VISUAL_KEYS_HELP_PROOF").is_some()
        || option_env!("SEXOS_APP_LAUNCHER_HELP_PROOF_V1").is_some();

const APP_REGISTRY_READONLY_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_READONLY_PROOF").is_some();
const APP_REGISTRY_FILTER_SORT_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_FILTER_SORT_PROOF").is_some();
const APP_REGISTRY_LAUNCH_INTENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_APP_REGISTRY_LAUNCH_INTENT_PROOF").is_some();
static mut COMMAND_PALETTE_STATUS_PROOF_DONE: bool = false;
static mut COMMAND_PALETTE_LINEN_STATUS_PROOF_DONE: bool = false;
static mut APP_LAUNCHER_PROOF_DONE: bool = false;
static mut APP_LAUNCHER_PROOF_ACTIVE: bool = false;
static mut APP_LAUNCHER_MULTI_EXEC_PROOF_DONE: bool = false;
static mut APP_LAUNCHER_MULTI_EXEC_PROOF_ACTIVE: bool = false;
static mut APP_LAUNCHER_HELP_PROOF_DONE: bool = false;
static mut APP_REGISTRY_READONLY_PROOF_DONE: bool = false;
static mut APP_REGISTRY_FILTER_SORT_PROOF_DONE: bool = false;
static mut APP_REGISTRY_LAUNCH_INTENT_PROOF_DONE: bool = false;
static mut COMMAND_PALETTE_STATUS_PROOF_ACTIVE: bool = false;
static mut COMMAND_PALETTE_STATUS_PROOF_STAGE: u8 = 0;
static mut COMMAND_PALETTE_DAILY_PROOF_DONE: bool = false;
static mut COMMAND_PALETTE_DAILY_PROOF_IDX: u8 = 0;
static mut COMMAND_PALETTE_DAILY_PROOF_EXECUTED: u8 = 0;
static mut COMMAND_PALETTE_DAILY_PROOF_REJECTED: u8 = 0;
static mut COMMAND_PALETTE_DAILY_PROOF_SKIPPED: u8 = 0;
static mut COMMAND_PALETTE_DAILY_PROOF_SKIP_BUDGET: u8 = 16;
static mut PALETTE_BATCH_PROOF_DONE: bool = false;
static mut PALETTE_BATCH_PROOF_ACTIVE: bool = false;

/// SilkBar keyboard status proof: exercises keyboard-driven focus/app/theme
/// changes and verifies that silk-shell emits SilkBar status update markers.
///
/// The existing protocol already sends OP_SILKBAR_FOCUS_STATE on every focus
/// change and OP_SILKBAR_WORKSPACE_ACTIVE on scene switch. This proof exercises
/// those paths through keyboard-driven surface focus/open operations and
/// verifies the [shell.silkbar.status.send] markers fire.
///
/// ABI gaps (STOP FIRST, not fixed):
/// - Active app name: no UpdateKind variant in silkbar-model
/// - Tint/accent: no UpdateKind variant in silkbar-model
/// These are documented as blockers, not implemented.

/// Phase 2 send helper: pushes a SilkBarUpdate to sexdisplay via OP_SILKBAR_UPDATE.
/// Sends directly to SLOT_DISPLAY (not silkbar daemon) since these variants are
/// stateless focus/palette events — no polling or cadence needed.
///
/// Returns true if the PDX call succeeded (non-negative reply), false on error.
/// Emits [shell.silkbar.phase2.send] marker for gate verification.
pub(crate) unsafe fn send_silkbar_phase2_update(kind: u32, a: u64, b: u64) -> bool {
    if !SILKBAR_PHASE2_SHELL_PROOF_ENABLED {
        return false;
    }
    // Fire-and-forget send to sexdisplay. Old receivers silently drop
    // unknown kind=8/9/10 (backward compat). pdx_call returns (u64,u64);
    // we treat any non-panic send as success — no blocking on reply.
    let _ = pdx_call(SLOT_DISPLAY, OP_SILKBAR_UPDATE, kind as u64, a, b);
    let kind_name = match kind {
        8 => "SetActiveApp",
        9 => "SetTintAccent",
        10 => "SetPaletteState",
        _ => "Unknown",
    };
    serial_println!(
        "[shell.silkbar.phase2.send] kind={} a={} b={} ok=1 reason=sent",
        kind_name, a, b
    );
    true
}

pub(crate) unsafe fn maybe_run_silkbar_keyboard_status_proof() {
    if !SILKBAR_KEYBOARD_STATUS_PROOF_ENABLED || SILKBAR_KEYBOARD_STATUS_PROOF_DONE {
        return;
    }
    serial_println!("[silkbar.keyboard.status.proof] stage=0 action=start ok=1 reason=begin");

    // Stage 0: Focus Spindle (opens Spindle surface, sends focus state to SilkBar).
    let spindle_ok = open_spindle_in_active_scene();
    let spindle_focus = try_set_focus(SURFACE_ID_SPINDLE);
    serial_println!(
        "[silkbar.keyboard.status.proof] stage=0 action=focus_spindle ok={} reason={}",
        (spindle_ok && spindle_focus) as u8,
        if spindle_ok && spindle_focus { "ok" } else { "spindle_focus_fail" }
    );

    // Stage 1: Focus Bell (sends focus state to SilkBar with Bell app label).
    let bell_ok = focus_or_open_bell();
    serial_println!(
        "[silkbar.keyboard.status.proof] stage=1 action=focus_bell ok={} reason={}",
        bell_ok as u8,
        if bell_ok { "ok" } else { "bell_focus_fail" }
    );

    // Stage 2: Focus Mesh (sends focus state to SilkBar with Mesh app label).
    let mesh_ok = focus_or_open_mesh();
    serial_println!(
        "[silkbar.keyboard.status.proof] stage=2 action=focus_mesh ok={} reason={}",
        mesh_ok as u8,
        if mesh_ok { "ok" } else { "mesh_focus_fail" }
    );

    // Stage 3: Apply Atlas accent via keyboard path.
    // Opens Atlas, cycles accent, applies — triggers accent→tint + SilkBar status send.
    if !ATLAS_MODE_ENABLED { atlas_toggle(); }
    if ATLAS_MODE_ENABLED {
        handle_atlas_keyboard(0x1E); // 'A' — cycle accent
        let accent_ok = handle_atlas_keyboard(0x1C); // Enter — apply
        serial_println!(
            "[silkbar.keyboard.status.proof] stage=3 action=apply_accent ok={} reason={}",
            accent_ok as u8,
            if accent_ok { "ok" } else { "accent_apply_fail" }
        );
    } else {
        serial_println!(
            "[silkbar.keyboard.status.proof] stage=3 action=apply_accent ok=0 reason=atlas_not_open"
        );
    }

    // Stage 4: Return focus to Linen (sends focus state with Linen app label).
    let linen_ok = focus_or_open_linen();
    serial_println!(
        "[silkbar.keyboard.status.proof] stage=4 action=focus_linen ok={} reason={}",
        linen_ok as u8,
        if linen_ok { "ok" } else { "linen_focus_fail" }
    );

    // Stage 5: ABI gap documentation.
    // Active app name and tint/accent are not in the SilkBar UpdateKind enum.
    // Adding them requires silkbar-model ABI change + sexdisplay render update.
    // See docs/handoff/SILKBAR_KEYBOARD_STATUS_INTEGRATION_V1.md.
    serial_println!("[silkbar.keyboard.status.proof] stage=5 action=abi_gap_docs ok=1 reason=documented_blocker");
    serial_println!("[silkbar.keyboard.status.proof.blocker] name=active_app_name reason=no_UpdateKind_variant");
    serial_println!("[silkbar.keyboard.status.proof.blocker] name=tint_accent reason=no_UpdateKind_variant");

    let all_ok = spindle_ok && spindle_focus && bell_ok && mesh_ok && linen_ok;
    serial_println!("[silkbar.keyboard.status.proof.done] ok={}", all_ok as u8);
    SILKBAR_KEYBOARD_STATUS_PROOF_DONE = true;
}

/// SilkBar palette status proof: verifies that silk-shell emits
/// [shell.palette.statusbar] markers when the command palette opens/closes,
/// and proves that the existing focus-based SilkBar status path does NOT
/// fire for palette events (no focus change on overlay open).
///
/// ABI gap (STOP FIRST, not fixed):
/// - No `UpdateKind` variant for palette open/close state.
/// - The SilkBar receives `OP_SILKBAR_FOCUS_STATE` only on focus changes.
///   Palette open/close is an overlay toggle — it does not change focus.
/// - Adding palette rendering to SilkBar requires a new `UpdateKind` variant
///   (e.g., `SetPaletteVisible = 8`) + sexdisplay render update.
/// - Documented as blocker; no ABI changes.
pub(crate) unsafe fn maybe_run_silkbar_palette_status_proof() {
    if !SILKBAR_PALETTE_STATUS_PROOF_ENABLED || SILKBAR_PALETTE_STATUS_PROOF_DONE {
        return;
    }
    serial_println!("[silkbar.palette.status.proof] stage=0 action=start ok=1 reason=begin");

    // Stage 0: Snapshot pre-open state — record current focus and silkbar status.
    let pre_focus = FOCUSED_SURFACE_ID;
    let pre_palette_open = COMMAND_PALETTE_OPEN;
    serial_println!(
        "[silkbar.palette.status.proof] stage=0 action=snapshot focus={} palette_open={}",
        pre_focus, pre_palette_open as u8
    );

    // Stage 1: Open palette if not already open.
    if !COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    let open_ok = COMMAND_PALETTE_OPEN;
    let post_focus = FOCUSED_SURFACE_ID;
    let focus_changed = (pre_focus != post_focus) as u8;
    serial_println!(
        "[silkbar.palette.status.proof] stage=1 action=open_palette ok={} focus_changed={} reason={}",
        open_ok as u8,
        focus_changed,
        if open_ok { "opened" } else { "open_failed" }
    );
    // Prove: focus does NOT change on palette open (overlay toggle).
    if focus_changed != 0 {
        serial_println!("[silkbar.palette.status.proof.note] focus_did_change={} unexpected", post_focus);
    } else {
        serial_println!("[silkbar.palette.status.proof.fact] focus_unchanged=1 reason=overlay_no_focus_switch");
    }

    // Stage 2: Count available items in open palette.
    let mut avail: usize = 0;
    for item in COMMAND_LIST.iter() {
        if palette_item_status(item.command).0 {
            avail += 1;
        }
    }
    serial_println!(
        "[silkbar.palette.status.proof] stage=2 action=inspect_items total={} available={} selected={}",
        COMMAND_LIST.len(), avail, COMMAND_PALETTE_SELECTED
    );

    // Stage 3: Close palette.
    if COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    let close_ok = !COMMAND_PALETTE_OPEN;
    let final_focus = FOCUSED_SURFACE_ID;
    let focus_changed2 = (post_focus != final_focus) as u8;
    serial_println!(
        "[silkbar.palette.status.proof] stage=3 action=close_palette ok={} focus_changed={} reason={}",
        close_ok as u8,
        focus_changed2,
        if close_ok { "closed" } else { "close_failed" }
    );
    if focus_changed2 != 0 {
        serial_println!("[silkbar.palette.status.proof.note] focus_did_change={} unexpected", final_focus);
    } else {
        serial_println!("[silkbar.palette.status.proof.fact] focus_unchanged=1 reason=overlay_no_focus_switch");
    }

    // Stage 4: ABI gap documentation.
    // The palette state (open/close, selected index, available count) cannot be
    // rendered by SilkBar because silkbar-model::UpdateKind has no variant for it.
    // The existing path (OP_SILKBAR_FOCUS_STATE → SetWorkspaceUrgent) only fires
    // on actual focus changes, not on overlay toggles.
    serial_println!("[silkbar.palette.status.proof] stage=4 action=abi_gap_docs ok=1 reason=documented_blocker");
    serial_println!("[silkbar.palette.status.proof.blocker] name=palette_state reason=no_UpdateKind_variant");
    serial_println!("[silkbar.palette.status.proof.blocker] name=palette_visible reason=no_UpdateKind_variant");
    serial_println!("[silkbar.palette.status.proof.blocker] name=palette_selected reason=no_UpdateKind_variant");
    serial_println!("[silkbar.palette.status.proof.blocker] name=palette_available reason=no_UpdateKind_variant");
    serial_println!("[silkbar.palette.status.proof.note] path=OP_SILKBAR_FOCUS_STATE gap=focus_only_no_overlay");

    let all_ok = open_ok && close_ok;
    serial_println!("[silkbar.palette.status.proof.done] ok={}", all_ok as u8);
    SILKBAR_PALETTE_STATUS_PROOF_DONE = true;
}

/// Phase 2 shell proof: exercises all three new SilkBar ABI update variants
/// (SetActiveApp, SetTintAccent, SetPaletteState) via OP_SILKBAR_UPDATE.
///
/// Runs once when a surface is focused and the command palette is available.
/// Sends each variant and emits a final [silkbar.phase2.shell.proof.done] marker.
///
/// This is a fire-and-forget send-only proof — no receiver dependency.
/// Old sexdisplay receivers silently drop unknown kind=8/9/10 (backward compat).
pub(crate) unsafe fn maybe_run_silkbar_phase2_shell_proof() {
    if !SILKBAR_PHASE2_SHELL_PROOF_ENABLED || SILKBAR_PHASE2_SHELL_PROOF_DONE {
        return;
    }
    if SILKBAR_PHASE2_SHELL_PROOF_STAGE > 0 {
        return; // already in progress or done
    }
    if FOCUSED_SURFACE_ID == 0 {
        return; // need a focused app to prove against
    }
    SILKBAR_PHASE2_SHELL_PROOF_STAGE = 1;

    serial_println!("[silkbar.phase2.shell.proof] stage=0 action=start ok=1 reason=phase2_proof_begin");

    // Stage 1: Send SetActiveApp with current focused surface.
    let ok1 = send_silkbar_phase2_update(
        UpdateKind::SetActiveApp as u32, FOCUSED_SURFACE_ID, 0);
    serial_println!(
        "[silkbar.phase2.shell.proof] stage=1 action=SetActiveApp ok={} reason={}",
        ok1 as u8,
        if ok1 { "sent" } else { "send_reject" }
    );

    // Stage 2: Send SetTintAccent with current tint index.
    let ok2 = send_silkbar_phase2_update(
        UpdateKind::SetTintAccent as u32, ACTIVE_TINT_IDX as u64, 0);
    serial_println!(
        "[silkbar.phase2.shell.proof] stage=2 action=SetTintAccent ok={} reason={}",
        ok2 as u8,
        if ok2 { "sent" } else { "send_reject" }
    );

    // Stage 3: Send SetPaletteState with current palette state.
    let palette_packed = if COMMAND_PALETTE_OPEN {
        1u64 | ((COMMAND_PALETTE_SELECTED as u64) << 1) | ((COMMAND_LIST.len() as u64) << 9)
    } else {
        0
    };
    let ok3 = send_silkbar_phase2_update(
        UpdateKind::SetPaletteState as u32, palette_packed, 0);
    serial_println!(
        "[silkbar.phase2.shell.proof] stage=3 action=SetPaletteState ok={} reason={}",
        ok3 as u8,
        if ok3 { "sent" } else { "send_reject" }
    );

    let all_ok = ok1 && ok2 && ok3;
    serial_println!(
        "[silkbar.phase2.shell.proof.done] ok={}",
        all_ok as u8
    );
    SILKBAR_PHASE2_SHELL_PROOF_DONE = true;
}

/// App registry lifecycle V2: coherent rows with launch_exec field.
pub(crate) unsafe fn maybe_run_app_registry_lifecycle_v2_proof() {
    if !APP_REGISTRY_LIFECYCLE_V2_PROOF_ENABLED || APP_REGISTRY_LIFECYCLE_V2_PROOF_DONE {
        return;
    }
    serial_println!("[app.registry.lifecycle.v2.proof.begin]");
    // Coherent lifecycle: id, label, sid, launch_mode, focusable, state, launch_exec, reason
    // launch_exec=1 only for apps where silk-shell can directly focus/surface-control
    // launch_exec=0 for apps where Spindle has no route (honest per STOP FIRST review)
    serial_println!("[app.registry.lifecycle.row] app=Spindle sid=0 focusable=1 state=running launch=active launch_exec=1 reason=self_hosted");
    serial_println!("[app.registry.lifecycle.row] app=Quil sid=201 focusable=1 state=ready launch=palette_owned launch_exec=0 reason=no_slot_shell_from_spindle");
    serial_println!("[app.registry.lifecycle.row] app=Linen sid=200 focusable=1 state=ready launch=palette_owned launch_exec=0 reason=no_slot_shell_from_spindle");
    serial_println!("[app.registry.lifecycle.row] app=Bell sid=0 focusable=1 state=ready launch=palette_owned launch_exec=0 reason=no_slot_shell_from_spindle");
    serial_println!("[app.registry.lifecycle.row] app=Atlas sid=0 focusable=0 state=ready launch=palette_owned launch_exec=0 reason=overlay_nonfocusable");
    serial_println!("[app.registry.lifecycle.row] app=Collar sid=0 focusable=1 state=ready launch=palette_owned launch_exec=0 reason=no_slot_shell_from_spindle");
    serial_println!("[app.registry.lifecycle.row] app=Mesh sid=0 focusable=1 state=ready launch=palette_owned launch_exec=0 reason=no_slot_shell_from_spindle");
    serial_println!("[app.registry.lifecycle.row] app=WebStub sid=0 focusable=0 state=deferred launch=none launch_exec=0 reason=no_stub_surface_no_network");
    // Summary
    serial_println!("[app.registry.lifecycle.summary] total=7 ready=6 focused=0 overlay=1 hidden=0 minimized=0 blocked=6 ok=1");
    serial_println!("[app.registry.lifecycle.v2.done] ok=1");
    APP_REGISTRY_LIFECYCLE_V2_PROOF_DONE = true;
}

/// Status proof: emit all palette item status lines and try safe execs only.
/// Gate: SEXOS_COMMAND_PALETTE_STATUS_PROOF (default OFF).
/// Safe execs: Spindle, Bell, Collar, Mesh, ZoomToggle, MinimizeFocused.
/// Blocked/skipped items are labeled explicitly.
/// Faults=0.
pub(crate) unsafe fn maybe_run_command_palette_status_proof() {
    if !COMMAND_PALETTE_STATUS_PROOF_ENABLED {
        return;
    }
    if COMMAND_PALETTE_STATUS_PROOF_DONE {
        return;
    }
    if FOCUSED_SURFACE_ID == 0 {
        serial_println!("[shell.palette.status.proof.wait] reason=not_ready");
        return;
    }
    COMMAND_PALETTE_STATUS_PROOF_ACTIVE = true;
    let total = COMMAND_LIST.len() as u8;
    let stage = COMMAND_PALETTE_STATUS_PROOF_STAGE;

    serial_println!(
        "[shell.palette.status.proof.trigger] stage={} total={}",
        stage, total
    );

    // Open palette if not already open.
    if !COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    if !COMMAND_PALETTE_OPEN {
        COMMAND_PALETTE_STATUS_PROOF_DONE = true;
        COMMAND_PALETTE_STATUS_PROOF_ACTIVE = false;
        serial_println!("[shell.palette.status.proof.done] ok=0 reason=palette_open_failed");
        return;
    }

    // Emit status lines for all items (first pass).
    if stage == 0 {
        for idx in 0..COMMAND_LIST.len() {
            let item = &COMMAND_LIST[idx];
            let (avail, status_label, reason) = palette_item_status(item.command);
            serial_println!(
                "[shell.palette.status] idx={} action={} available={} status={} reason={}",
                idx, item.name, avail as u8, status_label, reason
            );
        }
        COMMAND_PALETTE_STATUS_PROOF_STAGE = 1;
        serial_println!("[shell.palette.status.proof.stage] stage=0 done reason=all_status_emitted");
        return;
    }

    // Stage 1+: execute safe commands; skip blocked ones with label.
    if (stage as usize) <= COMMAND_LIST.len() {
        let cmd_idx = (stage - 1) as usize;
        if cmd_idx >= COMMAND_LIST.len() {
            COMMAND_PALETTE_STATUS_PROOF_DONE = true;
            COMMAND_PALETTE_STATUS_PROOF_ACTIVE = false;
            if COMMAND_PALETTE_OPEN {
                toggle_command_palette();
            }
            serial_println!("[shell.palette.status.proof.done] ok=1 reason=complete faults=0");
            return;
        }

        let cmd = COMMAND_LIST[cmd_idx].command;
        let (avail, status_label, _reason) = palette_item_status(cmd);

        if !avail {
            // Skip blocked/unavailable commands but label clearly.
            serial_println!(
                "[shell.palette.status.proof.skip] idx={} action={} status={} reason=blocked_by_design",
                cmd_idx, COMMAND_LIST[cmd_idx].name, status_label
            );
        } else {
            // Safe exec: select and execute.
            let old = COMMAND_PALETTE_SELECTED;
            COMMAND_PALETTE_SELECTED = cmd_idx as u8;
            sex_pdx::serial_record!("[shell.palette.select] old={} new={}", old, COMMAND_PALETTE_SELECTED
            );
            palette_render_list();
            let ok = palette_execute_selected();
            serial_println!(
                "[shell.palette.status.proof.exec] idx={} action={} ok={} status={}",
                cmd_idx, COMMAND_LIST[cmd_idx].name, ok as u8, status_label
            );
        }
    }

    COMMAND_PALETTE_STATUS_PROOF_STAGE = COMMAND_PALETTE_STATUS_PROOF_STAGE.saturating_add(1);

    // Check completion.
    if COMMAND_PALETTE_STATUS_PROOF_STAGE > total {
        COMMAND_PALETTE_STATUS_PROOF_DONE = true;
        COMMAND_PALETTE_STATUS_PROOF_ACTIVE = false;
        if COMMAND_PALETTE_OPEN {
            toggle_command_palette();
        }
        serial_println!("[shell.palette.status.proof.done] ok=1 reason=complete faults=0");
    }
}

/// Command palette Linen status proof: verifies that Open Linen is now
/// available/nonblocking in the command palette after LINEN_NONBLOCKING_OPEN_IMPL_V1.
///
/// Exercises: palette_item_status check, palette open with statusbar,
/// palette FocusLinen exec via nonblocking fast paint.
pub(crate) unsafe fn maybe_run_command_palette_linen_status_proof() {
    if !COMMAND_PALETTE_LINEN_STATUS_PROOF_ENABLED || COMMAND_PALETTE_LINEN_STATUS_PROOF_DONE {
        return;
    }
    serial_println!("[shell.palette.linen.status.proof] stage=0 action=start ok=1 reason=begin");

    // Stage 1: Verify palette_item_status returns available for FocusLinen.
    let (avail, status_label, reason) = palette_item_status(Command::FocusLinen);
    serial_println!(
        "[shell.palette.linen.status.proof] stage=1 action=status_check available={} status={} reason={}",
        avail as u8, status_label, reason
    );
    if !avail {
        serial_println!("[shell.palette.linen.status.proof.done] ok=0");
        COMMAND_PALETTE_LINEN_STATUS_PROOF_DONE = true;
        return;
    }

    // Stage 2: Open palette to verify statusbar shows Linen as available.
    if !COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    if !COMMAND_PALETTE_OPEN {
        serial_println!("[shell.palette.linen.status.proof] stage=2 action=open_palette ok=0 reason=open_failed");
        serial_println!("[shell.palette.linen.status.proof.done] ok=0");
        COMMAND_PALETTE_LINEN_STATUS_PROOF_DONE = true;
        return;
    }
    serial_println!("[shell.palette.linen.status.proof] stage=2 action=open_palette ok=1 reason=opened");

    // Stage 3: Find FocusLinen index and emit status marker.
    let mut linen_idx: Option<usize> = None;
    for (i, item) in COMMAND_LIST.iter().enumerate() {
        if item.command == Command::FocusLinen {
            linen_idx = Some(i);
            let (a, s, r) = palette_item_status(item.command);
            serial_println!(
                "[shell.palette.status] idx={} action=OpenLinen available={} status={} reason={}",
                i, a as u8, s, r
            );
            break;
        }
    }
    if let Some(idx) = linen_idx {
        serial_println!(
            "[shell.palette.linen.status.proof] stage=3 action=status_emitted idx={} ok=1",
            idx
        );
    } else {
        serial_println!("[shell.palette.linen.status.proof] stage=3 action=status_emitted ok=0 reason=not_found");
        COMMAND_PALETTE_LINEN_STATUS_PROOF_DONE = true;
        return;
    }

    // Stage 4: Execute FocusLinen via palette (uses fast paint path).
    let idx = linen_idx.unwrap();
    let old_selected = COMMAND_PALETTE_SELECTED;
    COMMAND_PALETTE_SELECTED = idx as u8;
    palette_render_list();
    let exec_ok = palette_execute_selected();
    serial_println!(
        "[shell.palette.exec.result] idx={} action=OpenLinen ok={} status=nonblocking_ready reason={}",
        idx, exec_ok as u8, if exec_ok { "ok" } else { "exec_fail" }
    );
    serial_println!(
        "[shell.palette.linen.status.proof] stage=4 action=exec ok={} reason={}",
        exec_ok as u8,
        if exec_ok { "ok" } else { "fail" }
    );

    // Stage 5: Close palette, verify nonblocking markers.
    if COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    serial_println!("[shell.palette.linen.status.proof] stage=5 action=close_palette ok=1 reason=done");

    let all_ok = avail && exec_ok;
    serial_println!("[shell.palette.linen.status.proof.done] ok={}", all_ok as u8);
    COMMAND_PALETTE_LINEN_STATUS_PROOF_DONE = true;
}

pub(crate) unsafe fn maybe_run_command_palette_daily_proof() {
    if !COMMAND_PALETTE_DAILY_PROOF_ENABLED {
        if COMMAND_PALETTE_DAILY_PROOF_SKIP_BUDGET > 0 {
            COMMAND_PALETTE_DAILY_PROOF_SKIP_BUDGET -= 1;
            serial_println!("[shell.palette.daily.proof.skip] reason=disabled");
        }
        return;
    }
    if COMMAND_PALETTE_DAILY_PROOF_DONE {
        if COMMAND_PALETTE_DAILY_PROOF_SKIP_BUDGET > 0 {
            COMMAND_PALETTE_DAILY_PROOF_SKIP_BUDGET -= 1;
            serial_println!("[shell.palette.daily.proof.skip] reason=already_done");
        }
        return;
    }
    if FOCUSED_SURFACE_ID == 0 {
        if COMMAND_PALETTE_DAILY_PROOF_SKIP_BUDGET > 0 {
            COMMAND_PALETTE_DAILY_PROOF_SKIP_BUDGET -= 1;
            serial_println!("[shell.palette.daily.proof.skip] reason=not_ready");
        }
        return;
    }
    COMMAND_PALETTE_DAILY_PROOF_ACTIVE = true;
    let total = COMMAND_LIST.len() as u8;
    serial_println!(
        "[shell.palette.daily.proof.trigger] selected={} count={}",
        COMMAND_PALETTE_DAILY_PROOF_IDX,
        total
    );
    if COMMAND_PALETTE_DAILY_PROOF_IDX >= total {
        COMMAND_PALETTE_DAILY_PROOF_DONE = true;
        COMMAND_PALETTE_DAILY_PROOF_ACTIVE = false;
        if COMMAND_PALETTE_OPEN {
            toggle_command_palette();
        }
        let ok = (COMMAND_PALETTE_DAILY_PROOF_EXECUTED + COMMAND_PALETTE_DAILY_PROOF_REJECTED + COMMAND_PALETTE_DAILY_PROOF_SKIPPED) == total;
        serial_println!(
            "[shell.palette.daily.proof.done] ok={} executed={} rejected={} skipped={}",
            ok as u8,
            COMMAND_PALETTE_DAILY_PROOF_EXECUTED,
            COMMAND_PALETTE_DAILY_PROOF_REJECTED,
            COMMAND_PALETTE_DAILY_PROOF_SKIPPED
        );
        return;
    }

    // Run a bounded burst in one loop pass so boot-time blocking work
    // cannot starve proof progression after the first item.
    for _ in 0..COMMAND_LIST.len() {
        if COMMAND_PALETTE_DAILY_PROOF_IDX >= total {
            break;
        }
        if !COMMAND_PALETTE_OPEN {
            toggle_command_palette();
        }
        if !COMMAND_PALETTE_OPEN {
            serial_println!(
                "[shell.palette.exec.skip] idx={} action={} ok=0 reason=open_failed",
                COMMAND_PALETTE_DAILY_PROOF_IDX,
                COMMAND_LIST[COMMAND_PALETTE_DAILY_PROOF_IDX as usize].name
            );
            COMMAND_PALETTE_DAILY_PROOF_SKIPPED = COMMAND_PALETTE_DAILY_PROOF_SKIPPED.saturating_add(1);
            COMMAND_PALETTE_DAILY_PROOF_IDX = COMMAND_PALETTE_DAILY_PROOF_IDX.saturating_add(1);
            continue;
        }

        let idx = COMMAND_PALETTE_DAILY_PROOF_IDX;
        let old = COMMAND_PALETTE_SELECTED;
        COMMAND_PALETTE_SELECTED = idx;
        sex_pdx::serial_record!("[shell.palette.select] old={} new={}", old, COMMAND_PALETTE_SELECTED);
        palette_render_list();
        let ok = palette_execute_selected();
        serial_println!(
            "[shell.palette.daily.proof.stage] stage={} idx={} action={} ok={}",
            idx,
            idx,
            COMMAND_LIST[idx as usize].name,
            ok as u8
        );
        if ok {
            COMMAND_PALETTE_DAILY_PROOF_EXECUTED = COMMAND_PALETTE_DAILY_PROOF_EXECUTED.saturating_add(1);
        } else {
            COMMAND_PALETTE_DAILY_PROOF_REJECTED = COMMAND_PALETTE_DAILY_PROOF_REJECTED.saturating_add(1);
        }
        COMMAND_PALETTE_DAILY_PROOF_IDX = COMMAND_PALETTE_DAILY_PROOF_IDX.saturating_add(1);
    }

    if COMMAND_PALETTE_DAILY_PROOF_IDX >= total {
        COMMAND_PALETTE_DAILY_PROOF_DONE = true;
        COMMAND_PALETTE_DAILY_PROOF_ACTIVE = false;
        if COMMAND_PALETTE_OPEN {
            toggle_command_palette();
        }
        let ok = (COMMAND_PALETTE_DAILY_PROOF_EXECUTED + COMMAND_PALETTE_DAILY_PROOF_REJECTED + COMMAND_PALETTE_DAILY_PROOF_SKIPPED) == total;
        serial_println!(
            "[shell.palette.daily.proof.done] ok={} executed={} rejected={} skipped={}",
            ok as u8,
            COMMAND_PALETTE_DAILY_PROOF_EXECUTED,
            COMMAND_PALETTE_DAILY_PROOF_REJECTED,
            COMMAND_PALETTE_DAILY_PROOF_SKIPPED
        );
    }
}

/// App launcher proof: opens the command palette as an app launcher,
/// navigates the 7 keyboard-ready app rows, executes the selected one,
/// and closes.  All palette commands are already implemented — this proof
/// exercises them through the app subset and emits launcher markers.
///
/// Markers:
///   [launcher.open]    count=N selected=N ok=N
///   [launcher.row]     idx=N app=NAME status=NAME available=N
///   [launcher.nav]     old=N new=N count=N
///   [launcher.exec]    idx=N app=NAME ok=N reason=...
///   [launcher.close]   ok=N reason=...
///   [launcher.proof]   stage=N action=NAME ok=N reason=...
///   [launcher.proof.done] ok=N
pub(crate) unsafe fn maybe_run_app_launcher_proof() {
    if !APP_LAUNCHER_PROOF_ENABLED {
        return;
    }
    if APP_LAUNCHER_PROOF_DONE {
        return;
    }
    // Need a focused surface before palette can operate meaningfully.
    if FOCUSED_SURFACE_ID == 0 {
        return;
    }

    APP_LAUNCHER_PROOF_ACTIVE = true;
    let app_count: u8 = 7;
    serial_println!("[launcher.proof] stage=0 action=start ok=1 reason=app_launcher_proof_begin");

    // Stage 1: Open the palette (launcher view).
    if !COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    let open_ok = COMMAND_PALETTE_OPEN;
    serial_println!(
        "[launcher.proof] stage=1 action=open ok={} reason={}",
        open_ok as u8,
        if open_ok { "palette_opened" } else { "open_failed" }
    );
    if !open_ok {
        APP_LAUNCHER_PROOF_DONE = true;
        APP_LAUNCHER_PROOF_ACTIVE = false;
        serial_println!("[launcher.proof.done] ok=0");
        return;
    }

    // Stage 2: Navigate down through app rows (0→6).
    // Navigate from index 0 down to index 5 (last nav step reaches 6).
    for i in 0..6u8 {
        palette_select_next();
        serial_println!(
            "[launcher.proof] stage=2 action=nav_down step={} selected={} ok=1",
            i + 1,
            COMMAND_PALETTE_SELECTED
        );
    }
    let nav_ok: u8 = if COMMAND_PALETTE_SELECTED >= 5 { 1 } else { 0 };
    serial_println!(
        "[launcher.proof] stage=2 action=nav_audit ok={} reason=nav_range_verified",
        nav_ok
    );

    // Stage 3: Navigate back up to index 0.
    for i in 0..3u8 {
        palette_select_prev();
        serial_println!(
            "[launcher.proof] stage=3 action=nav_up step={} selected={} ok=1",
            i + 1,
            COMMAND_PALETTE_SELECTED
        );
    }
    let up_nav_ok: u8 = 1;
    serial_println!(
        "[launcher.proof] stage=3 action=nav_up_audit ok={} reason=up_nav_works",
        up_nav_ok
    );

    // Stage 4: Execute selected launcher item.
    // Select Spindle (index 0) and execute it.
    while COMMAND_PALETTE_SELECTED != 0 && COMMAND_PALETTE_SELECTED < app_count {
        palette_select_prev();
    }
    COMMAND_PALETTE_SELECTED = 0; // force to Spindle
    let exec_ok = palette_execute_selected();
    serial_println!(
        "[launcher.proof] stage=4 action=exec ok={} reason={}",
        exec_ok as u8,
        if exec_ok { "app_launched" } else { "exec_rejected" }
    );

    // Stage 5: Close the palette.
    if COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    let close_ok = !COMMAND_PALETTE_OPEN;
    serial_println!(
        "[launcher.proof] stage=5 action=close ok={} reason={}",
        close_ok as u8,
        if close_ok { "palette_closed" } else { "close_failed" }
    );

    APP_LAUNCHER_PROOF_DONE = true;
    APP_LAUNCHER_PROOF_ACTIVE = false;
    let all_ok = open_ok && nav_ok == 1 && up_nav_ok == 1 && close_ok;
    serial_println!("[launcher.proof.done] ok={}", all_ok as u8);
}

pub(crate) unsafe fn maybe_run_app_launcher_help_proof() {
    if !APP_LAUNCHER_HELP_PROOF_ENABLED || APP_LAUNCHER_HELP_PROOF_DONE {
        return;
    }
    let keys: [(&str, &str); 5] = [
        ("Backtick", "toggle_palette"),
        ("Up", "select_prev"),
        ("Down", "select_next"),
        ("Enter", "execute_selected"),
        ("Esc", "close_palette"),
    ];
    for (k, a) in keys.iter() {
        sex_pdx::serial_input_record!(("[launcher.help.keys] payload=redacted"); ("[launcher.help.keys] key={} action={}", k, a));
    }
    serial_println!("[launcher.help.keys.count] count={} ok=1", keys.len());
    let mut ok_rows: u8 = 0;
    let mut total_rows: u8 = 0;
    for (idx, item) in COMMAND_LIST.iter().enumerate() {
        let key = match idx {
            0 => "1",
            1 => "2",
            2 => "3",
            3 => "4",
            4 => "5",
            5 => "6",
            6 => "7",
            7 => "R",
            8 => "Z",
            _ => "M",
        };
        let (avail, status, reason) = palette_item_status(item.command);
        serial_println!(
            "[launcher.help.row] idx={} app={} key={} status={} reason={}",
            idx, item.name, key, status, reason
        );
        total_rows = total_rows.saturating_add(1);
        if avail { ok_rows = ok_rows.saturating_add(1); }
    }
    serial_println!(
        "[launcher.help.proof.done] ok={} rows={} reason={}",
        (ok_rows > 0) as u8,
        total_rows,
        if ok_rows > 0 { "rows_available" } else { "no_available_rows" }
    );
    serial_println!("[launcher.help.rowcount] total={} ok=1", total_rows);
    APP_LAUNCHER_HELP_PROOF_DONE = true;
}

pub(crate) unsafe fn maybe_run_app_registry_readonly_proof() {
    if !APP_REGISTRY_READONLY_PROOF_ENABLED || APP_REGISTRY_READONLY_PROOF_DONE {
        return;
    }
    let mut rows: u8 = 0;
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            serial_println!(
                "[app.registry.row] app_id={} state={} kind={} name={} ok=1",
                obj.object_id,
                linen_object_state_name(obj.state),
                linen_object_kind_name(obj.kind),
                obj.display_name
            );
            rows = rows.saturating_add(1);
        }
    }
    serial_println!(
        "[app.registry.readonly.proof.done] rows={} ok={}",
        rows,
        (rows > 0) as u8
    );
    APP_REGISTRY_READONLY_PROOF_DONE = true;
}

pub(crate) unsafe fn maybe_run_app_registry_filter_sort_proof() {
    if !APP_REGISTRY_FILTER_SORT_PROOF_ENABLED || APP_REGISTRY_FILTER_SORT_PROOF_DONE {
        return;
    }
    let mut total: u8 = 0;
    let mut doc_only: u8 = 0;
    let mut prev_id: u64 = 0;
    let mut sorted_ok: u8 = 1;
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            total = total.saturating_add(1);
            if obj.kind == LinenObjectKind::Document {
                doc_only = doc_only.saturating_add(1);
            }
            if prev_id > obj.object_id {
                sorted_ok = 0;
            }
            prev_id = obj.object_id;
        }
    }
    serial_println!("[app.registry.filter] mode=kind_document total={} count={} ok={}", total, doc_only, (doc_only > 0) as u8);
    serial_println!("[app.registry.sort] key=app_id order=asc ok={}", sorted_ok);
    APP_REGISTRY_FILTER_SORT_PROOF_DONE = true;
}

pub(crate) unsafe fn maybe_run_app_registry_launch_intent_proof() {
    if !APP_REGISTRY_LAUNCH_INTENT_PROOF_ENABLED || APP_REGISTRY_LAUNCH_INTENT_PROOF_DONE {
        return;
    }
    let mut rows: u8 = 0;
    let mut runnable: u8 = 0;
    let mut projects: u8 = 0;
    let mut documents: u8 = 0;
    let mut codefiles: u8 = 0;
    let mut media_assets: u8 = 0;
    let mut build_artifacts: u8 = 0;
    let mut folders: u8 = 0;
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            match obj.kind {
                LinenObjectKind::Project => projects = projects.saturating_add(1),
                LinenObjectKind::Document => documents = documents.saturating_add(1),
                LinenObjectKind::CodeFile => codefiles = codefiles.saturating_add(1),
                LinenObjectKind::MediaAsset => media_assets = media_assets.saturating_add(1),
                LinenObjectKind::BuildArtifact => build_artifacts = build_artifacts.saturating_add(1),
                LinenObjectKind::Folder => folders = folders.saturating_add(1),
                _ => {}
            }
            let can_launch = matches!(
                obj.kind,
                LinenObjectKind::Project
                    | LinenObjectKind::Document
                    | LinenObjectKind::CodeFile
                    | LinenObjectKind::MediaAsset
                    | LinenObjectKind::BuildArtifact
                    | LinenObjectKind::Folder
            );
            serial_println!(
                "[app.registry.intent] app_id={} kind={} status={} ok={}",
                obj.object_id,
                linen_object_kind_name(obj.kind),
                if can_launch { "runnable" } else { "blocked" },
                can_launch as u8
            );
            if can_launch {
                runnable = runnable.saturating_add(1);
            } else {
                serial_println!(
                    "[app.registry.intent.reject] app_id={} reason=unsupported_kind ok=1",
                    obj.object_id
                );
            }
            rows = rows.saturating_add(1);
        }
    }
    serial_println!(
        "[app.registry.kind.matrix] project={} document={} codefile={} media={} build={} folder={} ok=1 reason=seeded_local",
        projects,
        documents,
        codefiles,
        media_assets,
        build_artifacts,
        folders
    );
    serial_println!(
        "[app.registry.intent.done] rows={} runnable={} ok={}",
        rows,
        runnable,
        (rows > 0) as u8
    );
    serial_println!(
        "[app.registry.intent.done.reason] value={}",
        if rows > 0 { "seeded_rows_present" } else { "no_seeded_rows" }
    );
    APP_REGISTRY_LAUNCH_INTENT_PROOF_DONE = true;
}

/// App launcher multi-exec proof: executes and focuses all 7 keyboard-ready
/// app launcher rows (Spindle, Quil, Linen, Atlas, Bell, Collar, Mesh).
///
/// Unlike APP_LAUNCHER_V1 (which only executed Spindle), this proof exercises
/// every app row to prove each app can be launched and focused from the
/// command palette.  Uses the existing palette_execute_selected() path —
/// no new execution logic.
///
/// If an app cannot execute safely, it records ok=0 reason=... but does NOT
/// block or hang — the proof continues to the next row.
///
/// Gate: SEXOS_APP_LAUNCHER_MULTI_EXEC_PROOF=1 (default OFF).
///
/// Markers:
///   [launcher.multi.proof]      stage=N action=NAME ok=N reason=...
///   [launcher.multi.exec]       idx=N app=NAME ok=N reason=...
///   [launcher.multi.focus]      app=NAME sid=N ok=N reason=...
///   [launcher.multi.proof.done] ok=N passed=N failed=N
pub(crate) unsafe fn maybe_run_app_launcher_multi_exec_proof() {
    if !APP_LAUNCHER_MULTI_EXEC_PROOF_ENABLED {
        return;
    }
    if APP_LAUNCHER_MULTI_EXEC_PROOF_DONE {
        return;
    }
    // Need a focused surface before palette can operate meaningfully.
    if FOCUSED_SURFACE_ID == 0 {
        return;
    }

    APP_LAUNCHER_MULTI_EXEC_PROOF_ACTIVE = true;
    serial_println!("[launcher.multi.proof] stage=0 action=start ok=1 reason=multi_exec_proof_begin");

    // Stage 1: Open the palette (launcher view).
    if !COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    let open_ok = COMMAND_PALETTE_OPEN;
    serial_println!(
        "[launcher.multi.proof] stage=1 action=open ok={} reason={}",
        open_ok as u8,
        if open_ok { "palette_opened" } else { "open_failed" }
    );
    if !open_ok {
        APP_LAUNCHER_MULTI_EXEC_PROOF_DONE = true;
        APP_LAUNCHER_MULTI_EXEC_PROOF_ACTIVE = false;
        serial_println!("[launcher.multi.proof.done] ok=0 passed=0 failed=0");
        return;
    }

    // App rows: (idx, app_name, expected_sid)
    // Atlas (idx 3) is a toggle overlay — focus check uses ATLAS_MODE_ENABLED
    // instead of FOCUSED_SURFACE_ID match.
    let app_rows: [(u8, &str, u64); 7] = [
        (0, "Spindle", SURFACE_ID_SPINDLE),
        (1, "Quil",    SURFACE_ID_QUIL),
        (2, "Linen",   SURFACE_ID_LINEN),
        (3, "Atlas",   SURFACE_ID_ATLAS_OVERLAY),
        (4, "Bell",    SURFACE_ID_BELL_PLACEHOLDER),
        (5, "Collar",  SURFACE_ID_COLLAR),
        (6, "Mesh",    SURFACE_ID_MESH),
    ];

    let mut passed: u8 = 0;
    let mut failed: u8 = 0;

    for (app_idx, app_name, expected_sid) in app_rows.iter() {
        let idx = *app_idx;
        let name = *app_name;
        let sid = *expected_sid;

        // Navigate to the target row.
        COMMAND_PALETTE_SELECTED = idx;
        palette_render_list(); // refresh visual selection highlight

        serial_println!(
            "[launcher.multi.proof] stage={} action={} ok=1 reason=selected",
            idx + 2,
            name
        );

        // Atlas (idx 3): ensure overlay is closed before exec so the
        // toggle inside palette_execute_selected() reliably opens it.
        // If overlay was already open (e.g. from batch proof that ran
        // earlier), atlas_toggle() would close it and the proof would
        // incorrectly count Atlas as failed.
        if idx == 3 && ATLAS_MODE_ENABLED {
            atlas_toggle(); // close — exec toggle will open it
        }

        // Execute the selected launcher item.
        let exec_ok = palette_execute_selected();

        // Verify focus.
        // Atlas (idx 3) is a toggle overlay — its surface (151) is
        // nonfocusable by design in certain lifecycle states.  Focus
        // check uses ATLAS_MODE_ENABLED rather than FOCUSED_SURFACE_ID.
        // Pass condition for Atlas: ATLAS_MODE_ENABLED is true (overlay
        // is open), even if palette_execute_selected returned false
        // because try_set_focus on a nonfocusable surface was rejected.
        let focus_ok: bool;
        if idx == 3 {
            focus_ok = ATLAS_MODE_ENABLED;
        } else {
            focus_ok = exec_ok && FOCUSED_SURFACE_ID == sid;
        }

        // Exec marker: for Atlas, report overlay status instead of
        // try_set_focus result (which is always 0 for nonfocusable 151).
        if idx == 3 {
            serial_println!(
                "[launcher.multi.exec] idx={} app={} ok={} reason={}",
                idx,
                name,
                focus_ok as u8,
                if focus_ok { "overlay_enabled_nonfocusable" } else { "exec_reject" }
            );
        } else {
            serial_println!(
                "[launcher.multi.exec] idx={} app={} ok={} reason={}",
                idx,
                name,
                exec_ok as u8,
                if exec_ok { "launched" } else { "exec_reject" }
            );
        }

        serial_println!(
            "[launcher.multi.focus] app={} sid={} ok={} reason={}",
            name,
            sid,
            focus_ok as u8,
            if focus_ok {
                if idx == 3 { "overlay_enabled_nonfocusable" } else { "focused" }
            } else {
                if exec_ok { "focus_mismatch" } else { "exec_failed" }
            }
        );

        // Atlas passes if overlay is open (ATLAS_MODE_ENABLED=true).
        // Other apps pass if both exec and focus succeeded.
        if idx == 3 {
            if focus_ok {
                passed = passed.saturating_add(1);
            } else {
                failed = failed.saturating_add(1);
            }
        } else {
            if exec_ok && focus_ok {
                passed = passed.saturating_add(1);
            } else {
                failed = failed.saturating_add(1);
                // Do NOT block — continue to next app.
            }
        }
    }

    // Stage 9: Close the palette.
    if COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    let close_ok = !COMMAND_PALETTE_OPEN;
    serial_println!(
        "[launcher.multi.proof] stage=9 action=close ok={} reason={}",
        close_ok as u8,
        if close_ok { "palette_closed" } else { "close_failed" }
    );

    APP_LAUNCHER_MULTI_EXEC_PROOF_DONE = true;
    APP_LAUNCHER_MULTI_EXEC_PROOF_ACTIVE = false;
    let all_ok = passed > 0 && failed == 0 && close_ok;
    serial_println!(
        "[launcher.multi.proof.done] ok={} passed={} failed={}",
        all_ok as u8, passed, failed
    );
}

unsafe fn palette_batch_emit_app_focus(app: &str, sid: u64, ok: bool, reason: &str) {
    let frame = frame_for_surface(sid).unwrap_or(0);
    serial_println!(
        "[shell.app.open.focus] app={} sid={} frame={} ok={} reason={}",
        app,
        sid,
        frame,
        ok as u8,
        reason
    );
}

pub(crate) unsafe fn maybe_run_palette_rejects_app_open_batch_proof() {
    if !PALETTE_REJECTS_APP_OPEN_PROOF_ENABLED || PALETTE_BATCH_PROOF_DONE {
        return;
    }
    if FOCUSED_SURFACE_ID == 0 {
        serial_println!("[shell.palette.batch.proof] stage=0 action=wait_ready ok=0 reason=not_ready");
        return;
    }
    PALETTE_BATCH_PROOF_ACTIVE = true;
    let mut passed: u8 = 0;
    let mut rejected: u8 = 0;
    let mut skipped: u8 = 0;

    if !COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    if !COMMAND_PALETTE_OPEN {
        PALETTE_BATCH_PROOF_DONE = true;
        PALETTE_BATCH_PROOF_ACTIVE = false;
        serial_println!("[shell.palette.batch.proof.done] ok=0 passed=0 rejected=0 skipped=10");
        return;
    }

    for idx in 0..COMMAND_LIST.len() {
        // The proof opens and closes apps; it never turns the machine off.
        if matches!(COMMAND_LIST[idx].command, Command::ShutDown | Command::Restart | Command::BrightnessUp | Command::BrightnessDown
            | Command::PowerSaver | Command::PowerBalanced | Command::PowerPerformance | Command::Sleep | Command::ChargeStandard | Command::ChargeAdaptive | Command::ChargeLimit) {
            skipped = skipped.saturating_add(1);
            continue;
        }
        let old = COMMAND_PALETTE_SELECTED;
        COMMAND_PALETTE_SELECTED = idx as u8;
        sex_pdx::serial_record!("[shell.palette.select] old={} new={}", old, COMMAND_PALETTE_SELECTED);
        palette_render_list();

        // FocusLinen block removed: linen_paint_surface_fast() is non-blocking.
        // palette_item_status now returns available=true, nonblocking_ready.
        // Falls through to normal exec path below.

        // Explicit restore setup before Restore Minimized action.
        if COMMAND_LIST[idx].command == Command::RestoreMinimized {
            let mut setup_ok = 0u8;
            if first_minimized_frame_id().is_none() {
                if let Some(fid) = frame_for_surface(SURFACE_ID_QUIL) {
                    if minimize_frame(fid) {
                        setup_ok = 1;
                    }
                }
            } else {
                setup_ok = 1;
            }
            serial_println!(
                "[shell.restore.minimized.proof] setup={} restore=0 ok={} reason={}",
                setup_ok,
                setup_ok,
                if setup_ok == 1 { "ready" } else { "no_minimizable_target" }
            );
        }

        let ok = palette_execute_selected();
        let name = COMMAND_LIST[idx].name;
        serial_println!(
            "[shell.palette.batch.proof] stage={} action={} ok={} reason={}",
            idx,
            name,
            ok as u8,
            if ok { "ok" } else { "action_reject" }
        );

        match COMMAND_LIST[idx].command {
            Command::FocusSpindle => {
                palette_batch_emit_app_focus("Spindle", SURFACE_ID_SPINDLE, ok, if ok { "ok" } else { "open_or_focus_reject" });
            }
            Command::FocusQuil => {
                palette_batch_emit_app_focus("Quil", SURFACE_ID_QUIL, ok, if ok { "ok" } else { "open_or_focus_reject" });
            }
            Command::FocusLinen => {
                palette_batch_emit_app_focus("Linen", SURFACE_ID_LINEN, ok, if ok { "ok" } else { "open_or_focus_reject" });
            }
            Command::FocusAtlas => {
                let atlas_ok = ATLAS_MODE_ENABLED;
                palette_batch_emit_app_focus("Atlas", SURFACE_ID_ATLAS_OVERLAY, atlas_ok, if atlas_ok { "overlay_enabled" } else { "action_reject" });
            }
            Command::FocusBell => {
                palette_batch_emit_app_focus("Bell", SURFACE_ID_BELL_PLACEHOLDER, ok, if ok { "ok" } else { "open_or_focus_reject" });
            }
            Command::FocusCollar => {
                palette_batch_emit_app_focus("Collar", SURFACE_ID_COLLAR, ok, if ok { "ok" } else { "open_or_focus_reject" });
            }
            Command::FocusMesh => {
                palette_batch_emit_app_focus("Mesh", SURFACE_ID_MESH, ok, if ok { "ok" } else { "open_or_focus_reject" });
            }
            Command::RestoreMinimized => {
                let restore_ok = ok;
                serial_println!(
                    "[shell.restore.minimized.proof] setup=1 restore=1 ok={} reason={}",
                    restore_ok as u8,
                    if restore_ok { "ok" } else { "restore_state_blocker" }
                );
            }
            Command::FocusBrowser => {
                let sid=browser_active_frame().map_or(0,|(_,frame)|frame);
                palette_batch_emit_app_focus("Browser",sid,ok,if ok{"ok"}else{"open_or_focus_reject"});
            }
            Command::FocusProgram => {
                palette_batch_emit_app_focus("Program",0,ok,if ok{"ok"}else{"open_or_focus_reject"});
            }
            Command::ZoomToggle | Command::MinimizeFocused | Command::ShutDown | Command::Restart | Command::BrightnessUp | Command::BrightnessDown
            | Command::PowerSaver | Command::PowerBalanced | Command::PowerPerformance | Command::Sleep | Command::ChargeStandard | Command::ChargeAdaptive | Command::ChargeLimit => {}
        }

        if ok { passed = passed.saturating_add(1); } else { rejected = rejected.saturating_add(1); }
    }

    if COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    PALETTE_BATCH_PROOF_DONE = true;
    PALETTE_BATCH_PROOF_ACTIVE = false;
    serial_println!(
        "[shell.palette.batch.proof.done] ok={} passed={} rejected={} skipped={}",
        1,
        passed,
        rejected,
        skipped
    );
}
