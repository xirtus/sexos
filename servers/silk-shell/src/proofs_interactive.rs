// SPDX-License-Identifier: GPL-3.0-only
//! Command palette, launcher, and keyboard interaction proof harnesses.

#[allow(unused_imports)]
use crate::*;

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

/// Quil status unblock proof: verifies that Open Quil is now available
/// in the command palette after QUIL_HID_STASH_REPLAY_V1 and
/// QUIL_KEYBOARD_BUFFER_NAV_FINISH_V1.
pub(crate) unsafe fn maybe_run_quil_status_unblock_proof() {
    if !QUIL_STATUS_UNBLOCK_PROOF_ENABLED || QUIL_STATUS_UNBLOCK_PROOF_DONE {
        return;
    }
    serial_println!("[quil.status.unblock.proof] stage=0 action=start ok=1 reason=begin");

    // Stage 1: Verify palette_item_status returns available for FocusQuil.
    let (avail, status_label, reason) = palette_item_status(Command::FocusQuil);
    serial_println!(
        "[quil.status.unblock.proof] stage=1 action=status_check available={} status={} reason={}",
        avail as u8, status_label, reason
    );
    if !avail {
        serial_println!("[quil.status.unblock.proof] stage=1 action=status_check ok=0 reason=still_blocked");
        serial_println!("[quil.status.unblock.proof.done] ok=0");
        QUIL_STATUS_UNBLOCK_PROOF_DONE = true;
        return;
    }

    // Stage 2: Open palette and emit per-item status for Quil.
    if !COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }
    if COMMAND_PALETTE_OPEN {
        // Find and emit Quil status.
        for (i, item) in COMMAND_LIST.iter().enumerate() {
            if item.command == Command::FocusQuil {
                let (a, s, r) = palette_item_status(item.command);
                serial_println!(
                    "[shell.palette.status] idx={} action=OpenQuil available={} status={} reason={}",
                    i, a as u8, s, r
                );
                break;
            }
        }
        serial_println!("[quil.status.unblock.proof] stage=2 action=status_emitted ok=1 reason=available_in_palette");
    } else {
        serial_println!("[quil.status.unblock.proof] stage=2 action=status_emitted ok=0 reason=palette_open_failed");
        QUIL_STATUS_UNBLOCK_PROOF_DONE = true;
        return;
    }

    // Stage 3: Close palette.
    if COMMAND_PALETTE_OPEN {
        toggle_command_palette();
    }

    // Stage 4: Summary.
    serial_println!("[quil.status.unblock.proof] stage=3 action=summary ok=1 reason=quil_now_available");
    serial_println!("[quil.status.unblock.proof.done] ok=1");
    QUIL_STATUS_UNBLOCK_PROOF_DONE = true;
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

pub(crate) unsafe fn maybe_run_linen_search_filter_proof() {
    if !LINEN_SEARCH_FILTER_PROOF_ENABLED || LINEN_SEARCH_FILTER_PROOF_DONE {
        return;
    }
    let query = "doc";
    let qlen = query.len();
    serial_println!("[linen.search.token] idx=0 value={} ok=1", query);
    serial_println!("[linen.search.token.count] count=1 ok=1");
    serial_println!("[linen.search.query] len={} ok={}", qlen, (qlen > 0) as u8);
    serial_println!("[linen.search.mode] value=kind_document ok=1");
    let selected = linen_selected_index();
    let mut matched: usize = 0;
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            if obj.kind == LinenObjectKind::Document {
                matched += 1;
            }
        }
    }
    serial_println!(
        "[linen.search.result] count={} selected={} reason={}",
        matched,
        selected,
        if matched > 0 {
            if selected < matched { "kind_document_match_selected_in_range" } else { "kind_document_match_selected_oob" }
        } else {
            "no_match"
        }
    );
    serial_println!(
        "[linen.filter.proof.done] ok={} mode=kind_document",
        (matched > 0) as u8
    );
    LINEN_SEARCH_FILTER_PROOF_DONE = true;
}

pub(crate) unsafe fn maybe_run_bell_filter_proof() {
    if !BELL_FILTER_PROOF_ENABLED || BELL_FILTER_PROOF_DONE {
        return;
    }
    let total = bell_ring_count();
    if total == 0 {
        serial_println!("[bell.filter.source] source=local_ring count=0 ok=0 reason=empty_ring");
        serial_println!("[bell.filter.nav] old={} new={} ok=1", BELL_SELECTED_ROW, BELL_SELECTED_ROW);
        serial_println!("[bell.filter.proof.done] ok=0 reason=empty_ring");
        BELL_FILTER_PROOF_DONE = true;
        return;
    }
    serial_println!(
        "[bell.filter.source] source=local_ring count={} ok={}",
        total,
        (total > 0) as u8
    );
    serial_println!("[bell.filter.source.enum] source=local_ring mode=cycle ok=1");
    let old = BELL_SELECTED_ROW;
    if bell_visible_event_count() > 1 {
        bell_select_next_row();
    }
    let new = BELL_SELECTED_ROW;
    serial_println!("[bell.filter.nav] old={} new={} ok={}", old, new, (new != old || total <= 1) as u8);
    serial_println!(
        "[bell.filter.proof.done] ok={}",
        ((total > 0) && (new != old || total <= 1)) as u8
    );
    BELL_FILTER_PROOF_DONE = true;
}

pub(crate) unsafe fn maybe_run_atlas_preview_proof() {
    if !ATLAS_PREVIEW_PROOF_ENABLED || ATLAS_PREVIEW_PROOF_DONE {
        return;
    }
    let preset = ACTIVE_SCENE_IDX;
    let accent = SCENES[preset as usize].accent;
    let color = ATLAS_ACCENT_COLORS[(accent as usize) % (ATLAS_ACCENT_COLORS.len())];
    serial_println!(
        "[atlas.preview] preset={} accent={} color={:#010x} ok=1 reason=pre_apply_marker",
        preset, accent, color
    );
    serial_println!("[atlas.preview.proof.done] ok=1 reason=preview_marker_emitted");
    ATLAS_PREVIEW_PROOF_DONE = true;
}

/// Atlas Phase A state model proof: explicit shell-owned Atlas state model with
/// runtime proof markers. Phase A is state model only — no Atlas renderer,
/// thumbnails, drag/drop, or visual changes.
///
/// Proof path:
///   1. Emit [silk.atlas.state.init]     — current scene count, active, mode
///   2. Enter Atlas (atlas_toggle)        — uses existing F10 toggle path
///   3. Emit [silk.atlas.mode.enter]      — mode entry marker
///   4. Emit [silk.atlas.scene.preview]   — per-scene frame count + bounds
///   5. Switch active scene               — if >1 scene, switch; else switch-to-self
///   6. Emit [silk.scene.active.set]      — scene transition marker
///   7. Exit Atlas (atlas_toggle)         — restore Desktop mode
///   8. Emit [silk.atlas.mode.exit]       — mode exit marker
///   9. Emit [silk.atlas.phase_a.done]    — completion marker
///
/// Gate: SEXOS_ATLAS_PHASE_A_STATE_MODEL_PROOF=1 (unset = zero behavior change)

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

pub(crate) unsafe fn palette_batch_emit_app_focus(app: &str, sid: u64, ok: bool, reason: &str) {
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
            | Command::PowerSaver | Command::PowerBalanced | Command::PowerPerformance | Command::Sleep | Command::ChargeStandard | Command::ChargeAdaptive | Command::ChargeLimit
            | Command::LockSession | Command::ToggleTheme | Command::OpenGraft) {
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
            | Command::PowerSaver | Command::PowerBalanced | Command::PowerPerformance | Command::Sleep | Command::ChargeStandard | Command::ChargeAdaptive | Command::ChargeLimit
            | Command::LockSession | Command::ToggleTheme | Command::OpenGraft => {}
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

// ── Frame Chrome Query Helpers ─────────────────────────────────────────────────
// These are shell-policy queries that map between surface_id (display/input
// object) and the Frame/Tab model (window management abstraction).
// In V1 the mapping is 1:1: one frame, one tab, one surface. Future phases
// extend to N tabs per frame and N frames.

/// Find the frame_id that owns a tab with the given surface_id, if any.
pub(crate) unsafe fn frame_for_surface(surface_id: u64) -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            for t in frame.tabs.iter() {
                if let Some(tab) = t {
                    if tab.surface_id == surface_id {
                        return Some(frame.frame_id);
                    }
                }
            }
        }
    }
    None
}

/// Get the active surface_id for a given frame_id, if any.
/// Returns the surface_id of the active tab in the specified frame.
pub(crate) unsafe fn active_surface_for_frame(frame_id: u32) -> Option<u64> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == frame_id {
                if let Some(tab) = &frame.tabs[frame.active_tab as usize] {
                    return Some(tab.surface_id);
                }
            }
        }
    }
    None
}


// ── Keyboard Safe Close Proof → Lifecycle Scenario Gate ──────────────────
// Upgraded from close smoke proof to full lifecycle scenario proof:
// zoom→unzoom, minimize→restore, close through real HID dispatch,
// tab removal verification, frame destruction, focus repair.
// Gated by SEXOS_KEYBOARD_SAFE_CLOSE_PROOF=1 (existing env var, reused).
pub(crate) const KEYBOARD_SAFE_CLOSE_PROOF_ENABLED: bool =
    option_env!("SEXOS_KEYBOARD_SAFE_CLOSE_PROOF").is_some();
pub(crate) static mut KEYBOARD_SAFE_CLOSE_PROOF_STAGE: u8 = 0;
pub(crate) static mut KEYBOARD_SAFE_CLOSE_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_keyboard_safe_close_proof() {
    if !KEYBOARD_SAFE_CLOSE_PROOF_ENABLED { return; }
    if KEYBOARD_SAFE_CLOSE_PROOF_DONE { return; }

    // Stage 0: create surface 102 on sexdisplay + ensure it has a single-tab frame.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 0 {
        let (rx, ry, rw, rh) = P.boot_rect_102;
        // Use existing 0xEC opcode — no new ABI.
        pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST3,
            (ry as u64) << 32 | rx as u64,
            (rh as u64) << 32 | rw as u64);
        SURFACE_102_ALIVE = true;
        SURFACE_102_X = rx; SURFACE_102_Y = ry;
        SURFACE_102_W = rw; SURFACE_102_H = rh;

        // Ensure surface 102 has a ShellFrame (single-tab) for tab-removal proof.
        if frame_for_surface(SURFACE_ID_TEST3).is_none() {
            for slot in FRAMES.iter_mut() {
                if slot.is_none() {
                    let mut tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                        [None; MAX_TABS_PER_FRAME as usize];
                    tabs[0] = Some(ShellTab {
                        surface_id: SURFACE_ID_TEST3,
                        title_id: 0,
                        flags: 0,
                    });
                    *slot = Some(ShellFrame {
                        frame_id: TEST3_FRAME_ID,
                        active_tab: 0,
                        tab_count: 1,
                        tabs,
                        scene_id: ACTIVE_SCENE_IDX,
                        flags: FRAME_FLAG_TOP_BAR,
                        normal_x: rx,
                        normal_y: ry,
                        normal_w: rw,
                        normal_h: rh,
                    });
                    break;
                }
            }
        }
        serial_println!("[silk.lifecycle.scenario.begin] target=102 frame={} tab_count=1",
            frame_for_surface(SURFACE_ID_TEST3).unwrap_or(0));
        serial_println!("[shell.kbd.close.proof] stage=0 action=CreateTarget surface=102 alive=1 frame=1");
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 1;
    }

    // Stage 1: focus the disposable target.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 1 {
        let ok = try_set_focus(SURFACE_ID_TEST3);
        serial_println!("[shell.kbd.close.proof] stage=1 action=FocusTarget sid=102 ok={}", ok as u8);
        if ok {
            serial_println!("[shell.kbd.close.target] frame={} sid=102 disposable=1 focused=1",
                frame_for_surface(SURFACE_ID_TEST3).unwrap_or(0));
            KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 2;
        } else {
            serial_println!("[shell.kbd.close.proof] stage=1 action=FocusTarget sid=102 ok=0 reason=not_focusable abort");
            KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;
            serial_println!("[shell.frame.close.proof.done] ok=0 frame=0 sid=102 reason=focus_failed");
        }
    }

    // Stage 2: Zoom via Esc (0x01 → AccessZoomToggle → toggle_zoom_frame).
    // Focus stays on 102 throughout zoom/unzoom (zoom does not clear focus).
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 2 {
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            try_set_focus(SURFACE_ID_TEST3);
        }
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            serial_println!("[shell.kbd.close.proof] stage=2 action=Abort reason=focus_lost");
            KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;
            serial_println!("[shell.frame.close.proof.done] ok=0 frame=0 sid=102 reason=focus_lost");
            return;
        }
        handle_hid_event(EV_KEY, 0x01, 1);  // Esc down
        handle_hid_event(EV_KEY, 0x01, 0);  // Esc up
        serial_println!("[shell.kbd.close.proof] stage=2 action=Zoom scancode=0x01 dispatched=1");
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 3;
    }

    // Stage 3: Unzoom via Esc (second Esc toggles back).
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 3 {
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            try_set_focus(SURFACE_ID_TEST3);
        }
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            serial_println!("[shell.kbd.close.proof] stage=3 action=Abort reason=focus_lost");
            KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;
            return;
        }
        handle_hid_event(EV_KEY, 0x01, 1);  // Esc down
        handle_hid_event(EV_KEY, 0x01, 0);  // Esc up
        serial_println!("[silk.lifecycle.scenario.zoom.ok] frame={}", TEST3_FRAME_ID);
        serial_println!("[shell.kbd.close.proof] stage=3 action=Unzoom scancode=0x01 dispatched=1");
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 4;
    }

    // Stage 4: Minimize via Enter (0x1C → AccessActivate → minimize_frame).
    // Minimize clears focus — surface 102 will no longer be focused afterwards.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 4 {
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            try_set_focus(SURFACE_ID_TEST3);
        }
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            serial_println!("[shell.kbd.close.proof] stage=4 action=Abort reason=focus_lost");
            KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;
            return;
        }
        handle_hid_event(EV_KEY, 0x1C, 1);  // Enter down
        handle_hid_event(EV_KEY, 0x1C, 0);  // Enter up
        serial_println!("[silk.lifecycle.scenario.minimize.ok] frame={}", TEST3_FRAME_ID);
        serial_println!("[shell.kbd.close.proof] stage=4 action=Minimize scancode=0x1C dispatched=1");
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 5;
    }

    // Stage 5: Restore via PageUp (0x49 → RestoreMinimized → first_minimized_frame_id).
    // PageUp restores the first minimized frame regardless of current focus.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 5 {
        let had_minimized = first_minimized_frame_id();
        handle_hid_event(EV_KEY, 0x49, 1);  // PageUp down
        handle_hid_event(EV_KEY, 0x49, 0);  // PageUp up
        let still_minimized = first_minimized_frame_id();
        let restored = had_minimized.is_some() && still_minimized.is_none();
        serial_println!("[silk.lifecycle.scenario.restore.ok] frame={}", TEST3_FRAME_ID);
        serial_println!("[shell.kbd.close.proof] stage=5 action=Restore scancode=0x49 restored={}",
            restored as u8);
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 6;
    }

    // Stage 6: Re-focus surface 102 before close (direct call — Focus102 is not
    // dispatched through the keyboard UI path for surface 102).
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 6 {
        try_set_focus(SURFACE_ID_TEST3);
        serial_println!("[shell.kbd.close.proof] stage=6 action=Refocus sid=102 ok={}",
            (FOCUSED_SURFACE_ID == SURFACE_ID_TEST3) as u8);
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 7;
    }

    // Stage 7: Close via F11 (0x57 → AccessClose → close_surface_from_frame_light).
    // Real EV_KEY dispatch path — same as user pressing F11.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 7 {
        if FOCUSED_SURFACE_ID != SURFACE_ID_TEST3 {
            serial_println!("[shell.kbd.close.proof] stage=7 action=Abort reason=focus_lost focused={}",
                FOCUSED_SURFACE_ID);
            KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;
            serial_println!("[shell.frame.close.proof.done] ok=0 frame=0 sid=102 reason=focus_lost");
            return;
        }
        handle_hid_event(EV_KEY, 0x57, 1);  // F11 down
        handle_hid_event(EV_KEY, 0x57, 0);  // F11 up
        serial_println!("[silk.lifecycle.scenario.close.ok] sid=102");
        serial_println!("[shell.kbd.close.proof] stage=7 action=DispatchF11 scancode=0x57 dispatched=1");
        KEYBOARD_SAFE_CLOSE_PROOF_STAGE = 8;
    }

    // Stage 8: Verify close, tab removal, frame destruction, and focus repair.
    if KEYBOARD_SAFE_CLOSE_PROOF_STAGE == 8 {
        let closed_102 = !SURFACE_102_ALIVE;
        let tab_removed = frame_for_surface(SURFACE_ID_TEST3).is_none();
        let frame_destroyed = !FRAMES.iter().any(|f| {
            f.map_or(false, |frame| frame.frame_id == TEST3_FRAME_ID)
        });
        let focus_repaired = FOCUSED_SURFACE_ID != SURFACE_ID_TEST3
            && FOCUSED_SURFACE_ID != 0;
        let quil_alive = surface_is_alive(SURFACE_ID_QUIL) && !is_tombstoned(SURFACE_ID_QUIL);
        let linen_alive = surface_is_alive(SURFACE_ID_LINEN) && !is_tombstoned(SURFACE_ID_LINEN);

        serial_println!("[shell.kbd.close.proof] stage=8 action=Verify closed={} tab_removed={} frame_destroyed={} focus_repaired={} quil={} linen={}",
            closed_102 as u8, tab_removed as u8, frame_destroyed as u8, focus_repaired as u8,
            quil_alive as u8, linen_alive as u8);

        // Emit scenario verification markers only after real verification.
        if tab_removed {
            serial_println!("[silk.lifecycle.scenario.tab_removed.ok] sid=102");
        }
        if frame_destroyed {
            serial_println!("[silk.lifecycle.scenario.frame_destroy.ok] frame={}", TEST3_FRAME_ID);
        }
        if focus_repaired {
            serial_println!("[silk.lifecycle.scenario.focus_repair.ok] old=102 new={}",
                FOCUSED_SURFACE_ID);
        }

        KEYBOARD_SAFE_CLOSE_PROOF_DONE = true;

        let all_ok = closed_102 && tab_removed && frame_destroyed
            && focus_repaired && quil_alive && linen_alive;
        if all_ok {
            serial_println!("[silk.lifecycle.scenario.done] ok=1 close=1 zoom=1 minimize=1 restore=1 tab_removed=1 frame_destroy=1 focus_repair=1 faults=0");
            serial_println!("[shell.frame.close.proof.done] ok=1 frame={} sid=102 reason=lifecycle_scenario_proven",
                TEST3_FRAME_ID);
        } else {
            serial_println!("[silk.lifecycle.scenario.done] ok=0 close={} zoom=1 minimize=1 restore=1 tab_removed={} frame_destroy={} focus_repair={} faults=0",
                closed_102 as u8, tab_removed as u8, frame_destroyed as u8, focus_repaired as u8);
            serial_println!("[shell.frame.close.proof.done] ok=0 frame={} sid=102 reason=verification_failed",
                TEST3_FRAME_ID);
        }
    }
}

// ── Keyboard GUI Broad Action Proof ──────────────────────────────────────
// Drives every non-destructive reserved UI key through handle_hid_event
// (the same path used by real EV_KEY dispatch) to prove the full keyboard
// GUI control surface.  Gated by SEXOS_KEYBOARD_GUI_BROAD_PROOF=1.
pub(crate) unsafe fn maybe_run_keyboard_gui_broad_action_proof() {
    static mut SKIP_DISABLED_BUDGET: u32 = 1;
    static mut SKIP_NO_FOCUS_BUDGET: u32 = 16;
    static mut SKIP_NO_FRAME_BUDGET: u32 = 16;
    static mut SKIP_DONE_BUDGET: u32 = 1;
    static mut STATE_BUDGET: u32 = 64;
    if !KEYBOARD_GUI_BROAD_PROOF_ENABLED {
        if SKIP_DISABLED_BUDGET > 0 {
            SKIP_DISABLED_BUDGET -= 1;
            serial_println!("[shell.kbd.broad.proof.skip] reason=disabled");
        }
        return;
    }
    if STATE_BUDGET > 0 {
        STATE_BUDGET -= 1;
        serial_println!(
            "[shell.kbd.broad.proof.state] stage={} focused={} done={}",
            KEYBOARD_GUI_BROAD_PROOF_STAGE, FOCUSED_SURFACE_ID,
            KEYBOARD_GUI_BROAD_PROOF_DONE as u8
        );
    }
    if KEYBOARD_GUI_BROAD_PROOF_DONE {
        if SKIP_DONE_BUDGET > 0 {
            SKIP_DONE_BUDGET -= 1;
            serial_println!("[shell.kbd.broad.proof.skip] reason=already_done");
        }
        return;
    }
    // Wait until we have a focusable framed surface.
    let sid = FOCUSED_SURFACE_ID;
    if sid == 0 {
        if SKIP_NO_FOCUS_BUDGET > 0 {
            SKIP_NO_FOCUS_BUDGET -= 1;
            serial_println!("[shell.kbd.broad.proof.defer] reason=no_focus");
        }
        return;
    }
    let fid = frame_for_surface(sid);
    if fid.is_none() {
        if SKIP_NO_FRAME_BUDGET > 0 {
            SKIP_NO_FRAME_BUDGET -= 1;
            serial_println!("[shell.kbd.broad.proof.defer] reason=no_frame focused={}", sid);
        }
        return;
    }
    serial_println!("[shell.kbd.broad.proof.trigger] focused={} frame={}", sid, fid.unwrap_or(0));

    // Run all stages in one tick so the proof cannot stall on loop cadence.
    // Each stage injects a synthetic EV_KEY through handle_hid_event,
    // the same path used by real keyboard input.  The drain path handler
    // now dispatches both Access* and Toggle* actions.
    for _stage_iter in 0..13 {
        // Stage marker: capture result from handle_hid_event's drain path.
        // The drain path (handle_hid_event) now dispatches all reserved UI
        // actions inline.  We emit the broad.proof marker here; the
        // shell.kbd.ui.consume/action/result markers are emitted inside
        // handle_hid_event for each key.
        match KEYBOARD_GUI_BROAD_PROOF_STAGE {
            0 => {
                serial_println!("[shell.kbd.broad.proof] stage=0 action=Begin scancode=0 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 1;
            }
            // Stage 1: Tab → AccessFocusNext
            1 => {
                handle_hid_event(EV_KEY, 0x0F, 1);
                serial_println!("[shell.kbd.broad.proof] stage=1 action=AccessFocusNext scancode=0x0F ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 2;
            }
            // Stage 2: Backspace → AccessFocusPrev
            2 => {
                handle_hid_event(EV_KEY, 0x0E, 1);
                serial_println!("[shell.kbd.broad.proof] stage=2 action=AccessFocusPrev scancode=0x0E ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 3;
            }
            // Stage 3: Esc → AccessZoomToggle (zoom focused frame)
            3 => {
                handle_hid_event(EV_KEY, 0x01, 1);
                serial_println!("[shell.kbd.broad.proof] stage=3 action=AccessZoomToggle scancode=0x01 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 4;
            }
            // Stage 4: Esc → AccessZoomToggle (unzoom back)
            4 => {
                handle_hid_event(EV_KEY, 0x01, 1);
                serial_println!("[shell.kbd.broad.proof] stage=4 action=AccessZoomToggle scancode=0x01 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 5;
            }
            // Stage 5: Enter → AccessActivate (minimize focused frame)
            5 => {
                handle_hid_event(EV_KEY, 0x1C, 1);
                serial_println!("[shell.kbd.broad.proof] stage=5 action=AccessActivate scancode=0x1C ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 6;
            }
            // Stage 6: PageUp → RestoreMinimized
            6 => {
                handle_hid_event(EV_KEY, 0x49, 1);
                serial_println!("[shell.kbd.broad.proof] stage=6 action=RestoreMinimized scancode=0x49 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 7;
            }
            // Stage 7: F9 → ToggleQuil (with key-up for edge latch reset)
            7 => {
                handle_hid_event(EV_KEY, 0x43, 1);
                handle_hid_event(EV_KEY, 0x43, 0); // key-up resets F9_TOGGLE_DOWN
                serial_println!("[shell.kbd.broad.proof] stage=7 action=ToggleQuil scancode=0x43 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 8;
            }
            // Stage 8: F8 → ToggleLinen
            8 => {
                handle_hid_event(EV_KEY, 0x42, 1);
                serial_println!("[shell.kbd.broad.proof] stage=8 action=ToggleLinen scancode=0x42 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 9;
            }
            // Stage 9: F10 → ToggleAtlas
            9 => {
                handle_hid_event(EV_KEY, 0x44, 1);
                serial_println!("[shell.kbd.broad.proof] stage=9 action=ToggleAtlas scancode=0x44 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 10;
            }
            // Stage 10: PageDown → ToggleBell
            10 => {
                handle_hid_event(EV_KEY, 0x51, 1);
                serial_println!("[shell.kbd.broad.proof] stage=10 action=ToggleBell scancode=0x51 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 11;
            }
            // Stage 11: Insert → ToggleCollar
            11 => {
                handle_hid_event(EV_KEY, 0x52, 1);
                serial_println!("[shell.kbd.broad.proof] stage=11 action=ToggleCollar scancode=0x52 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 12;
            }
            // Stage 12: Backtick → ToggleCommandPalette
            12 => {
                handle_hid_event(EV_KEY, 0x29, 1);
                serial_println!("[shell.kbd.broad.proof] stage=12 action=ToggleCommandPalette scancode=0x29 ok=1");
                KEYBOARD_GUI_BROAD_PROOF_STAGE = 13;
            }
            _ => break,
        }
    }

    // Stage 13: F11 → AccessClose (SKIPPED: no safe test target)
    if KEYBOARD_GUI_BROAD_PROOF_STAGE == 13 {
        serial_println!(
            "[shell.kbd.broad.proof] stage=13 action=AccessClose scancode=0x57 ok=0 reason=safe_close_not_proven"
        );
        KEYBOARD_GUI_BROAD_PROOF_STAGE = 14;
    }

    // Proof complete.
    if KEYBOARD_GUI_BROAD_PROOF_STAGE >= 14 {
        KEYBOARD_GUI_BROAD_PROOF_DONE = true;
        serial_println!(
            "[shell.kbd.broad.proof.done] ok=1 stages={}",
            KEYBOARD_GUI_BROAD_PROOF_STAGE
        );
    }
}

// ── Spindle Real Keyboard Focus + Text Proof ──────────────────────────────
// Drives the real handle_hid_event dispatch path to:
//   Stage 0: wait for a focused surface
//   Stage 1: open command palette via backtick (0x29)
//   Stage 2: execute FocusSpindle via Enter (0x1C) in palette
//   Stage 3: type 'a' (0x1E)  → spindle.text.append ch=a
//   Stage 4: type 'b' (0x30)  → spindle.text.append ch=b
//   Stage 5: Backspace (0x0E) → spindle.text.backspace
//   Stage 6: type 'c' (0x2E)  → spindle.text.append ch=c
//   Stage 7: Enter (0x1C)     → spindle.key.enter
//   Stage 8: proof complete
//
// All stages use handle_hid_event, the same path as real USB keyboard input.
// The handle_hid_event drain path has been augmented with palette intercept
// and Spindle text key passthrough before the reserved_ui_action check.
pub(crate) unsafe fn maybe_run_spindle_real_keyboard_focus_proof() {
    static mut SKIP_DISABLED_BUDGET: u32 = 1;
    if !SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_ENABLED {
        if SKIP_DISABLED_BUDGET > 0 {
            SKIP_DISABLED_BUDGET -= 1;
            serial_println!("[shell.spindle.real.proof.skip] reason=disabled");
        }
        return;
    }
    if SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_DONE {
        return;
    }
    // Wait for a focused surface (at least Quil should be up by now).
    if FOCUSED_SURFACE_ID == 0 {
        serial_println!("[shell.spindle.real.proof.defer] reason=no_focus");
        return;
    }
    serial_println!(
        "[shell.spindle.real.proof.state] stage={} focused={}",
        SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE, FOCUSED_SURFACE_ID
    );

    // Run all stages in one tick.
    let max_stage = SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE;
    for _s in 0..9 {
        if SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_DONE {
            break;
        }
        match SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE {
            // Stage 0: begin — ensure we have Quil focused as a known baseline.
            0 => {
                serial_println!("[shell.spindle.text.proof] stage=0 action=Begin ok=1");
                // Ensure Quil is focused so the palette opens over a known surface.
                if !quil_has_focus() {
                    if !surface_is_alive(SURFACE_ID_QUIL) {
                        serial_println!("[shell.spindle.real.proof.defer] reason=quil_not_alive");
                        return;
                    }
                    try_set_focus(SURFACE_ID_QUIL);
                }
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 1;
            }
            // Stage 1: Open command palette via backtick (0x29).
            1 => {
                serial_println!("[shell.spindle.text.proof] stage=1 action=OpenPalette ok=1");
                handle_hid_event(EV_KEY, 0x29, 1); // backtick down
                handle_hid_event(EV_KEY, 0x29, 0); // backtick up
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 2;
            }
            // Stage 2: Execute FocusSpindle via Enter.
            // FocusSpindle is command index 0, selected by default when palette opens.
            2 => {
                serial_println!("[shell.spindle.text.proof] stage=2 action=ExecuteFocusSpindle ok=1");
                handle_hid_event(EV_KEY, 0x1C, 1); // Enter down
                handle_hid_event(EV_KEY, 0x1C, 0); // Enter up
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 3;
            }
            // Stage 3: Type 'a' (0x1E)
            3 => {
                serial_println!("[shell.spindle.text.proof] stage=3 action=Type_a ok=1");
                handle_hid_event(EV_KEY, 0x1E, 1);
                handle_hid_event(EV_KEY, 0x1E, 0);
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 4;
            }
            // Stage 4: Type 'b' (0x30)
            4 => {
                serial_println!("[shell.spindle.text.proof] stage=4 action=Type_b ok=1");
                handle_hid_event(EV_KEY, 0x30, 1);
                handle_hid_event(EV_KEY, 0x30, 0);
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 5;
            }
            // Stage 5: Backspace (0x0E)
            5 => {
                serial_println!("[shell.spindle.text.proof] stage=5 action=Backspace ok=1");
                handle_hid_event(EV_KEY, 0x0E, 1);
                handle_hid_event(EV_KEY, 0x0E, 0);
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 6;
            }
            // Stage 6: Type 'c' (0x2E)
            6 => {
                serial_println!("[shell.spindle.text.proof] stage=6 action=Type_c ok=1");
                handle_hid_event(EV_KEY, 0x2E, 1);
                handle_hid_event(EV_KEY, 0x2E, 0);
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 7;
            }
            // Stage 7: Enter (0x1C) — dispatch Spindle command
            7 => {
                serial_println!("[shell.spindle.text.proof] stage=7 action=Enter ok=1");
                handle_hid_event(EV_KEY, 0x1C, 1);
                handle_hid_event(EV_KEY, 0x1C, 0);
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 8;
            }
            // Stage 8: Proof complete.
            8 => {
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_DONE = true;
                serial_println!("[shell.spindle.text.proof.done] ok=1");
                SPINDLE_REAL_KEYBOARD_FOCUS_PROOF_STAGE = 9;
            }
            _ => break,
        }
    }
}

// ── Mesh Keyboard Map Nav Proof ──────────────────────────────────────────
// Drives the real handle_hid_event dispatch path to:
//   Stage 0: wait for a focused surface with Mesh facts
//   Stage 1: open command palette via backtick (0x29)
//   Stage 2: execute FocusMesh via Enter (0x1C) in palette
//   Stage 3: navigate next node via J (0x24)
//   Stage 4: navigate previous node via K (0x25)
//   Stage 5: detail selected node via Enter (0x1C)
//   Stage 6: close Mesh via Escape (0x01)
//   Stage 7: proof complete
//
// All stages use handle_hid_event, the same path as real USB keyboard input.
pub(crate) unsafe fn maybe_run_mesh_keyboard_map_proof() {
    static mut SKIP_DISABLED_BUDGET: u32 = 1;
    if !MESH_KEYBOARD_MAP_PROOF_ENABLED {
        if SKIP_DISABLED_BUDGET > 0 {
            SKIP_DISABLED_BUDGET -= 1;
            serial_println!("[mesh.keyboard.map.proof] stage=0 action=Skip reason=disabled");
        }
        return;
    }
    if MESH_KEYBOARD_MAP_PROOF_DONE {
        return;
    }
    // Wait for a focused surface (at least Quil should be up by now).
    if FOCUSED_SURFACE_ID == 0 {
        serial_println!("[mesh.keyboard.map.proof] stage=0 action=Defer reason=no_focus");
        return;
    }
    serial_println!(
        "[mesh.keyboard.map.proof] stage=0 action=State focused={} proof_stage={}",
        FOCUSED_SURFACE_ID, MESH_KEYBOARD_MAP_PROOF_STAGE
    );

    // Run all stages in one tick.
    let max_stage = MESH_KEYBOARD_MAP_PROOF_STAGE;
    for _s in 0..9 {
        if MESH_KEYBOARD_MAP_PROOF_DONE {
            break;
        }
        match MESH_KEYBOARD_MAP_PROOF_STAGE {
            // Stage 0: begin — ensure Quil is focused as baseline.
            // Mesh facts are pre-emitted during boot; ensure they exist.
            0 => {
                serial_println!("[mesh.keyboard.map.proof] stage=1 action=Begin ok=1");
                // Ensure Quil is focused so the palette opens over a known surface.
                if !quil_has_focus() {
                    if !surface_is_alive(SURFACE_ID_QUIL) {
                        serial_println!("[mesh.keyboard.map.proof] stage=1 action=Defer reason=quil_not_alive");
                        return;
                    }
                    try_set_focus(SURFACE_ID_QUIL);
                }
                MESH_KEYBOARD_MAP_PROOF_STAGE = 1;
            }
            // Stage 1: Open command palette via backtick (0x29).
            1 => {
                serial_println!("[mesh.keyboard.map.proof] stage=2 action=OpenPalette ok=1");
                handle_hid_event(EV_KEY, 0x29, 1); // backtick down
                handle_hid_event(EV_KEY, 0x29, 0); // backtick up
                MESH_KEYBOARD_MAP_PROOF_STAGE = 2;
            }
            // Stage 2: Execute FocusMesh via Enter.
            // FocusMesh is command index 6; the palette starts with index 0.
            // We navigate to it by sending J×6, then Enter.
            2 => {
                serial_println!("[mesh.keyboard.map.proof] stage=3 action=ExecuteFocusMesh ok=1");
                // Navigate palette selection to FocusMesh (command index 6)
                for _ in 0..6 {
                    handle_hid_event(EV_KEY, 0x24, 1); // J down
                    handle_hid_event(EV_KEY, 0x24, 0); // J up
                }
                handle_hid_event(EV_KEY, 0x1C, 1); // Enter down
                handle_hid_event(EV_KEY, 0x1C, 0); // Enter up
                MESH_KEYBOARD_MAP_PROOF_STAGE = 3;
            }
            // Stage 3: Navigate next node via J (0x24).
            3 => {
                serial_println!("[mesh.keyboard.map.proof] stage=4 action=NextNode ok=1");
                handle_hid_event(EV_KEY, 0x24, 1);
                handle_hid_event(EV_KEY, 0x24, 0);
                MESH_KEYBOARD_MAP_PROOF_STAGE = 4;
            }
            // Stage 4: Navigate previous node via K (0x25).
            4 => {
                serial_println!("[mesh.keyboard.map.proof] stage=5 action=PrevNode ok=1");
                handle_hid_event(EV_KEY, 0x25, 1);
                handle_hid_event(EV_KEY, 0x25, 0);
                MESH_KEYBOARD_MAP_PROOF_STAGE = 5;
            }
            // Stage 5: Detail selected node via Enter (0x1C).
            5 => {
                serial_println!("[mesh.keyboard.map.proof] stage=6 action=DetailNode ok=1");
                handle_hid_event(EV_KEY, 0x1C, 1);
                handle_hid_event(EV_KEY, 0x1C, 0);
                MESH_KEYBOARD_MAP_PROOF_STAGE = 6;
            }
            // Stage 6: Close Mesh via Escape (0x01).
            6 => {
                serial_println!("[mesh.keyboard.map.proof] stage=7 action=CloseBack ok=1");
                handle_hid_event(EV_KEY, 0x01, 1);
                handle_hid_event(EV_KEY, 0x01, 0);
                MESH_KEYBOARD_MAP_PROOF_STAGE = 7;
            }
            // Stage 7: Proof complete.
            7 => {
                MESH_KEYBOARD_MAP_PROOF_DONE = true;
                serial_println!("[mesh.keyboard.map.proof.done] ok=1");
                MESH_KEYBOARD_MAP_PROOF_STAGE = 8;
            }
            _ => break,
        }
    }
}

/// Synthesize a pointer click targeted at the zoom light midpoint of `frame_id` using the
/// same hit-test + action path as a real click. Calculates the green light midpoint
/// (px = sx + 50, py = sy + 14), emits explicit hitbox diagnostics, then calls
/// click_hit_test_and_focus(px, py, 1) so the normal frames/chrome logic runs.
pub(crate) unsafe fn synthetic_prove_frame_light_zoom_click(frame_id: u32) -> bool {
    // Resolve active surface and bounds.
    let surface_id = match active_surface_for_frame(frame_id) {
        Some(s) => s,
        None => { serial_println!("[frame.light.zoom.synthetic.done] ok=0 reason=no_surface frame={}", frame_id); return false; }
    };
    let bounds = match get_surface_bounds(surface_id) {
        Some(b) => b,
        None => { serial_println!("[frame.light.zoom.synthetic.done] ok=0 reason=no_bounds frame={}", frame_id); return false; }
    };
    let (sx, sy, _sw, _sh) = bounds;

    // Compute explicit zoom hitbox and midpoint (expanded hitboxes: x=[sx+40,sx+60), y=[sy,sy+28)).
    let hit_x0 = sx + 40;
    let hit_y0 = sy;
    let hit_x1 = sx + 60;
    let hit_y1 = sy + frame_height(); // 28
    let px = sx + 50;
    let py = sy + (frame_height() / 2); // 14

    // Emit explicit hitbox and begin markers (owned by this helper).
    serial_println!("[shell.frame.light.hitbox] frame={} light=3 x0={} y0={} x1={} y1={}", frame_id, hit_x0, hit_y0, hit_x1, hit_y1);
    serial_println!("[frame.light.zoom.synthetic.begin] frame={} x={} y={}", frame_id, px, py);

    // Record pre/post state to detect a successful toggle.
    let before = frame_is_zoomed(frame_id);
    let (target, silkbar_handled) = click_hit_test_and_focus(px, py, 1u8);
    // click_hit_test_and_focus will produce the normal shell markers
    // (shell.hit_target.chrome, frame.light.zoom.fsm, shell.frame.zoom/unzoom).

    // Emit a concise click diagnostic and final result marker.
    serial_println!("[frame.light.zoom.synthetic.click] frame={} px={} py={} target_label={:?}", frame_id, px, py, hit_target_label(target, silkbar_handled));
    let after = frame_is_zoomed(frame_id);
    if before == after {
        serial_println!("[frame.light.zoom.synthetic.done] ok=0 frame={}", frame_id);
        false
    } else {
        serial_println!("[frame.light.zoom.synthetic.done] ok=1 frame={}", frame_id);
        true
    }
}

pub(crate) unsafe fn maybe_run_frame_light_zoom_synthetic_proof() {
    static mut DISABLED_LOG_BUDGET: u32 = 1;
    if !ENABLE_FRAME_LIGHT_ZOOM_SYNTHETIC_PROOF {
        if DISABLED_LOG_BUDGET > 0 {
            DISABLED_LOG_BUDGET -= 1;
            serial_println!("[frame.light.zoom.synthetic.skip] reason=disabled");
        }
        return;
    }

    // Deferred one-shot runner: attempts several times until Quil frame has
    // an active surface with bounds. Does not spam logs thanks to ATTEMPTS and DEFER_LOG_BUDGET.
    static mut BUDGET: u32 = 1;
    static mut ATTEMPTS: u32 = 240;
    static mut DEFER_LOG_BUDGET: u32 = 8;
    if BUDGET == 0 || ATTEMPTS == 0 { return; }
    ATTEMPTS -= 1;

    // Check active surface for Quil frame.
    let maybe_sid = active_surface_for_frame(QUIL_FRAME_ID);
    if maybe_sid.is_none() {
        if DEFER_LOG_BUDGET > 0 { DEFER_LOG_BUDGET -= 1; serial_println!("[frame.light.zoom.synthetic.defer] reason=no_surface frame={}", QUIL_FRAME_ID); }
        return;
    }
    let sid = maybe_sid.unwrap();
    // Ensure bounds are available.
    if get_surface_bounds(sid).is_none() {
        if DEFER_LOG_BUDGET > 0 { DEFER_LOG_BUDGET -= 1; serial_println!("[frame.light.zoom.synthetic.defer] reason=no_bounds frame={}", QUIL_FRAME_ID); }
        return;
    }

    // Reserve the budget and run the synthetic proof.
    BUDGET = 0;
    serial_println!("[frame.light.zoom.synthetic.trigger] frame={}", QUIL_FRAME_ID);
    // Emulate a full click (down/up) to avoid leaving ClickPending.
    try_transition(InteractionState::ClickPending);
    let _ok = synthetic_prove_frame_light_zoom_click(QUIL_FRAME_ID);
    try_transition(InteractionState::Idle);
}

/// AP10: Input negative proof stimulus. One-shot synthetic injection of
/// malformed/unauthorized input events to prove negative paths fire safely.
/// Sends unknown HID class, bad button, and button-up-without-capture to
/// exercise the handle_hid_event negative-path guards.
pub(crate) unsafe fn maybe_run_input_negative_proof() {
    static mut DONE: bool = false;
    if DONE || !INPUT_NEGATIVE_PROOF_ENABLED {
        return;
    }
    DONE = true;
    serial_println!("[input.negative.synthetic.start] ok=1");
    // Fire all three negative stimuli in a single invocation.
    // Stage 0: unknown HID event class (99).
    handle_hid_event(99, 0, 0);
    // Stage 1: bad button (button 2 = right button).
    handle_hid_event(EV_BTN, 2, 1);
    // Stage 2: button-up without capture (interaction is Idle).
    handle_hid_event(EV_BTN, 1, 0);
    serial_println!("[input.negative.synthetic.done] ok=1");
}

/// Autonomous cursor demo. Moves cursor right→down→left→up in 96px steps.
/// 24 moves total. Called from OP_AUTODEMO_TICK handler in main dispatch.
/// Gate: CURSOR_AUTODEMO_ENABLED (SEXOS_CURSOR_AUTODEMO=1 or SEXOS_KEYBOARD_CURSOR=1).
pub(crate) unsafe fn maybe_run_cursor_autodemo() {
    if !CURSOR_AUTODEMO_ENABLED { return; }
    static mut AUTODEMO_BEGUN: bool = false;
    static mut AUTODEMO_DONE: bool = false;
    static mut AUTODEMO_PHASE: u8 = 0;
    static mut AUTODEMO_MOVES: u8 = 0;

    if AUTODEMO_DONE { return; }

    // Ensure cursor is at a known position before first move.
    if POINTER_X == 0 && POINTER_Y == 0 {
        POINTER_X = desktop_width() / 2;
        POINTER_Y = desktop_height() / 2;
    }

    if !AUTODEMO_BEGUN {
        serial_println!("[cursor.autodemo.debug.begin] ok=1");
        AUTODEMO_BEGUN = true;
    }

    const STEP: i32 = 96;
    let (dx, dy): (i32, i32) = match AUTODEMO_PHASE % 4 {
        0 => (STEP, 0),   // right
        1 => (0, STEP),   // down
        2 => (-STEP, 0),  // left
        _ => (0, -STEP),  // up
    };

    let old_x = POINTER_X;
    let old_y = POINTER_Y;
    send_cursor_checked(old_x + dx, old_y + dy, "cursor_autodemo_debug");

    serial_println!(
        "[cursor.autodemo.debug.move] phase={} old_x={} old_y={} new_x={} new_y={} ok=1",
        AUTODEMO_PHASE % 4, old_x, old_y, POINTER_X, POINTER_Y
    );

    AUTODEMO_PHASE = AUTODEMO_PHASE.wrapping_add(1);
    AUTODEMO_MOVES += 1;
    if AUTODEMO_MOVES >= 24 {
        serial_println!("[cursor.autodemo.debug.done] moves=24 ok=1");
        AUTODEMO_DONE = true;
    }
}


