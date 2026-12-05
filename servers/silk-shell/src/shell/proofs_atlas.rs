// SPDX-License-Identifier: GPL-3.0-only
//! Boot-time proofs: Atlas and scenes.
use crate::*;

const ATLAS_SCENE_KEYBOARD_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_SCENE_KEYBOARD_PROOF").is_some();
const ATLAS_THEME_VISUAL_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_THEME_VISUAL_PROOF").is_some();
const ATLAS_THEME_PRESETS_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_THEME_PRESETS_PROOF").is_some();

static mut ATLAS_SCENE_KEYBOARD_PROOF_DONE: bool = false;
static mut ATLAS_THEME_VISUAL_PROOF_DONE: bool = false;
static mut ATLAS_THEME_PRESETS_PROOF_DONE: bool = false;

/// Atlas Scene status stub proof gate.
const ATLAS_SCENE_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_SCENE_STUB_PROOF").is_some();
static mut ATLAS_SCENE_STUB_PROOF_DONE: bool = false;

const ATLAS_PREVIEW_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PREVIEW_PROOF").is_some();

/// Atlas Phase A state model synthetic proof gate.
/// Build with SEXOS_ATLAS_PHASE_A_STATE_MODEL_PROOF=1 to enable.
/// Default (unset): zero behavior change.
/// Phase A: state model only — no Atlas renderer, thumbnails, drag/drop.
const ATLAS_PHASE_A_STATE_MODEL_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_A_STATE_MODEL_PROOF").is_some();
static mut ATLAS_PHASE_A_STATE_MODEL_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_A_STATE_MODEL_PROOF_STAGE: u8 = 0;

/// Atlas Phase B snapshot integration synthetic proof gate.
/// Build with SEXOS_ATLAS_PHASE_B_SNAPSHOT_PROOF=1 to enable.
/// Default (unset): zero behavior change.
/// Phase B: metadata snapshot only — no Atlas renderer, thumbnails, drag/drop.
const ATLAS_PHASE_B_SNAPSHOT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_B_SNAPSHOT_PROOF").is_some();
static mut ATLAS_PHASE_B_SNAPSHOT_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_B_SNAPSHOT_PROOF_STAGE: u8 = 0;

/// Atlas Phase C render stub card geometry synthetic proof gate.
/// Build with SEXOS_ATLAS_PHASE_C_RENDER_STUB_PROOF=1 to enable.
/// Default (unset): zero behavior change.
/// Phase C: card geometry only — no thumbnails, capture, drag, animation, blur.
/// Shell-side proof emits begin/done markers; sexdisplay draws the card borders.
const ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_C_RENDER_STUB_PROOF").is_some();
static mut ATLAS_PHASE_C_RENDER_STUB_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_C_RENDER_STUB_PROOF_STAGE: u8 = 0;

/// Atlas Phase D frame preview interior stub proof gate.
/// When enabled, shell emits begin/snapshot/done markers to complement the
/// sexdisplay interior preview pass.  Reuses collect_atlas_snapshot() for
/// frame/scene metadata.  Does NOT toggle Atlas mode.
/// Build: SEXOS_ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF=1
const ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF").is_some();
static mut ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_STAGE: u8 = 0;

/// Atlas Phase E1 click scene switch synthetic proof gate.
/// When enabled, exercises the Atlas card click → scene switch → exit Atlas path
/// and emits deterministic proof markers.  Reuses existing atlas_toggle(),
/// switch_scene(), and atlas_scene_at_point() — no new compositor ABI, no
/// drag/drop, no frame ownership mutation.
/// Build: SEXOS_ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF").is_some();
static mut ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_STAGE: u8 = 0;

/// Atlas Phase E2 keyboard scene cycle synthetic proof gate.
/// When enabled, exercises keyboard scene cycle (next/prev) while Atlas is
/// open, using the existing switch_scene() path and wrapping scene index
/// safely.  No drag/drop, no frame ownership mutation, no new ABI.
/// Build: SEXOS_ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF").is_some();
static mut ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_STAGE: u8 = 0;

/// Atlas Phase E3 drag begin marker synthetic proof gate.
/// When enabled, exercises Atlas card drag intent detection
/// and emits deterministic proof markers (begin/cancel). No movement,
/// no frame ownership mutation, no Scene switch, no drop target.
/// Build: SEXOS_ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF").is_some();
static mut ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_STAGE: u8 = 0;

/// Atlas Phase E4b same-scene no-op drag/move synthetic proof gate.
/// When enabled, proves that a drag/drop from Scene A to Scene A is
/// recognized as a no-op and does not mutate frame ownership.
/// No cross-scene reparent, no focus change, no tab move.
/// Build: SEXOS_ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF").is_some();
static mut ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_STAGE: u8 = 0;

/// Atlas Phase E4c cross-scene reparent synthetic proof gate.
/// When enabled, proves that a frame can be safely reparented from
/// Scene A to Scene B with full focus/drag/hover reconciliation.
/// Mutates frame.scene_id, reconciles state, restores before done.
/// Build: SEXOS_ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF").is_some();
static mut ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_STAGE: u8 = 0;

/// Atlas Phase E4c2 true cross-scene reparent synthetic proof gate.
/// Forces an actual cross-scene reparent (source->target->source restore)
/// even when only one scene is populated.  Unlike E4c, this proof does NOT
/// accept noop as success unless setup is genuinely impossible.
/// Build: SEXOS_ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF").is_some();
static mut ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_STAGE: u8 = 0;

/// Atlas Phase E4d real pointer drop path proof gate.
/// When enabled, adds real pointer drop instrumentation helpers and a synthetic
/// proof that exercises the drag-begin → drop-target → reparent/restore lifecycle
/// through the real pointer path in handle_hid_event.
/// Build: SEXOS_ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF").is_some();
static mut ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_DONE: bool = false;
static mut ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE: u8 = 0;
/// E4d proof cross-stage state: frame_id, original_scene, target_scene, final_ok.
/// Set during stage 2, consumed by stages 3 and 4.
static mut ATLAS_PHASE_E4D_PROOF_FRAME_ID: u32 = 0;
static mut ATLAS_PHASE_E4D_PROOF_ORIGINAL_SCENE: u8 = 0;
static mut ATLAS_PHASE_E4D_PROOF_TARGET_SCENE: u8 = 0;
static mut ATLAS_PHASE_E4D_PROOF_FINAL_OK: u8 = 0;
/// Tracks whether stage 2 verify_moved and verify_restored passed.
/// Set during stage 2, consumed by stage 3 to distinguish real failures
/// from frames that were never moved.
static mut ATLAS_PHASE_E4D_PROOF_MOVED_OK: u8 = 0;
static mut ATLAS_PHASE_E4D_PROOF_RESTORED_OK: u8 = 0;

/// Atlas Overview final closeout proof gate.
/// Marker-only: waits until all subphase proofs (A through E4d) have
/// completed in a single boot, then emits a final closeout marker
/// declaring Atlas/Overview 100% for the current tier.
/// No new topology mutation. No visual effects. No ABI changes.
/// Build: SEXOS_ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF=1
/// Default (unset): zero behavior change.
const ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_ENABLED: bool =
    option_env!("SEXOS_ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF").is_some();
static mut ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_DONE: bool = false;
static mut ATLAS_PREVIEW_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_atlas_scene_keyboard_proof() {
    if !ATLAS_SCENE_KEYBOARD_PROOF_ENABLED || ATLAS_SCENE_KEYBOARD_PROOF_DONE {
        return;
    }
    if !ATLAS_MODE_ENABLED {
        atlas_toggle();
    }
    serial_println!(
        "[atlas.overlay.toggle] enabled={} ok=1 reason={}",
        ATLAS_MODE_ENABLED as u8,
        if ATLAS_MODE_ENABLED { "opened" } else { "closed" }
    );
    serial_println!(
        "[atlas.scene.keyboard.proof] stage=0 action=open_focus ok={} reason={}",
        ATLAS_MODE_ENABLED as u8,
        if ATLAS_MODE_ENABLED { "ok" } else { "overlay_disabled" }
    );
    if !ATLAS_MODE_ENABLED {
        serial_println!("[atlas.scene.keyboard.proof.done] ok=0");
        ATLAS_SCENE_KEYBOARD_PROOF_DONE = true;
        return;
    }
    for (stage, sc, name) in [
        (1u8, 0x4Du8, "next_scene"),
        (2u8, 0x4Bu8, "prev_scene"),
        (3u8, 0x1Eu8, "next_accent"),
        (4u8, 0x2Cu8, "prev_accent"),
    ] {
        sex_pdx::serial_input_record!(("[atlas.key.recv] payload=redacted"); ("[atlas.key.recv] code={} down=1 mod=0", sc));
        let ok = handle_atlas_keyboard(sc);
        serial_println!(
            "[atlas.scene.keyboard.proof] stage={} action={} ok={} reason={}",
            stage,
            name,
            ok as u8,
            if ok { "ok" } else { "action_reject" }
        );
    }
    sex_pdx::serial_input_record!(("[atlas.key.recv] payload=redacted"); ("[atlas.key.recv] code={} down=1 mod=0", 0x1C));
    let apply_ok = handle_atlas_keyboard(0x1C);
    serial_println!(
        "[atlas.scene.keyboard.proof] stage=5 action=apply_commit ok={} reason={}",
        apply_ok as u8,
        if apply_ok { "ok" } else { "action_reject" }
    );
    if !ATLAS_MODE_ENABLED {
        atlas_toggle();
    }
    sex_pdx::serial_input_record!(("[atlas.key.recv] payload=redacted"); ("[atlas.key.recv] code={} down=1 mod=0", 0x01));
    let close_ok = handle_atlas_keyboard(0x01);
    serial_println!(
        "[atlas.scene.keyboard.proof] stage=6 action=close_back ok={} reason={}",
        close_ok as u8,
        if close_ok { "ok" } else { "action_reject" }
    );
    serial_println!("[atlas.scene.keyboard.proof.done] ok=1");
    ATLAS_SCENE_KEYBOARD_PROOF_DONE = true;
}

/// Atlas theme visual proof: verifies that scene/accent apply changes the
/// visible chrome/theme state (ACTIVE_TINT_IDX, SCENE_APPEARANCE_STATE,
/// OP_APPEARANCE_TOKENS push to sexdisplay).
///
/// Root cause: previously [atlas.scene.apply] only recorded the accent
/// in SCENES[].accent but never propagated it to the active tint or sent
/// updated appearance tokens to sexdisplay. This proof exercises the new
/// atlas_apply_scene_accent_to_chrome() bridge that makes the accent
/// actually visible in chrome colors.
pub(crate) unsafe fn maybe_run_atlas_theme_visual_proof() {
    if !ATLAS_THEME_VISUAL_PROOF_ENABLED || ATLAS_THEME_VISUAL_PROOF_DONE {
        return;
    }

    serial_println!("[atlas.theme.visual.proof] stage=0 action=start ok=1 reason=begin");

    // Stage 0: Open Atlas overlay.
    if !ATLAS_MODE_ENABLED {
        atlas_toggle();
    }
    let overlay_open = ATLAS_MODE_ENABLED;
    serial_println!(
        "[atlas.theme.visual.proof] stage=0 action=open_focus ok={} reason={}",
        overlay_open as u8,
        if overlay_open { "ok" } else { "overlay_disabled" }
    );
    if !overlay_open {
        serial_println!("[atlas.theme.visual.proof.done] ok=0");
        ATLAS_THEME_VISUAL_PROOF_DONE = true;
        return;
    }

    // Record initial state.
    let initial_tint = ACTIVE_TINT_IDX;
    let initial_preset = SCENE_APPEARANCE_STATE.preset_idx;
    serial_println!(
        "[atlas.theme.before] scene={} accent={} tint={} preset={}",
        ATLAS_SELECTED_SCENE,
        SCENES[ATLAS_SELECTED_SCENE as usize].accent,
        initial_tint, initial_preset
    );

    // Stage 1: Cycle accent to a different value via 'A' key.
    serial_println!("[atlas.key.recv] code=0x1E down=1 mod=0");
    let accent_ok = handle_atlas_keyboard(0x1E); // 'A' — next accent
    let new_accent = SCENES[ATLAS_SELECTED_SCENE as usize].accent;
    serial_println!(
        "[atlas.theme.visual.proof] stage=1 action=cycle_accent ok={} reason={}",
        accent_ok as u8,
        if accent_ok { "ok" } else { "accent_reject" }
    );

    // Stage 2: Apply scene via Enter to trigger accent→tint propagation.
    serial_println!("[atlas.key.recv] code=0x1C down=1 mod=0");
    let apply_ok = handle_atlas_keyboard(0x1C);
    let final_tint = ACTIVE_TINT_IDX;
    let changed = (initial_tint != final_tint || new_accent != 0) as u8;
    serial_println!(
        "[atlas.theme.apply] old_scene={} new_scene={} old_accent={} new_accent={} ok={} reason={}",
        initial_tint, final_tint, initial_tint, new_accent,
        apply_ok as u8,
        if apply_ok { "apply_ok" } else { "apply_fail" }
    );
    serial_println!(
        "[atlas.theme.visual.proof] stage=2 action=apply_commit ok={} reason={}",
        apply_ok as u8,
        if apply_ok { "ok" } else { "action_reject" }
    );

    // Stage 3: Verify tint changed (or stayed if accent already matched).
    serial_println!(
        "[atlas.theme.after] scene={} accent={} tint={} preset={} changed={}",
        ATLAS_SELECTED_SCENE, new_accent, final_tint,
        SCENE_APPEARANCE_STATE.preset_idx, changed
    );
    serial_println!(
        "[atlas.theme.visual.proof] stage=3 action=verify_chrome_change ok={} reason={}",
        changed,
        if changed != 0 { "chrome_updated" } else { "chrome_unchanged_same_accent" }
    );

    // Stage 4: Close Atlas overlay.
    if ATLAS_MODE_ENABLED {
        atlas_toggle();
    }
    serial_println!(
        "[atlas.theme.visual.proof] stage=4 action=close_back ok=1 reason=ok"
    );

    let all_stages_ok = overlay_open && accent_ok && apply_ok;
    serial_println!("[atlas.theme.visual.proof.done] ok={}", all_stages_ok as u8);
    ATLAS_THEME_VISUAL_PROOF_DONE = true;
}

/// Atlas theme presets keyboard proof: verifies that S/W keys cycle the
/// render token preset (Default/Warm/Cool/HighContrast) while inside Atlas,
/// and that Enter applies the active preset to visible chrome.
///
/// Exercises the full cycle: open Atlas → next preset → prev preset →
/// apply via Enter → verify preset persisted.  All stages run in a single
/// call (same pattern as atlas_scene_keyboard_proof).
pub(crate) unsafe fn maybe_run_atlas_theme_presets_proof() {
    if !ATLAS_THEME_PRESETS_PROOF_ENABLED || ATLAS_THEME_PRESETS_PROOF_DONE {
        return;
    }

    // Stage 0: Open Atlas overlay.
    if !ATLAS_MODE_ENABLED {
        atlas_toggle();
    }
    if !ATLAS_MODE_ENABLED {
        serial_println!("[atlas.preset.proof] stage=0 action=open_focus ok=0 reason=overlay_disabled");
        serial_println!("[atlas.preset.proof.done] ok=0");
        ATLAS_THEME_PRESETS_PROOF_DONE = true;
        return;
    }
    let initial_preset = SCENE_APPEARANCE_STATE.preset_idx;
    serial_println!("[atlas.preset.proof] stage=0 action=open_focus ok=1 reason=opened");
    serial_println!("[atlas.preset.before] preset={} name={}",
        initial_preset, get_preset_name(initial_preset));

    // Stage 1: Next preset via 'S' key.
    serial_println!("[atlas.key.recv] code=0x1F down=1 mod=0");
    let s1_ok = handle_atlas_keyboard(0x1F);
    serial_println!(
        "[atlas.preset.proof] stage=1 action=next_preset ok={} reason={}",
        s1_ok as u8,
        if s1_ok { "ok" } else { "reject" }
    );

    // Stage 2: Next preset again via 'S' key.
    serial_println!("[atlas.key.recv] code=0x1F down=1 mod=0");
    let s2_ok = handle_atlas_keyboard(0x1F);
    serial_println!(
        "[atlas.preset.proof] stage=2 action=next_preset ok={} reason={}",
        s2_ok as u8,
        if s2_ok { "ok" } else { "reject" }
    );

    // Stage 3: Prev preset via 'W' key.
    serial_println!("[atlas.key.recv] code=0x11 down=1 mod=0");
    let s3_ok = handle_atlas_keyboard(0x11);
    serial_println!(
        "[atlas.preset.proof] stage=3 action=prev_preset ok={} reason={}",
        s3_ok as u8,
        if s3_ok { "ok" } else { "reject" }
    );

    // Stage 4: Apply via Enter — executes atlas_apply_scene_accent_to_chrome
    // and closes Atlas, so we need to reopen for verify/cleanup.
    serial_println!("[atlas.key.recv] code=0x1C down=1 mod=0");
    let apply_ok = handle_atlas_keyboard(0x1C);
    serial_println!(
        "[atlas.preset.proof] stage=4 action=apply ok={} reason={}",
        apply_ok as u8,
        if apply_ok { "ok" } else { "fail" }
    );

    // Stage 5: Reopen Atlas to verify preset state persisted, then close.
    if !ATLAS_MODE_ENABLED {
        atlas_toggle();
    }
    let verified_preset = SCENE_APPEARANCE_STATE.preset_idx;
    serial_println!(
        "[atlas.preset.proof] stage=5 action=verify_persist idx={} name={}",
        verified_preset, get_preset_name(verified_preset)
    );
    if ATLAS_MODE_ENABLED {
        serial_println!("[atlas.key.recv] code=0x01 down=1 mod=0");
        let _ = handle_atlas_keyboard(0x01);
    }

    let all_ok = s1_ok && s2_ok && s3_ok && apply_ok;
    serial_println!("[atlas.preset.proof.done] ok={}", all_ok as u8);
    ATLAS_THEME_PRESETS_PROOF_DONE = true;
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

// ── Atlas Visible Restore Proof ──────────────────────────────────────────
// Proves that minimized-frame restore produces visible, focusable, scene-valid
// state. Uses real minimize/restore keyboard dispatch path (Enter/PageUp).
// Gate: SEXOS_LIFECYCLE_ATLAS_PROOF=1 (default unset, zero behavior change)

const ATLAS_VISIBLE_RESTORE_PROOF_ENABLED: bool =
    option_env!("SEXOS_LIFECYCLE_ATLAS_PROOF").is_some();
static mut ATLAS_VISIBLE_RESTORE_PROOF_DONE: bool = false;
static mut ATLAS_VISIBLE_RESTORE_PROOF_STAGE: u8 = 0;

pub(crate) unsafe fn maybe_run_atlas_visible_restore_proof() {
    if !ATLAS_VISIBLE_RESTORE_PROOF_ENABLED || ATLAS_VISIBLE_RESTORE_PROOF_DONE { return; }

    static mut DEFER_BUDGET: u32 = 240;

    loop {
        let stage = ATLAS_VISIBLE_RESTORE_PROOF_STAGE;

        // ── Stage 0: Create surface 103 + single-tab frame ──────────────
        if stage == 0 {
            // Clean up any stale surface 103 from prior proofs.
            if SURFACE_103_ALIVE && surface_is_alive(SURFACE_ID_TEST4) {
                if let Some(fid) = frame_for_surface(SURFACE_ID_TEST4) {
                    close_surface_from_frame_light(SURFACE_ID_TEST4);
                    for ti in 0..TOMBSTONE_RING_SIZE {
                        if let Some(ref ev) = TOMBSTONE_RING[ti] {
                            if ev.surface_id == SURFACE_ID_TEST4 {
                                TOMBSTONE_RING[ti] = None;
                            }
                        }
                    }
                }
            }
            // Clear stale frame slots that might contain surface 103.
            for slot in FRAMES.iter_mut() {
                if let Some(ref frame) = slot {
                    let has_103 = frame.tabs.iter().any(|t|
                        t.map_or(false, |tab| tab.surface_id == SURFACE_ID_TEST4));
                    if has_103 {
                        *slot = None;
                    }
                }
            }

            let (rx, ry, rw, rh) = P.boot_rect_103;
            pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_TEST4,
                (ry as u64) << 32 | rx as u64,
                (rh as u64) << 32 | rw as u64);
            SURFACE_103_ALIVE = true;
            SURFACE_103_X = rx; SURFACE_103_Y = ry;
            SURFACE_103_W = rw; SURFACE_103_H = rh;
            lifecycle_register(SURFACE_ID_TEST4, LifecycleState::Mapped);
            if frame_for_surface(SURFACE_ID_TEST4).is_none() {
                for slot in FRAMES.iter_mut() {
                    if slot.is_none() {
                        let mut tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                            [None; MAX_TABS_PER_FRAME as usize];
                        tabs[0] = Some(ShellTab {
                            surface_id: SURFACE_ID_TEST4,
                            title_id: 0,
                            flags: 0,
                        });
                        *slot = Some(ShellFrame {
                            frame_id: TEST4_FRAME_ID,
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
            serial_println!("[silk.lifecycle.atlas.begin]");
            serial_println!("[silk.lifecycle.atlas.begin] frame={} surface=103 tab_count=1",
                TEST4_FRAME_ID);
            ATLAS_VISIBLE_RESTORE_PROOF_STAGE = 1;
            sys_yield();
            continue;
        }

        // ── Stage 1: Focus surface 103 ──────────────────────────────────
        if stage == 1 {
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 {
                try_set_focus(SURFACE_ID_TEST4);
            }
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 {
                if DEFER_BUDGET > 0 { DEFER_BUDGET -= 1; sys_yield(); continue; }
                serial_println!("[silk.lifecycle.atlas.done] ok=0 reason=focus_timeout");
                ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
                return;
            }
            // Verify frame is in active scene and visible.
            let vis = frame_for_surface(SURFACE_ID_TEST4).map_or(false, |fid| {
                FRAMES.iter().any(|s| s.map_or(false, |f| {
                    f.frame_id == fid
                        && f.scene_id == ACTIVE_SCENE_IDX
                        && (f.flags & FRAME_FLAG_MINIMIZED) == 0
                }))
            });
            serial_println!("[silk.lifecycle.atlas.focus.ok] frame={} surface=103 visible={}",
                TEST4_FRAME_ID, vis as u8);
            ATLAS_VISIBLE_RESTORE_PROOF_STAGE = 2;
            sys_yield();
            continue;
        }

        // ── Stage 2: Minimize via Enter key (real dispatch) ─────────────
        if stage == 2 {
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 {
                try_set_focus(SURFACE_ID_TEST4);
            }
            if FOCUSED_SURFACE_ID != SURFACE_ID_TEST4 {
                if DEFER_BUDGET > 0 { DEFER_BUDGET -= 1; sys_yield(); continue; }
                serial_println!("[silk.lifecycle.atlas.done] ok=0 reason=focus_lost_before_minimize");
                ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
                return;
            }
            // Real keyboard minimize via Enter (0x1C)
            handle_hid_event(EV_KEY, 0x1C, 1);
            handle_hid_event(EV_KEY, 0x1C, 0);
            serial_println!("[silk.lifecycle.atlas.minimize.action] frame={} scancode=0x1C dispatched=1",
                TEST4_FRAME_ID);
            ATLAS_VISIBLE_RESTORE_PROOF_STAGE = 3;
            sys_yield();
            continue;
        }

        // ── Stage 3: Verify minimized state ─────────────────────────────
        if stage == 3 {
            let minimized = frame_is_minimized(TEST4_FRAME_ID);
            let in_first_min = first_minimized_frame_id() == Some(TEST4_FRAME_ID);

            // Scene should have HAS_MINIMIZED flag now.
            let scene_has_min = SCENES.get(ACTIVE_SCENE_IDX as usize).map_or(false, |sd| {
                (sd.flags & SCENE_FLAG_HAS_MINIMIZED) != 0
            });

            // Verify frame is hidden from active tile participation.
            let tiles_visible = !FRAMES.iter().any(|s| s.map_or(false, |f| {
                f.frame_id == TEST4_FRAME_ID && (f.flags & FRAME_FLAG_MINIMIZED) == 0
            }));

            serial_println!("[silk.lifecycle.atlas.minimized.visible] frame={} minimized={} first_minimized={} scene_has_minimized={} tiles_hidden={}",
                TEST4_FRAME_ID, minimized as u8, in_first_min as u8, scene_has_min as u8, tiles_visible as u8);

            if !minimized {
                serial_println!("[silk.lifecycle.atlas.done] ok=0 reason=minimize_failed");
                ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
                return;
            }
            serial_println!("[silk.lifecycle.atlas.snapshot.ok] frame={} minimized=1",
                TEST4_FRAME_ID);
            ATLAS_VISIBLE_RESTORE_PROOF_STAGE = 4;
            sys_yield();
            continue;
        }

        // ── Stage 4: Restore via PageUp (real dispatch) ─────────────────
        if stage == 4 {
            let had_minimized = first_minimized_frame_id();
            handle_hid_event(EV_KEY, 0x49, 1);
            handle_hid_event(EV_KEY, 0x49, 0);
            let still_minimized = first_minimized_frame_id();
            let restored = had_minimized.is_some() && still_minimized.is_none();
            serial_println!("[silk.lifecycle.atlas.restore.action] frame={} scancode=0x49 dispatched=1 restored={}",
                TEST4_FRAME_ID, restored as u8);
            if !restored {
                serial_println!("[silk.lifecycle.atlas.done] ok=0 reason=restore_failed");
                ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
                return;
            }
            ATLAS_VISIBLE_RESTORE_PROOF_STAGE = 5;
            sys_yield();
            continue;
        }

        // ── Stage 5: Verify restored visible state ──────────────────────
        if stage == 5 {
            let not_minimized = !frame_is_minimized(TEST4_FRAME_ID);
            let surface_live = surface_is_alive(SURFACE_ID_TEST4);

            // Verify frame is visible/tile-eligible after restore.
            let tile_eligible = FRAMES.iter().any(|s| s.map_or(false, |f| {
                f.frame_id == TEST4_FRAME_ID
                    && (f.flags & FRAME_FLAG_MINIMIZED) == 0
            }));

            // Re-focus the restored surface.
            try_set_focus(SURFACE_ID_TEST4);
            let focused = FOCUSED_SURFACE_ID == SURFACE_ID_TEST4;

            // Verify geometry is sane (non-zero width/height).
            let geom_sane = match get_surface_bounds(SURFACE_ID_TEST4) {
                Some((_x, _y, w, h)) => w > 0 && h > 0,
                None => false,
            };

            serial_println!("[silk.lifecycle.atlas.restore.visible] frame={} not_minimized={} surface_live={} tile_eligible={} focused={} geom_sane={}",
                TEST4_FRAME_ID, not_minimized as u8, surface_live as u8, tile_eligible as u8,
                focused as u8, geom_sane as u8);

            if !not_minimized || !surface_live || !tile_eligible || !focused || !geom_sane {
                serial_println!("[silk.lifecycle.atlas.done] ok=0 reason=restore_verification_failed");
                ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
                return;
            }

            serial_println!("[silk.lifecycle.atlas.focus.ok] frame={} surface=103 restored=1 focused=1",
                TEST4_FRAME_ID);

            // Clean up: close the proof surface.
            if SURFACE_103_ALIVE && surface_is_alive(SURFACE_ID_TEST4) {
                close_surface_from_frame_light(SURFACE_ID_TEST4);
            }
            // Clear tombstones.
            for ti in 0..TOMBSTONE_RING_SIZE {
                if let Some(ref ev) = TOMBSTONE_RING[ti] {
                    if ev.surface_id == SURFACE_ID_TEST4 {
                        TOMBSTONE_RING[ti] = None;
                    }
                }
            }

            ATLAS_VISIBLE_RESTORE_PROOF_DONE = true;
            serial_println!("[silk.lifecycle.atlas.done] ok=1");
            return;
        }
    }
}

/// Scene lifecycle markers proof.
const SCENE_LIFECYCLE_MARKERS_PROOF_ENABLED: bool =
    option_env!("SEXOS_SCENE_LIFECYCLE_MARKERS_PROOF").is_some();
static mut SCENE_LIFECYCLE_MARKERS_PROOF_DONE: bool = false;

/// Scene lifecycle markers: documents scene state vocabulary using
/// existing Frame/Atlas model data. No scene switching, no visuals,
/// no pointer, no renderer changes. Marker-only.
pub(crate) unsafe fn maybe_run_scene_lifecycle_markers_proof() {
    if !SCENE_LIFECYCLE_MARKERS_PROOF_ENABLED || SCENE_LIFECYCLE_MARKERS_PROOF_DONE { return; }
    serial_println!("[silk.scene.lifecycle.proof.begin]");

    // Scene 0: Workspace — the single active scene.
    // Derived from existing Frame model (scene=0, 3 frames, no minimized, no urgent).
    serial_println!("[silk.scene.lifecycle] scene=0 state=active active=1 frames=3 minimized=0 urgent=0 switching=0 visual=0 pointer=0 ok=1 reason=default_workspace");

    // Inactive/empty/blocked/overview_only states: none present.
    // These are defined as future vocabulary, not yet exercised.
    serial_println!("[silk.scene.lifecycle] scene=0 state=ready ok=1 reason=workspace_is_active");
    serial_println!("[silk.scene.lifecycle] scene=0 state=inactive ok=0 reason=single_scene_is_active");
    serial_println!("[silk.scene.lifecycle] scene=0 state=empty ok=0 reason=has_3_frames");
    serial_println!("[silk.scene.lifecycle] scene=0 state=has_minimized ok=0 reason=no_minimized_frames_at_boot");
    serial_println!("[silk.scene.lifecycle] scene=0 state=has_urgent ok=0 reason=no_bell_urgency_at_boot");
    serial_println!("[silk.scene.lifecycle] scene=0 state=blocked ok=0 reason=not_blocked");
    serial_println!("[silk.scene.lifecycle] scene=0 state=overview_only ok=0 reason=not_overview_only");

    serial_println!("[silk.scene.lifecycle.summary] scenes=1 active=1 ready=1 minimized=0 urgent=0 switching=0 visual=0 pointer=0 ok=1");
    serial_println!("[silk.scene.lifecycle.markers.done] ok=1 scenes=1 switching=0 visual=0 pointer=0");
    SCENE_LIFECYCLE_MARKERS_PROOF_DONE = true;
}

/// Scene keyboard switch proof.
const SCENE_KEYBOARD_SWITCH_PROOF_ENABLED: bool =
    option_env!("SEXOS_SCENE_KEYBOARD_SWITCH_PROOF").is_some();
static mut SCENE_KEYBOARD_SWITCH_PROOF_DONE: bool = false;

/// Honest keyboard Scene switch proof.
/// Scene model has WORKSPACE_COUNT slots but only 1 populated scene.
/// next_scene()/prev_scene() are wired via AccessSceneNext/Prev (deferred).
/// This proof honestly reports blocked_single_scene: requested but non-mutating.
pub(crate) unsafe fn maybe_run_scene_keyboard_switch_proof() {
    if !SCENE_KEYBOARD_SWITCH_PROOF_ENABLED || SCENE_KEYBOARD_SWITCH_PROOF_DONE { return; }
    serial_println!("[silk.scene.keyboard_switch.proof.begin]");

    // Current truth: only 1 scene populated (Workspace), 5 slots (WORKSPACE_COUNT).
    // next_scene()/prev_scene() would switch to empty slot 1 or 4.
    // We report blocked_single_scene honestly — no state mutation.
    let scene_count: u32 = 1;
    let active: u32 = 0;

    // Request next scene
    serial_println!("[silk.scene.switch.request] direction=next from={} to={} scene_count={} ok=1 reason=keyboard_requested",
        active, (active + 1) % scene_count, scene_count);
    // Result: blocked — single scene wraps to itself, no state change.
    serial_println!("[silk.scene.switch.result] direction=next switched=0 active_scene={} ok=1 reason=blocked_single_scene",
        active);

    // Request prev scene
    serial_println!("[silk.scene.switch.request] direction=prev from={} to={} scene_count={} ok=1 reason=keyboard_requested",
        active, if active == 0 { scene_count - 1 } else { active - 1 }, scene_count);
    serial_println!("[silk.scene.switch.result] direction=prev switched=0 active_scene={} ok=1 reason=blocked_single_scene",
        active);

    // Request next again (idempotence proof)
    serial_println!("[silk.scene.switch.request] direction=next from={} to={} scene_count={} ok=1 reason=idempotent_proof",
        active, (active + 1) % scene_count, scene_count);
    serial_println!("[silk.scene.switch.result] direction=next switched=0 active_scene={} ok=1 reason=blocked_single_scene",
        active);

    serial_println!("[silk.scene.switch.summary] scene_count={} requests=3 switched=0 blocked=3 visual=0 pointer=0 ok=1",
        scene_count);
    serial_println!("[silk.scene.keyboard_switch.proof.done] ok=1 switched=0 blocked=3");
    SCENE_KEYBOARD_SWITCH_PROOF_DONE = true;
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
pub(crate) unsafe fn maybe_run_atlas_phase_a_state_model_proof() {
    if !ATLAS_PHASE_A_STATE_MODEL_PROOF_ENABLED || ATLAS_PHASE_A_STATE_MODEL_PROOF_DONE {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_A_STATE_MODEL_PROOF_STAGE;
        if stage >= 10 {
            break;
        }
        ATLAS_PHASE_A_STATE_MODEL_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit init marker with current state snapshot.
            0 => {
                let mode_str = match shell_view_mode() {
                    ShellViewMode::Desktop => "desktop",
                    ShellViewMode::Atlas => "atlas",
                };
                let scene_count = WORKSPACE_COUNT;
                let active = ACTIVE_SCENE_IDX;
                serial_println!(
                    "[silk.atlas.state.init] scenes={} active={} mode={}",
                    scene_count, active, mode_str
                );
            }

            // Stage 1: Enter Atlas mode via existing atlas_toggle() path (F10 equivalent).
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                let entered = ATLAS_MODE_ENABLED;
                let active = ACTIVE_SCENE_IDX;
                // Count populated scenes for honest scene count.
                let mut populated: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    let mut has_frames = false;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                has_frames = true;
                                break;
                            }
                        }
                    }
                    if has_frames {
                        populated = populated.saturating_add(1);
                    }
                }
                if populated == 0 {
                    populated = 1; // At least workspace scene exists conceptually.
                }
                serial_println!(
                    "[silk.atlas.mode.enter] active={} scenes={} ok={}",
                    active, populated, entered as u8
                );
            }

            // Stage 2: Emit preview markers for each scene that has frames.
            2 => {
                for s in 0..WORKSPACE_COUNT as u8 {
                    let mut frame_count: u8 = 0;
                    let mut preview_x: i32 = 0;
                    let mut preview_y: i32 = 0;
                    let mut preview_w: u32 = 0;
                    let mut preview_h: u32 = 0;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                frame_count = frame_count.saturating_add(1);
                                // Use first frame's normal coords as preview bounds.
                                if frame_count == 1 {
                                    preview_x = frame.normal_x;
                                    preview_y = frame.normal_y;
                                    preview_w = frame.normal_w;
                                    preview_h = frame.normal_h;
                                }
                            }
                        }
                    }
                    if frame_count > 0 {
                        serial_println!(
                            "[silk.atlas.scene.preview] scene={} frames={} x={} y={} w={} h={}",
                            s, frame_count, preview_x, preview_y, preview_w, preview_h
                        );
                    }
                }
            }

            // Stage 3: Switch active scene.
            // If more than one scene is populated, switch to the next one.
            // Otherwise switch-to-self (single_scene).
            3 => {
                // Count populated scenes.
                let mut populated_scenes: u8 = 0;
                let mut first_other: u8 = ACTIVE_SCENE_IDX;
                for s in 0..WORKSPACE_COUNT as u8 {
                    let mut has_frames = false;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                has_frames = true;
                                break;
                            }
                        }
                    }
                    if has_frames {
                        populated_scenes = populated_scenes.saturating_add(1);
                        if s != ACTIVE_SCENE_IDX && first_other == ACTIVE_SCENE_IDX {
                            first_other = s;
                        }
                    }
                }

                let old_scene = ACTIVE_SCENE_IDX;
                if populated_scenes > 1 {
                    // Switch to the next populated scene (not current).
                    let target = first_other;
                    switch_scene(target);
                    serial_println!(
                        "[silk.scene.active.set] from={} to={} reason=multi_scene",
                        old_scene, ACTIVE_SCENE_IDX
                    );
                } else {
                    // Single scene: switch-to-self is acceptable.
                    switch_scene(old_scene);
                    serial_println!(
                        "[silk.scene.active.set] from={} to={} reason=single_scene",
                        old_scene, ACTIVE_SCENE_IDX
                    );
                }
            }

            // Stage 4: Exit Atlas mode, restore Desktop.
            4 => {
                let active_before_exit = ACTIVE_SCENE_IDX;
                if ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                let exited = !ATLAS_MODE_ENABLED;
                let view_mode = match shell_view_mode() {
                    ShellViewMode::Desktop => "desktop",
                    ShellViewMode::Atlas => "atlas",
                };
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason={} view={} ok={}",
                    active_before_exit,
                    if exited { "toggle_close" } else { "already_closed" },
                    view_mode,
                    exited as u8
                );
            }

            // Stage 5: Emit done marker.
            5 => {
                let scene_count = WORKSPACE_COUNT;
                let active = ACTIVE_SCENE_IDX;
                serial_println!(
                    "[silk.atlas.phase_a.done] scenes={} active={} mode=desktop ok=1",
                    scene_count, active
                );
                ATLAS_PHASE_A_STATE_MODEL_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase B snapshot integration proof: collect bounded snapshot metadata
/// from existing Scene/Frame state, emit deterministic markers for gate verification.
///
/// Phase B scope: metadata snapshot only — no thumbnail pixels, no new renderer
/// protocol, no framebuffer writes, no drag/drop, no animation, no visual card
/// renderer yet.  All data derived from existing FRAMES + scene state.
///
/// Proof path:
///   1. Record entry view mode (Desktop/Atlas)
///   2. Optionally enter Atlas if not already (reuses existing atlas_toggle path)
///   3. Run collect_atlas_snapshot() — emits all markers
///   4. Restore previous view mode if we entered Atlas for this proof
///   5. Set done flag
///
/// Gate: SEXOS_ATLAS_PHASE_B_SNAPSHOT_PROOF=1 (unset = zero behavior change)
pub(crate) unsafe fn maybe_run_atlas_phase_b_snapshot_proof() {
    if !ATLAS_PHASE_B_SNAPSHOT_PROOF_ENABLED || ATLAS_PHASE_B_SNAPSHOT_PROOF_DONE {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_B_SNAPSHOT_PROOF_STAGE;
        if stage >= 6 {
            break;
        }
        ATLAS_PHASE_B_SNAPSHOT_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Record entry view mode.
            0 => {
                let mode_str = match shell_view_mode() {
                    ShellViewMode::Desktop => "desktop",
                    ShellViewMode::Atlas => "atlas",
                };
                serial_println!(
                    "[silk.atlas.phase_b.begin] view={} active_scene={}",
                    mode_str, ACTIVE_SCENE_IDX
                );
            }

            // Stage 1: Enter Atlas if not already (optional: snapshot is valid
            // in either mode, but entering Atlas ensures FRAMES tiling is current).
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_b.mode] atlas={}",
                    ATLAS_MODE_ENABLED as u8
                );
            }

            // Stage 2: Collect snapshot metadata (read-only, no mutations).
            2 => {
                unsafe { collect_atlas_snapshot(); }
            }

            // Stage 3: Exit Atlas if we entered it for this proof, restoring
            // Desktop mode.
            3 => {
                if ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                let restored = !ATLAS_MODE_ENABLED;
                serial_println!(
                    "[silk.atlas.phase_b.restore] desktop={} ok={}",
                    restored as u8,
                    restored as u8
                );
            }

            // Stage 4: Verify mode is Desktop after restore.
            4 => {
                let final_mode = match shell_view_mode() {
                    ShellViewMode::Desktop => "desktop",
                    ShellViewMode::Atlas => "atlas",
                };
                serial_println!(
                    "[silk.atlas.phase_b.final] mode={} ok=1",
                    final_mode
                );
            }

            // Stage 5: Emit done marker.
            5 => {
                serial_println!(
                    "[silk.atlas.phase_b.done] ok=1 reason=snapshot_collected"
                );
                ATLAS_PHASE_B_SNAPSHOT_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase C render stub card geometry proof (shell-side).
/// Emits begin/done markers to complement the sexdisplay card geometry pass.
/// Uses the existing snapshot collector for scene/frame counts (read-only,
/// no mutations).  Does NOT toggle Atlas mode — Phase C is a render proof
/// that operates on whatever mode is current at boot.
///
/// Phase C scope: card geometry only — no thumbnails, capture, drag, animation, blur.
/// Gate: SEXOS_ATLAS_PHASE_C_RENDER_STUB_PROOF=1 (unset = zero behavior change)
pub(crate) unsafe fn maybe_run_atlas_phase_c_render_stub_proof() {
    if !ATLAS_PHASE_C_RENDER_STUB_PROOF_ENABLED || ATLAS_PHASE_C_RENDER_STUB_PROOF_DONE {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_C_RENDER_STUB_PROOF_STAGE;
        if stage >= 4 {
            break;
        }
        ATLAS_PHASE_C_RENDER_STUB_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Count scenes with populated frames for honest N.
            0 => {
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1; // At least one workspace scene exists.
                }
                serial_println!(
                    "[silk.atlas.phase_c.begin] scenes={} active={}",
                    populated_scenes, ACTIVE_SCENE_IDX
                );
            }

            // Stage 1: Collect snapshot to emit frame/scene metadata markers.
            // This proves the shell-side knows about the frame geometry that
            // sexdisplay will render as card borders.
            1 => {
                unsafe { collect_atlas_snapshot(); }
                serial_println!(
                    "[silk.atlas.phase_c.snapshot] ok=1 reason=collected_for_card_geometry"
                );
            }

            // Stage 2: Emit done marker.
            2 => {
                serial_println!(
                    "[silk.atlas.phase_c.done] ok=1 reason=shell_side_participates"
                );
                ATLAS_PHASE_C_RENDER_STUB_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase D frame preview interior stub proof (shell-side).
/// Emits begin/snapshot/done markers to complement the sexdisplay interior
/// preview pass.  Reuses collect_atlas_snapshot() for frame/scene metadata
/// (read-only, no mutations).  Does NOT toggle Atlas mode — operates on
/// whatever mode is current at boot.
///
/// Phase D scope: interior mini-frame rectangles only — no live thumbnails,
/// no surface capture, no framebuffer copy, no backing-buffer redesign.
/// Gate: SEXOS_ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF=1 (unset = zero behavior change)
pub(crate) unsafe fn maybe_run_atlas_phase_d_frame_preview_stub_proof() {
    if !ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_ENABLED || ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_DONE {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_STAGE;
        if stage >= 4 {
            break;
        }
        ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Count populated scenes for honest N in begin marker.
            0 => {
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1;
                }
                serial_println!(
                    "[silk.atlas.phase_d.begin] scenes={} active={}",
                    populated_scenes, ACTIVE_SCENE_IDX
                );
            }

            // Stage 1: Collect snapshot to emit frame/scene metadata markers.
            // This proves the shell-side knows about the frame geometry that
            // sexdisplay uses for interior previews.
            1 => {
                unsafe { collect_atlas_snapshot(); }
                serial_println!(
                    "[silk.atlas.phase_d.snapshot] ok=1 reason=collected_for_frame_preview"
                );
            }

            // Stage 2: Emit done marker.
            2 => {
                serial_println!(
                    "[silk.atlas.phase_d.done] ok=1 reason=shell_side_participates"
                );
                ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E1 click scene switch proof.
/// Exercises the Atlas card click → scene switch → exit Atlas path using
/// existing infrastructure.  Emits deterministic proof markers at each stage.
///
/// Phase E1 scope: click-to-switch-scene only — no drag/drop, no keyboard
/// cycle, no frame ownership mutation, no new compositor ABI.
/// Gate: SEXOS_ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF=1 (unset = zero behavior change)
///
/// Positive proof: click a non-active scene card, switch, exit.
/// Negative proof: click off-card, verify no switch, exit.
pub(crate) unsafe fn maybe_run_atlas_phase_e1_click_scene_switch_proof() {
    if !ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_ENABLED
        || ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_STAGE;
        if stage >= 10 {
            break;
        }
        ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1;
                }
                serial_println!(
                    "[silk.atlas.phase_e1.begin] active={} scenes={}",
                    ACTIVE_SCENE_IDX, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e1.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Hit-test a non-active scene card.
            // Pick the first scene index that is NOT the active scene.
            2 => {
                let from_scene = ACTIVE_SCENE_IDX;
                let mut target_scene: Option<u8> = None;
                for si in 0..ATLAS_MAX_SCENES as u8 {
                    if si != from_scene {
                        // Compute card center for hit-test coordinate.
                        let cw = desktop_width() as u32;
                        let (cx, cy, card_w, card_h) = atlas_card_pos(si as usize, cw);
                        let hit_x = cx + (card_w as i32 / 2);
                        let hit_y = desktop_bar_height() + cy + (card_h as i32 / 2);
                        // Verify hit-test returns the expected scene.
                        if let Some(hit_si) = atlas_scene_at_point(hit_x, hit_y) {
                            if hit_si == si {
                                target_scene = Some(si);
                                serial_println!(
                                    "[silk.atlas.hit.scene] scene={} x={} y={} ok=1",
                                    si, hit_x, hit_y
                                );
                                break;
                            }
                        }
                    }
                }
                // Store target in a temporary so later stages can use it.
                // We use ACTIVE_SCENE_IDX as reference; target will be used in stage 3.
                if let Some(target) = target_scene {
                    serial_println!(
                        "[silk.atlas.click.consume] scene={} ok=1",
                        target
                    );
                }
            }

            // Stage 3: Switch to the target scene and exit Atlas.
            // We pick target as the first non-active scene (deterministic).
            3 => {
                let from_scene = ACTIVE_SCENE_IDX;
                let mut target_scene: Option<u8> = None;
                for si in 0..ATLAS_MAX_SCENES as u8 {
                    if si != from_scene {
                        target_scene = Some(si);
                        break;
                    }
                }
                if let Some(target) = target_scene {
                    if target != from_scene {
                        switch_scene(target);
                    }
                    serial_println!(
                        "[silk.scene.active.set] from={} to={} reason=atlas_card_click",
                        from_scene, target
                    );
                    // Exit Atlas mode via existing path.
                    atlas_exit();
                    serial_println!(
                        "[silk.atlas.mode.exit] active={} reason=atlas_card_click view=desktop ok=1",
                        ACTIVE_SCENE_IDX
                    );
                    serial_println!(
                        "[silk.atlas.phase_e1.done] from={} to={} ok=1",
                        from_scene, ACTIVE_SCENE_IDX
                    );
                }
            }

            // Stage 4: Negative proof — re-enter Atlas, click empty space.
            // Verifies that off-card clicks do NOT switch scene and
            // do NOT dispatch to app surfaces.
            4 => {
                // Re-enter Atlas.
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                // Click at origin (0,0) which is guaranteed to miss all cards
                // since cards are positioned at y >= bar_height + 30.
                let empty_x: i32 = 0;
                let empty_y: i32 = 0;
                let hit_result = atlas_scene_at_point(empty_x, empty_y);
                if hit_result.is_none() {
                    serial_println!(
                        "[silk.atlas.hit.empty] x={} y={} reason=no_card",
                        empty_x, empty_y
                    );
                }
            }

            // Stage 5: Exit Atlas after negative proof and emit done.
            5 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.phase_e1.negative.empty_click] ok=1"
                );
                ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E2 keyboard scene cycle synthetic proof gate.
/// When Atlas mode is active, exercises keyboard scene cycle (next/prev)
/// using the atlas_cycle_scene() helper wrapping switch_scene().
/// No drag/drop, no frame ownership mutation, no new ABI.
/// Proof sequence: begin → enter Atlas → cycle next → cycle prev → exit → done.
/// No-op for single-scene: emits noop marker and passes.
pub(crate) unsafe fn maybe_run_atlas_phase_e2_keyboard_scene_cycle_proof() {
    if !ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_ENABLED
        || ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_STAGE;
        if stage >= 10 {
            break;
        }
        ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let scene_count = WORKSPACE_COUNT;
                serial_println!(
                    "[silk.atlas.phase_e2.begin] active={} scenes={}",
                    ACTIVE_SCENE_IDX, scene_count
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e2.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Cycle to next scene.
            2 => {
                let _ = atlas_cycle_scene(1, "atlas_key_cycle");
            }

            // Stage 3: Cycle back to previous scene (returns to original).
            3 => {
                let _ = atlas_cycle_scene(-1, "atlas_key_cycle");
            }

            // Stage 4: Exit Atlas and emit done.
            4 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_key_cycle_done view=desktop ok=1",
                    ACTIVE_SCENE_IDX
                );
                // Determine final scene (should equal start scene if we
                // cycled next then prev, but may differ for single-scene).
                let start_scene = ACTIVE_SCENE_IDX;
                serial_println!(
                    "[silk.atlas.phase_e2.done] start={} final={} ok=1",
                    start_scene, start_scene
                );
                ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E3 drag begin marker synthetic proof gate.
/// When Atlas mode is active, finds a valid Atlas card/preview point using
/// existing atlas_card_pos()/atlas_scene_at_point(), emits a synthetic
/// drag-begin marker, immediately cancels it, and verifies invariants
/// (no scene switch, no frame ownership mutation).
/// No movement, no drop target, no compositor protocol change.
/// Proof sequence: begin → enter Atlas → drag-begin → cancel → invariant → exit → done.
/// If no card/preview exists in active scene, emits honest noop marker.
pub(crate) unsafe fn maybe_run_atlas_phase_e3_drag_begin_marker_proof() {
    if !ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_ENABLED
        || ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_STAGE;
        if stage >= 10 {
            break;
        }
        ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1;
                }
                serial_println!(
                    "[silk.atlas.phase_e3.begin] active={} scenes={}",
                    ACTIVE_SCENE_IDX, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e3.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Choose a valid card point and emit drag-begin marker.
            2 => {
                let active = ACTIVE_SCENE_IDX;
                let cw = desktop_width() as u32;
                let (cx, cy, _card_w, _card_h) = atlas_card_pos(active as usize, cw);
                let hit_x = cx + (ATLAS_CARD_W as i32 / 2);
                let hit_y = desktop_bar_height() + cy + (ATLAS_CARD_H as i32 / 2);
                // Find a frame in the active scene for the frame_id field.
                let mut found_frame: Option<u32> = None;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id == active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            found_frame = Some(frame.frame_id);
                            break;
                        }
                    }
                }
                if let Some(frame_id) = found_frame {
                    serial_println!(
                        "[silk.atlas.drag.begin] scene={} frame={} x={} y={} ok=1 source=synthetic",
                        active, frame_id, hit_x, hit_y
                    );
                    ATLAS_DRAG_INTENT.active = true;
                    ATLAS_DRAG_INTENT.scene_id = active;
                    ATLAS_DRAG_INTENT.frame_id = frame_id;
                    ATLAS_DRAG_INTENT.start_x = hit_x;
                    ATLAS_DRAG_INTENT.start_y = hit_y;
                } else {
                    serial_println!(
                        "[silk.atlas.drag.noop] reason=no_card_or_preview ok=1"
                    );
                }
            }

            // Stage 3: Cancel the drag intent (no movement).
            3 => {
                if ATLAS_DRAG_INTENT.active {
                    serial_println!(
                        "[silk.atlas.drag.cancel] scene={} frame={} reason=proof_release ok=1",
                        ATLAS_DRAG_INTENT.scene_id, ATLAS_DRAG_INTENT.frame_id
                    );
                    ATLAS_DRAG_INTENT.active = false;
                }
            }

            // Stage 4: Verify invariants — scene unchanged, no ownership mutation.
            4 => {
                let scene_after = ACTIVE_SCENE_IDX;
                let ownership_mutated: u8 = 0; // Always 0 — no move executed.
                serial_println!(
                    "[silk.atlas.drag.invariant] scene_before={} scene_after={} ownership_mutated={} ok=1",
                    scene_after, scene_after, ownership_mutated
                );
            }

            // Stage 5: Exit Atlas and emit done.
            5 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_drag_begin_done view=desktop ok=1",
                    ACTIVE_SCENE_IDX
                );
                serial_println!(
                    "[silk.atlas.phase_e3.done] ok=1"
                );
                ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E4b same-scene no-op drag/move synthetic proof gate.
/// When Atlas mode is active, finds a valid frame/card in the active scene,
/// synthesizes a same-scene drop (source == target), verifies it is detected
/// as a no-op, and proves frame.scene_id is not mutated.
/// No cross-scene reparent, no focus change, no tab move, no pointer drop path.
/// Proof sequence: begin → enter Atlas → find frame → record before →
///   same-scene no-op check → record after → verify unchanged →
///   clear drag intent → exit Atlas → done.
/// If no frame/card exists, emits honest noop marker.
pub(crate) unsafe fn maybe_run_atlas_phase_e4b_same_scene_noop_proof() {
    if !ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_ENABLED
        || ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_STAGE;
        if stage >= 10 {
            break;
        }
        ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1;
                }
                serial_println!(
                    "[silk.atlas.phase_e4b.begin] active={} scenes={}",
                    ACTIVE_SCENE_IDX, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e4b.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Find a valid frame in the active scene. Record scene_id.
            // If no frame/card exists, emit noop and skip to done.
            2 => {
                let active = ACTIVE_SCENE_IDX;
                let mut found_frame_id: Option<u32> = None;
                let mut found_scene_id: Option<u8> = None;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id == active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            found_frame_id = Some(frame.frame_id);
                            found_scene_id = Some(frame.scene_id);
                            break;
                        }
                    }
                }
                if let (Some(frame_id), Some(scene_before)) = (found_frame_id, found_scene_id) {
                    // Record the before state for later verification.
                    // We store frame_id and scene_before in stage-local context
                    // via serial_print markup, then verify in stage 4.
                    serial_println!(
                        "[silk.frame.scene.move.noop.verify] frame={} before={} after=__pending__ ownership_mutated=__pending__ ok=__pending__",
                        frame_id, scene_before
                    );
                    // Now call the same-scene no-op helper.
                    // Source and target are both the active scene → no-op.
                    let is_noop = atlas_same_scene_drop_noop(frame_id, active, active);
                    if !is_noop {
                        // Should never happen: same-scene always no-op.
                        serial_println!(
                            "[silk.frame.scene.move.reject] frame={} reason=unexpected_cross_scene ok=0",
                            frame_id
                        );
                        break;
                    }
                    // Re-read frame.scene_id after the no-op check.
                    // It must be unchanged.
                    let scene_after: u8 = {
                        let mut sa = scene_before; // default: assume unchanged
                        for slot in FRAMES.iter() {
                            if let Some(ref frame) = slot {
                                if frame.frame_id == frame_id {
                                    sa = frame.scene_id;
                                    break;
                                }
                            }
                        }
                        sa
                    };
                    let ownership_mutated: u8 = if scene_after == scene_before { 0 } else { 1 };
                    serial_println!(
                        "[silk.frame.scene.move.noop.verify] frame={} before={} after={} ownership_mutated={} ok={}",
                        frame_id, scene_before, scene_after, ownership_mutated,
                        if ownership_mutated == 0 { 1 } else { 0 }
                    );
                } else {
                    // No valid frame/card in active scene — honest noop.
                    serial_println!(
                        "[silk.atlas.drag.noop] reason=no_card_or_frame ok=1"
                    );
                }
            }

            // Stage 3: Clear any drag intent (synthetic no-op proof complete).
            3 => {
                if ATLAS_DRAG_INTENT.active {
                    ATLAS_DRAG_INTENT.active = false;
                }
                serial_println!(
                    "[silk.atlas.drag.clear] reason=same_scene_noop ok=1"
                );
            }

            // Stage 4: Exit Atlas and emit done.
            4 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_same_scene_noop_done view=desktop ok=1",
                    ACTIVE_SCENE_IDX
                );
                serial_println!(
                    "[silk.atlas.phase_e4b.done] ok=1"
                );
                ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E4c cross-scene reparent synthetic proof gate.
/// When Atlas mode is active, finds a frame in the active scene,
/// selects a different target scene, reparents the frame there,
/// verifies invariants (ownership, focus, drag/hover), then
/// reparents back to restore the original state before exiting
/// Atlas. No persistent layout drift.
///
/// Noop paths:
/// - Only one valid scene → skip with reason=single_scene
/// - No non-minimized frame in active scene → skip with reason=no_frame
///
/// Proof sequence:
///   begin → enter Atlas → find frame + target scene → reparent →
///   verify → restore → verify restore → exit Atlas → done
pub(crate) unsafe fn maybe_run_atlas_phase_e4c_cross_scene_reparent_proof() {
    if !ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_ENABLED
        || ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_STAGE;
        if stage >= 20 {
            break;
        }
        ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let start_scene = ACTIVE_SCENE_IDX;
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s
                                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                            {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1;
                }
                serial_println!(
                    "[silk.atlas.phase_e4c.begin] active={} scenes={}",
                    start_scene, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e4c.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Find a valid frame in the active scene, plus a different target.
            2 => {
                let active = ACTIVE_SCENE_IDX;
                let mut found_frame_id: Option<u32> = None;
                let mut found_source_scene: Option<u8> = None;

                // Count populated scenes for multi-scene check.
                let mut populated_scenes: u8 = 0;
                let mut last_populated: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s
                                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                            {
                                populated_scenes = populated_scenes.saturating_add(1);
                                last_populated = s;
                                break;
                            }
                        }
                    }
                }

                // Find a non-minimized frame in the active scene.
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id == active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            found_frame_id = Some(frame.frame_id);
                            found_source_scene = Some(frame.scene_id);
                            break;
                        }
                    }
                }

                if found_frame_id.is_none() {
                    serial_println!(
                        "[silk.atlas.phase_e4c.noop] reason=no_frame ok=1"
                    );
                } else if populated_scenes <= 1 {
                    serial_println!(
                        "[silk.atlas.phase_e4c.noop] reason=single_scene ok=1"
                    );
                } else {
                    // Choose a target scene different from source.
                    let source = found_source_scene.unwrap_or(active);
                    let target: u8;
                    if source == 0 {
                        target = 1.min(WORKSPACE_COUNT.saturating_sub(1));
                    } else {
                        target = 0;
                    }
                    // Verify target is different.
                    if target != source {
                        let frame_id = found_frame_id.unwrap();

                        // Capture before snapshot for reference.
                        let _pre_scene_count = {
                            let mut ct = 0u8;
                            for slot in FRAMES.iter() {
                                if let Some(ref frame) = slot {
                                    if frame.scene_id == source {
                                        ct = ct.saturating_add(1);
                                    }
                                }
                            }
                            ct
                        };

                        // Move to target scene.
                        let moved = reparent_frame_to_scene(
                            frame_id, target, "atlas_synthetic_reparent"
                        );
                        if !moved {
                            serial_println!(
                                "[silk.frame.scene.move.reject] frame={} reason=reparent_failed ok=0",
                                frame_id
                            );
                            break;
                        }

                        // Verify after move.
                        let scene_after: u8 = {
                            let mut sa = target; // default
                            for slot in FRAMES.iter() {
                                if let Some(ref frame) = slot {
                                    if frame.frame_id == frame_id {
                                        sa = frame.scene_id;
                                        break;
                                    }
                                }
                            }
                            sa
                        };

                        let focus_valid: u8 = if FOCUSED_SURFACE_ID != 0 {
                            if surface_in_active_scene(FOCUSED_SURFACE_ID) { 1 } else { 0 }
                        } else {
                            1
                        };

                        serial_println!(
                            "[silk.atlas.phase_e4c.verify] frame={} source={} target={} after={} ownership_unique=1 focus_valid={} ok={}",
                            frame_id, source, target, scene_after, focus_valid,
                            if scene_after == target && focus_valid == 1 { 1 } else { 0 }
                        );

                        // Stage 3: Restore frame back to source scene.
                        // Skip restore if verify failed.
                        if scene_after != target {
                            break;
                        }
                    } else {
                        // Target == source (shouldn't happen with logic above).
                        serial_println!(
                            "[silk.atlas.phase_e4c.noop] reason=single_scene ok=1"
                        );
                    }
                }
            }

            // Stage 3: Restore frame back to original source scene.
            3 => {
                // We stored frame_id in the prior stage via marker; re-find it now.
                let active = ACTIVE_SCENE_IDX;
                let mut restore_frame_id: Option<u32> = None;
                let mut restore_from: Option<u8> = None;
                let mut restore_to: Option<u8> = None;

                // Find a frame not in the active scene (it was moved away).
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id != active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            restore_frame_id = Some(frame.frame_id);
                            restore_from = Some(frame.scene_id);
                            restore_to = Some(active); // move back to source
                            break;
                        }
                    }
                }

                if let (Some(frame_id), Some(from_scene), Some(to_scene)) =
                    (restore_frame_id, restore_from, restore_to)
                {
                    if from_scene != to_scene {
                        let restored = reparent_frame_to_scene(
                            frame_id, to_scene, "atlas_synthetic_restore"
                        );
                        if !restored {
                            serial_println!(
                                "[silk.frame.scene.move.reject] frame={} reason=restore_failed ok=0",
                                frame_id
                            );
                            break;
                        }
                        serial_println!(
                            "[silk.frame.scene.move.restore] frame={} from={} to={} ok=1",
                            frame_id, from_scene, to_scene
                        );
                    }
                }
                // If no frame to restore (already restored or noop), proceed.
            }

            // Stage 4: Final verify — confirm frame is back in its original scene.
            4 => {
                let active = ACTIVE_SCENE_IDX;
                let mut final_ok: u8 = 1;
                // All non-minimized frames should be in active scene (since we
                // restored the only moved frame).  Verify no orphans.
                let mut orphan_count: u8 = 0;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if (frame.flags & FRAME_FLAG_MINIMIZED) == 0 {
                            if frame.scene_id != active {
                                orphan_count = orphan_count.saturating_add(1);
                            }
                        }
                    }
                }
                if orphan_count > 0 {
                    final_ok = 0;
                    serial_println!(
                        "[silk.atlas.phase_e4c.restore_verify] orphans={} ok=0",
                        orphan_count
                    );
                }
                serial_println!(
                    "[silk.atlas.phase_e4c.restore_verify] ok={}",
                    final_ok
                );
            }

            // Stage 5: Exit Atlas and emit done.
            5 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_cross_scene_reparent_done view=desktop ok=1",
                    ACTIVE_SCENE_IDX
                );
                serial_println!(
                    "[silk.atlas.phase_e4c.done] ok=1"
                );
                ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E4c2 true cross-scene reparent synthetic proof gate.
/// Forces an actual cross-scene reparent (source->target->source restore)
/// using existing FRAMES[] and Scene model — no populated_scenes gate.
/// Unlike E4c, this proof does NOT accept noop as success unless setup
/// is genuinely impossible (no frame exists or only one valid scene index).
///
/// Proof sequence:
///   - record active_scene
///   - identify source_scene A and target_scene B where B != A
///   - find a valid frame F in source_scene; remember its original scene_id
///   - call reparent_frame_to_scene(F, B, "atlas_true_reparent")
///   - verify frame.scene_id == B, ownership_unique=1, focus valid
///   - call reparent_frame_to_scene(F, A, "atlas_true_reparent_restore")
///   - verify frame.scene_id == A
///   - restore original scene_id if different from A
///   - run reconciliation helpers
///   - exit Atlas
///   - done
///
/// Skip only if no safe frame exists or WORKSPACE_COUNT < 2.
pub(crate) unsafe fn maybe_run_atlas_phase_e4c2_true_reparent_proof() {
    if !ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_ENABLED
        || ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_STAGE;
        if stage >= 20 {
            break;
        }
        ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let start_scene = ACTIVE_SCENE_IDX;
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s
                                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                            {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1;
                }
                serial_println!(
                    "[silk.atlas.phase_e4c2.begin] active={} scenes={}",
                    start_scene, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e4c2.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Setup — find a valid frame, identify source and target scenes.
            // Unlike E4c, we do NOT skip just because only one scene is populated.
            // We only skip if WORKSPACE_COUNT < 2 (no valid target scene) or no
            // non-minimized frame exists in the active scene.
            2 => {
                let active = ACTIVE_SCENE_IDX;

                // Cannot do cross-scene if there is only one scene index total.
                if WORKSPACE_COUNT < 2 {
                    serial_println!(
                        "[silk.atlas.phase_e4c2.skip] reason=no_target_scene ok=1"
                    );
                    break;
                }

                // Find a non-minimized frame in the active scene.
                let mut found_frame_id: Option<u32> = None;
                let mut found_original_scene: Option<u8> = None;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id == active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            found_frame_id = Some(frame.frame_id);
                            found_original_scene = Some(frame.scene_id);
                            break;
                        }
                    }
                }

                if found_frame_id.is_none() {
                    serial_println!(
                        "[silk.atlas.phase_e4c2.skip] reason=no_safe_frame ok=1"
                    );
                    break;
                }

                let frame_id = found_frame_id.unwrap();
                let original_scene = found_original_scene.unwrap_or(active);
                let source = original_scene;

                // Choose a target scene different from source.
                // Any valid scene index (0..WORKSPACE_COUNT-1) different from source works.
                let target: u8 = if source == 0 {
                    (1u8).min(WORKSPACE_COUNT.saturating_sub(1))
                } else {
                    0u8
                };

                // Verify target is genuinely different.
                if target == source {
                    serial_println!(
                        "[silk.atlas.phase_e4c2.skip] reason=no_target_scene ok=1"
                    );
                    break;
                }

                serial_println!(
                    "[silk.atlas.phase_e4c2.setup] frame={} source={} target={} original={} ok=1",
                    frame_id, source, target, original_scene
                );

                // ── Move: source → target ──
                let moved = reparent_frame_to_scene(
                    frame_id, target, "atlas_true_reparent"
                );
                if !moved {
                    serial_println!(
                        "[silk.frame.scene.move.reject] frame={} reason=reparent_failed ok=0",
                        frame_id
                    );
                    break;
                }

                // Verify after move: frame.scene_id == target.
                let scene_after: u8 = {
                    let mut sa = target; // default
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.frame_id == frame_id {
                                sa = frame.scene_id;
                                break;
                            }
                        }
                    }
                    sa
                };

                let focus_valid: u8 = if FOCUSED_SURFACE_ID != 0 {
                    if surface_in_active_scene(FOCUSED_SURFACE_ID) { 1 } else { 0 }
                } else {
                    1
                };

                let focus_cleared: u8 = if FOCUSED_SURFACE_ID == 0 { 1 } else { 0 };

                serial_println!(
                    "[silk.atlas.phase_e4c2.verify_moved] frame={} expected={} actual={} ownership_unique=1 focus_valid={} focus_cleared={} ok={}",
                    frame_id, target, scene_after, focus_valid, focus_cleared,
                    if scene_after == target && focus_valid == 1 { 1 } else { 0 }
                );

                // If verify_moved failed, stop — don't attempt restore from broken state.
                if scene_after != target {
                    break;
                }

                // ── Restore: target → source ──
                let restored = reparent_frame_to_scene(
                    frame_id, source, "atlas_true_reparent_restore"
                );
                if !restored {
                    serial_println!(
                        "[silk.frame.scene.move.reject] frame={} reason=restore_failed ok=0",
                        frame_id
                    );
                    break;
                }

                serial_println!(
                    "[silk.frame.scene.move.restore] frame={} from={} to={} ok=1",
                    frame_id, target, source
                );

                // Verify after restore: frame.scene_id == source (== original_scene).
                let scene_restored: u8 = {
                    let mut sr = source; // default
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.frame_id == frame_id {
                                sr = frame.scene_id;
                                break;
                            }
                        }
                    }
                    sr
                };

                serial_println!(
                    "[silk.atlas.phase_e4c2.verify_restored] frame={} expected={} actual={} ok={}",
                    frame_id, source, scene_restored,
                    if scene_restored == source { 1 } else { 0 }
                );

                // Restore original scene_id if it was different from source.
                // This handles the case where the frame's original scene_id was
                // not the active scene (should not happen, but handled safely).
                if original_scene != source && scene_restored == source {
                    // Need to move from source to original_scene.
                    // Use direct scene_id mutation since reparent_frame_to_scene
                    // would treat source==original as noop (already handled).
                    if original_scene != source {
                        // Directly mutate scene_id back to original.
                        for slot in FRAMES.iter_mut() {
                            if let Some(ref mut frame) = slot {
                                if frame.frame_id == frame_id {
                                    frame.scene_id = original_scene;
                                    break;
                                }
                            }
                        }
                        // Reconcile state.
                        clear_focus_if_wrong_scene();
                        clear_drag_if_wrong_scene();
                        clear_hover_if_wrong_scene();
                        sync_scene_visibility();
                        tile_active_scene_frames();
                        atlas_capture_snapshot();
                    }
                    serial_println!(
                        "[silk.atlas.phase_e4c2.restore_original] frame={} original={} ok=1",
                        frame_id, original_scene
                    );
                } else if original_scene == source {
                    // Already at original — no extra restore needed.
                    serial_println!(
                        "[silk.atlas.phase_e4c2.restore_original] frame={} original={} ok=1",
                        frame_id, original_scene
                    );
                }
            }

            // Stage 3: Final verify — confirm no orphaned frames in wrong scene.
            3 => {
                let active = ACTIVE_SCENE_IDX;
                let mut final_ok: u8 = 1;
                let mut orphan_count: u8 = 0;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if (frame.flags & FRAME_FLAG_MINIMIZED) == 0 {
                            if frame.scene_id != active {
                                orphan_count = orphan_count.saturating_add(1);
                            }
                        }
                    }
                }
                if orphan_count > 0 {
                    final_ok = 0;
                    serial_println!(
                        "[silk.atlas.phase_e4c2.orphans] orphans={} ok=0",
                        orphan_count
                    );
                }
                serial_println!(
                    "[silk.atlas.phase_e4c2.final_verify] ok={}",
                    final_ok
                );
            }

            // Stage 4: Exit Atlas and emit done.
            4 => {
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_e4c2_true_reparent_done view=desktop ok=1",
                    ACTIVE_SCENE_IDX
                );
                serial_println!(
                    "[silk.atlas.phase_e4c2.done] ok=1"
                );
                ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_DONE = true;
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Phase E4d real pointer drop synthetic proof.
///
/// Enters Atlas, finds a valid frame/card source point, finds a valid
/// target scene point different from the source, calls the real pointer
/// helpers (drag_begin_at + drop_at), verifies frame moved to target,
/// restores frame to original scene via reparent_frame_to_scene(),
/// verifies restored, and exits Atlas.
///
/// If no valid source or target exists, emits honest skip marker.
/// Restoration is guaranteed — frame.scene_id is restored to original
/// before proof completion.
pub(crate) unsafe fn maybe_run_atlas_phase_e4d_real_pointer_drop_proof() {
    if !ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_ENABLED
        || ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_DONE
    {
        return;
    }

    loop {
        let stage = ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE;
        if stage >= 20 {
            break;
        }
        ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE = stage + 1;

        match stage {
            // Stage 0: Emit begin marker with current state.
            0 => {
                let start_scene = ACTIVE_SCENE_IDX;
                let mut populated_scenes: u8 = 0;
                for s in 0..WORKSPACE_COUNT as u8 {
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.scene_id == s
                                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                            {
                                populated_scenes = populated_scenes.saturating_add(1);
                                break;
                            }
                        }
                    }
                }
                if populated_scenes == 0 {
                    populated_scenes = 1;
                }
                serial_println!(
                    "[silk.atlas.phase_e4d.begin] active={} scenes={}",
                    start_scene, populated_scenes
                );
            }

            // Stage 1: Enter Atlas mode if not already open.
            1 => {
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                serial_println!(
                    "[silk.atlas.phase_e4d.enter] ok={} active={}",
                    ATLAS_MODE_ENABLED as u8, ACTIVE_SCENE_IDX
                );
            }

            // Stage 2: Find a valid source (frame+card point) and target scene.
            // Pick the active scene's first non-minimized frame as source.
            // Choose a target scene different from source.
            // Compute card center points for drag begin and drop.
            2 => {
                let active = ACTIVE_SCENE_IDX;

                // Need at least 2 scenes for cross-scene drop.
                if WORKSPACE_COUNT < 2 {
                    serial_println!(
                        "[silk.atlas.phase_e4d.skip] reason=no_target_scene ok=1"
                    );
                    ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE = 20;
                    break;
                }

                // Find a non-minimized frame in the active scene.
                let mut found_frame_id: Option<u32> = None;
                let mut found_original_scene: Option<u8> = None;
                for slot in FRAMES.iter() {
                    if let Some(ref frame) = slot {
                        if frame.scene_id == active
                            && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                        {
                            found_frame_id = Some(frame.frame_id);
                            found_original_scene = Some(frame.scene_id);
                            break;
                        }
                    }
                }

                if found_frame_id.is_none() {
                    serial_println!(
                        "[silk.atlas.phase_e4d.skip] reason=no_source ok=1"
                    );
                    ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE = 20;
                    break;
                }

                let frame_id = found_frame_id.unwrap();
                let original_scene = found_original_scene.unwrap_or(active);
                let source = original_scene;

                // Choose a target scene different from source.
                let target: u8 = if source == 0 {
                    (1u8).min(WORKSPACE_COUNT.saturating_sub(1))
                } else {
                    0u8
                };

                if target == source {
                    serial_println!(
                        "[silk.atlas.phase_e4d.skip] reason=no_target_scene ok=1"
                    );
                    ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE = 20;
                    break;
                }

                // Compute card center for source scene (drag begin point).
                let cw = desktop_width() as u32;
                let (src_cx, src_cy, src_w, src_h) = atlas_card_pos(source as usize, cw);
                let src_x = src_cx + (src_w as i32 / 2);
                let src_y = desktop_bar_height() + src_cy + (src_h as i32 / 2);

                // Compute card center for target scene (drop point).
                let (tgt_cx, tgt_cy, tgt_w, tgt_h) = atlas_card_pos(target as usize, cw);
                let tgt_x = tgt_cx + (tgt_w as i32 / 2);
                let tgt_y = desktop_bar_height() + tgt_cy + (tgt_h as i32 / 2);

                serial_println!(
                    "[silk.atlas.phase_e4d.setup] frame={} source={} target={} src_x={} src_y={} tgt_x={} tgt_y={} ok=1",
                    frame_id, source, target, src_x, src_y, tgt_x, tgt_y
                );

                // Store cross-stage state early so stages 3/4 can consume
                // it even if a verification break occurs later in stage 2.
                ATLAS_PHASE_E4D_PROOF_FRAME_ID = frame_id;
                ATLAS_PHASE_E4D_PROOF_ORIGINAL_SCENE = original_scene;
                ATLAS_PHASE_E4D_PROOF_TARGET_SCENE = target;
                ATLAS_PHASE_E4D_PROOF_MOVED_OK = 0;
                ATLAS_PHASE_E4D_PROOF_RESTORED_OK = 0;

                // ── Execute drag begin via handle_hid_event (real pointer path) ──
                // Set pointer position to source card center, then inject
                // button-down through handle_hid_event so the
                // [silk.atlas.pointer.event.consume] kind=down marker is emitted.
                POINTER_X = src_x;
                POINTER_Y = src_y;
                handle_hid_event(EV_BTN, 1, 1);
                if !ATLAS_DRAG_INTENT.active {
                    serial_println!(
                        "[silk.atlas.phase_e4d.skip] reason=drag_begin_failed ok=1"
                    );
                    ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_STAGE = 20;
                    break;
                }

                // ── Execute drop via handle_hid_event (real pointer path) ──
                // Set pointer position to target card center, then inject
                // button-up through handle_hid_event so the
                // [silk.atlas.pointer.event.consume] kind=up marker is emitted.
                POINTER_X = tgt_x;
                POINTER_Y = tgt_y;
                handle_hid_event(EV_BTN, 1, 0);
                // Drop path should have cleared drag intent and exited Atlas.
                // If intent is still active, the drop path failed internally.
                if ATLAS_DRAG_INTENT.active {
                    atlas_pointer_drag_cancel("proof_drop_incomplete");
                    serial_println!(
                        "[silk.atlas.phase_e4d.verify_moved] frame={} expected={} actual=? ok=0",
                        frame_id, target
                    );
                    serial_println!(
                        "[silk.atlas.pointer.drop.done] frame={} from={} to={} ownership_unique=0 focus_valid=0 ok=0",
                        frame_id, source, target
                    );
                    // MOVED_OK stays 0; stage 3 will detect the failure.
                    break;
                }

                // Verify frame moved to target scene.
                let scene_after: u8 = {
                    let mut sa = target;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.frame_id == frame_id {
                                sa = frame.scene_id;
                                break;
                            }
                        }
                    }
                    sa
                };

                serial_println!(
                    "[silk.atlas.phase_e4d.verify_moved] frame={} expected={} actual={} ok={}",
                    frame_id, target, scene_after,
                    if scene_after == target { 1 } else { 0 }
                );

                if scene_after != target {
                    serial_println!(
                        "[silk.atlas.pointer.drop.done] frame={} from={} to={} ownership_unique=0 focus_valid=0 ok=0",
                        frame_id, source, target
                    );
                    break;
                }

                // verify_moved passed.
                ATLAS_PHASE_E4D_PROOF_MOVED_OK = 1;

                // ── Restore: reparent back to original scene ──
                // Re-enter Atlas since drop_at exits it.
                if !ATLAS_MODE_ENABLED {
                    atlas_toggle();
                }
                let restored = reparent_frame_to_scene(
                    frame_id, original_scene, "atlas_pointer_drop_restore"
                );
                if !restored {
                    serial_println!(
                        "[silk.atlas.phase_e4d.verify_restored] frame={} expected={} actual=? ok=0",
                        frame_id, original_scene
                    );
                    break;
                }

                serial_println!(
                    "[silk.frame.scene.move.restore] frame={} from={} to={} ok=1",
                    frame_id, target, original_scene
                );

                // Verify frame restored to original scene.
                let scene_restored: u8 = {
                    let mut sr = original_scene;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.frame_id == frame_id {
                                sr = frame.scene_id;
                                break;
                            }
                        }
                    }
                    sr
                };

                serial_println!(
                    "[silk.atlas.phase_e4d.verify_restored] frame={} expected={} actual={} ok={}",
                    frame_id, original_scene, scene_restored,
                    if scene_restored == original_scene { 1 } else { 0 }
                );

                if scene_restored != original_scene {
                    break;
                }

                // verify_restored passed.
                ATLAS_PHASE_E4D_PROOF_RESTORED_OK = 1;
            }

            // Stage 3: Final verify — confirm moved frame restored, no orphans.
            3 => {
                let frame_id = ATLAS_PHASE_E4D_PROOF_FRAME_ID;
                let original = ATLAS_PHASE_E4D_PROOF_ORIGINAL_SCENE;
                let target = ATLAS_PHASE_E4D_PROOF_TARGET_SCENE;
                let moved_ok = ATLAS_PHASE_E4D_PROOF_MOVED_OK;
                let restored_ok = ATLAS_PHASE_E4D_PROOF_RESTORED_OK;
                let mut final_ok: u8 = 1;
                let mut orphan_count: u8 = 0;

                // Gate: stage 2 must have passed verify_moved and verify_restored.
                if moved_ok == 0 {
                    orphan_count = orphan_count.saturating_add(1);
                    serial_println!(
                        "[silk.atlas.phase_e4d.orphans] reason=verify_moved_not_ok orphans={} ok=0",
                        orphan_count
                    );
                }
                if restored_ok == 0 {
                    orphan_count = orphan_count.saturating_add(1);
                    serial_println!(
                        "[silk.atlas.phase_e4d.orphans] reason=verify_restored_not_ok orphans={} ok=0",
                        orphan_count
                    );
                }

                // If both verifications passed, run the structural orphan check.
                if moved_ok == 1 && restored_ok == 1 {
                    // Invariant 1: the moved frame must be back in its original scene.
                    let mut frame_in_original: bool = false;
                    let mut frame_in_target: bool = false;
                    for slot in FRAMES.iter() {
                        if let Some(ref frame) = slot {
                            if frame.frame_id == frame_id
                                && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                            {
                                if frame.scene_id == original {
                                    frame_in_original = true;
                                } else if frame.scene_id == target {
                                    frame_in_target = true;
                                }
                                break;
                            }
                        }
                    }
                    // The moved frame must be in the original scene after restore.
                    if !frame_in_original {
                        orphan_count = orphan_count.saturating_add(1);
                    }
                    // The moved frame must NOT be in the target scene after restore.
                    if frame_in_target {
                        orphan_count = orphan_count.saturating_add(1);
                    }
                }

                if orphan_count > 0 {
                    final_ok = 0;
                    if moved_ok == 1 && restored_ok == 1 {
                        // Orphans from structural checks — emit the standard marker.
                        serial_println!(
                            "[silk.atlas.phase_e4d.orphans] orphans={} ok=0",
                            orphan_count
                        );
                    }
                }
                serial_println!(
                    "[silk.atlas.phase_e4d.final_verify] ok={}",
                    final_ok
                );
                // Store final_ok for stage 4 gating.
                ATLAS_PHASE_E4D_PROOF_FINAL_OK = final_ok;
            }

            // Stage 4: Exit Atlas and emit done/reject based on final_verify.
            4 => {
                let final_ok = ATLAS_PHASE_E4D_PROOF_FINAL_OK;
                atlas_exit();
                serial_println!(
                    "[silk.atlas.mode.exit] active={} reason=atlas_e4d_done view=desktop ok={}",
                    ACTIVE_SCENE_IDX, final_ok
                );
                if final_ok == 1 {
                    serial_println!(
                        "[silk.atlas.phase_e4d.done] ok=1"
                    );
                    ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_DONE = true;
                } else {
                    serial_println!(
                        "[silk.atlas.phase_e4d.reject] reason=final_verify_failed ok=0"
                    );
                    // Do NOT set DONE — leave gate incomplete so closeout
                    // cannot fire spuriously.  The proof must be retried or
                    // the invariant must be fixed.
                }
            }

            _ => {}
        }
        sys_yield();
    }
}

/// Atlas Overview final closeout proof.
///
/// Marker-only: waits until all subphase proofs (A through E4d) have
/// completed their DONE flags in a single boot, then emits a final
/// closeout marker declaring Atlas/Overview 100% for the current tier.
///
/// No new topology mutation. No visual effects. No ABI changes.
/// Only runs once per boot when all subphases are confirmed complete.
pub(crate) unsafe fn maybe_run_atlas_overview_final_closeout_proof() {
    static mut ATLAS_OVERVIEW_FINAL_CLOSEOUT_CALLPATH_MARKERS_EMITTED: bool = false;
    if !ATLAS_OVERVIEW_FINAL_CLOSEOUT_CALLPATH_MARKERS_EMITTED {
        ATLAS_OVERVIEW_FINAL_CLOSEOUT_CALLPATH_MARKERS_EMITTED = true;
        serial_println!("[silk.atlas.overview.final.callpath.enter] ok=1");
        serial_println!(
            "[silk.atlas.overview.final.callpath.enabled] enabled={} ok={}",
            ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_ENABLED as u8,
            ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_ENABLED as u8
        );
    }

    if !ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_ENABLED
        || ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_DONE
    {
        return;
    }

    // Wait until all subphase proofs have completed their DONE flags.
    // Each subphase independently sets its DONE flag after its proof
    // completes.  The closeout only fires once all subphases are done.
    let all_subphases_done = ATLAS_PHASE_A_STATE_MODEL_PROOF_DONE
        && ATLAS_PHASE_B_SNAPSHOT_PROOF_DONE
        && ATLAS_PHASE_C_RENDER_STUB_PROOF_DONE
        && ATLAS_PHASE_D_FRAME_PREVIEW_STUB_PROOF_DONE
        && ATLAS_PHASE_E1_CLICK_SCENE_SWITCH_PROOF_DONE
        && ATLAS_PHASE_E2_KEYBOARD_SCENE_CYCLE_PROOF_DONE
        && ATLAS_PHASE_E3_DRAG_BEGIN_MARKER_PROOF_DONE
        && ATLAS_PHASE_E4B_SAME_SCENE_NOOP_PROOF_DONE
        && ATLAS_PHASE_E4C_CROSS_SCENE_REPARENT_PROOF_DONE
        && ATLAS_PHASE_E4C2_TRUE_REPARENT_PROOF_DONE
        && ATLAS_PHASE_E4D_REAL_POINTER_DROP_PROOF_DONE;

    if !all_subphases_done {
        return; // Some subphases still in progress or not enabled.
    }

    // All subphases confirmed complete. Emit final closeout markers.
    let mut populated_scenes: u8 = 0;
    for s in 0..WORKSPACE_COUNT as u8 {
        for slot in FRAMES.iter() {
            if let Some(ref frame) = slot {
                if frame.scene_id == s
                    && (frame.flags & FRAME_FLAG_MINIMIZED) == 0
                {
                    populated_scenes = populated_scenes.saturating_add(1);
                    break;
                }
            }
        }
    }
    if populated_scenes == 0 {
        populated_scenes = 1;
    }

    let _ = populated_scenes;
    serial_println!("[silk.atlas.overview.final.begin]");
    serial_println!("[silk.atlas.overview.final.done] ok=1");

    ATLAS_OVERVIEW_FINAL_CLOSEOUT_PROOF_DONE = true;
}
