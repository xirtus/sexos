// SPDX-License-Identifier: GPL-3.0-only
//! Lifecycle state model, scene render token presets, storage reply constants, and scene settings handler.

#[allow(unused_imports)]
use crate::*;

// ── A3: Lifecycle State Model ─────────────────────────────────────────────────
// Additive metadata only. No behavior change.
// See docs/handoff/A2_COMPOSITOR_LIFECYCLE_FSM_SPEC_V1.md

/// Canonical lifecycle states for a shell-managed surface.
/// Focus is NOT a lifecycle state — tracked separately via FocusRef.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum LifecycleState {
    /// SurfaceId reserved but no frame mapped. No display state.
    Allocated = 0,
    /// Surface attached to a Frame. Has geometry but may not be visible.
    Mapped = 1,
    /// Surface in active scene, frame not minimized, z-order includes it.
    Visible = 2,
    /// Surface's frame is in a non-active scene. No input routing.
    Hidden = 3,
    /// Frame collapsed. Surface hidden. No pointer focus.
    Minimized = 4,
    /// Close requested — irreversible. Must transition to Tombstoned.
    Closing = 5,
    /// Surface dead but record exists. Cannot receive focus.
    Tombstoned = 6,
    /// Terminal. SurfaceId eligible for reuse only with generation safety.
    Destroyed = 7,
}

/// A validated reference to a surface that may be focused.
/// The generation field detects stale references after lifecycle transitions.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FocusRef {
    pub(crate) surface_id: u64,
    pub(crate) generation: u64,
}

/// Per-surface lifecycle metadata.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SurfaceLifecycle {
    pub(crate) state: LifecycleState,
    pub(crate) generation: u64,
}

/// A6: Reason for a tombstone event recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum TombstoneReason {
    /// Normal frame-light close button.
    CloseRequested = 0,
    /// Focus cleared because surface is dead or lifecycle-invalid.
    FocusCleared = 1,
    /// Drag cancelled because surface is dead.
    DragCancelled = 2,
    /// Keyboard-triggered DestroyFocused action.
    DestroyCommand = 3,
    /// Final Tombstoned -> Destroyed transition (future, not yet wired).
    FinalDestroy = 4,
}

/// A6: Tombstone event — records a surface death transition with context.
/// Stored in a fixed-size ring buffer for observability and proof.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TombstoneEvent {
    /// The surface whose lifecycle changed.
    pub(crate) surface_id: u64,
    /// Lifecycle generation at time of recording.
    pub(crate) generation: u64,
    /// LifecycleState before the transition.
    pub(crate) old_state: LifecycleState,
    /// LifecycleState after the transition (or same for focus/drag clears).
    pub(crate) new_state: LifecycleState,
    /// Why this event was recorded.
    pub(crate) reason: TombstoneReason,
    /// Frame the surface belongs to (0 if unknown/no frame).
    pub(crate) frame_id: u32,
    /// Tab index within the frame (0 if unknown/single-tab).
    pub(crate) tab_index: u8,
}

/// Initial Shell metadata, including legacy descriptors without a mapped
/// display surface. This inventory describes state; it grants no authority.
pub(crate) const BOOT_LIFECYCLE_SURFACES: [(u64, LifecycleState); 17] = [
    (SURFACE_ID_APP, LifecycleState::Allocated),
    (SURFACE_ID_STATIC, LifecycleState::Allocated),
    (SURFACE_ID_TEST3, LifecycleState::Allocated),
    (SURFACE_ID_TEST4, LifecycleState::Allocated),
    (SURFACE_ID_LINEN, LifecycleState::Visible),
    (SURFACE_ID_QUIL, LifecycleState::Visible),
    (SURFACE_ID_MESH, LifecycleState::Visible),
    (SURFACE_ID_COLLAR, LifecycleState::Visible),
    (SURFACE_ID_BELL_PLACEHOLDER, LifecycleState::Visible),
    (SURFACE_ID_SPINDLE, LifecycleState::Visible),
    (SURFACE_ID_CURSOR, LifecycleState::Mapped),
    (SURFACE_ID_LAUNCHER, LifecycleState::Allocated),
    (SURFACE_ID_STATUS, LifecycleState::Allocated),
    (SURFACE_ID_CLOCK, LifecycleState::Allocated),
    (SURFACE_ID_BELL, LifecycleState::Allocated),
    (SURFACE_ID_SCENE_SETTINGS, LifecycleState::Allocated),
    (SURFACE_ID_ATLAS_OVERLAY, LifecycleState::Allocated),
];
/// Every later native frame retains its metadata after terminal cleanup.
/// Original Quil and Spindle frames are already in the initial inventory;
/// Browser's original frame and every reserved successor are registered later.
pub(crate) const fn native_lifecycle_surface_count() -> usize {
    let mut count = 0;
    let mut index = 0;
    while index < app_catalog::COUNT {
        let row = &app_catalog::INCARNATIONS[index];
        if row.ordinal > 0 || matches!(row.app, app_catalog::App::Browser | app_catalog::App::Program) {
            count += 1;
        }
        index += 1;
    }
    count
}
/// Complete finite retained-metadata budget, not a simultaneous frame limit.
pub(crate) const LIFECYCLE_MAX_SURFACES: usize = BOOT_LIFECYCLE_SURFACES.len() + native_lifecycle_surface_count();

/// Lifecycle metadata for all tracked surfaces.
/// Indexed linearly; searched by surface_id on access.
/// Preserves existing hardcoded SurfaceIds — no dynamic allocation.
pub(crate) static mut LIFECYCLE_TABLE: [Option<(u64, SurfaceLifecycle)>; LIFECYCLE_MAX_SURFACES] = [None; LIFECYCLE_MAX_SURFACES];

/// Global monotonic lifecycle generation counter.
/// Incremented on transitions that invalidate stale references:
/// entering Closing, Closing->Tombstoned, Tombstoned->Destroyed.
/// Starts at 1. 0 reserved for no-surface / uninitialized.
pub(crate) static mut LIFECYCLE_GENERATION: u64 = 1;

/// FocusRef shadow of FOCUSED_SURFACE_ID. Updated in parallel via sync_focus_ref().
/// Does not change focus behavior — purely additive for A4 readiness.
pub(crate) static mut FOCUSED_SURFACE: Option<FocusRef> = None;


/// Validate the app surface registry at boot.
/// Checks for duplicate surface_ids and frame_ids.
/// Logs a diagnostic marker — does NOT halt on duplicate (shell continues safely).
pub(crate) unsafe fn app_surface_registry_validate() {
    let count = APP_SURFACES.len();
    let mut valid = true;
    for i in 0..count {
        for j in (i + 1)..count {
            if APP_SURFACES[i].surface_id == APP_SURFACES[j].surface_id {
                serial_println!("[shell.app_registry.duplicate] surface_id={} entries={},{}",
                    APP_SURFACES[i].surface_id, i, j);
                valid = false;
            }
            if APP_SURFACES[i].frame_id == APP_SURFACES[j].frame_id {
                serial_println!("[shell.app_registry.duplicate] frame_id={} entries={},{}",
                    APP_SURFACES[i].frame_id, i, j);
                valid = false;
            }
        }
    }
    if valid {
        serial_println!("[shell.app_registry.valid] count={}", count);
    } else {
        serial_println!("[shell.app_registry.error] duplicate detected — check surface_id/frame_id allocation");
    }
}

/// Lookup an app surface spec by surface_id. Returns None for non-registered surfaces.
pub(crate) fn app_surface_spec(surface_id: u64) -> Option<&'static AppSurfaceSpec> {
    APP_SURFACES.iter().find(|s| s.surface_id == surface_id)
}

/// Lookup an app surface spec by frame_id. Returns None for non-registered frames.
#[allow(dead_code)]
pub(crate) fn app_surface_spec_by_frame(frame_id: u32) -> Option<&'static AppSurfaceSpec> {
    APP_SURFACES.iter().find(|s| s.frame_id == frame_id)
}

// ── Scene Render Token presets ────────────────────────────────────────────────
// Fields (indexed by APPEARANCE_TOKEN_* from silkbar-model):
//   0=focus_surface, 1=frame_rim, 2=frame_top_bar, 3=active_tab,
//   4=inactive_tab, 5=close_light, 6=minimize_light, 7=zoom_light
pub(crate) const PRESET_COUNT: usize = 4;
pub(crate) type TokenPreset = [u32; 8];

pub(crate) static TOKEN_PRESETS: [TokenPreset; PRESET_COUNT] = [
    // 0: BottleGlass (default teal — matches DEFAULT_RENDER_TOKENS in sexdisplay)
    [0x007AAFA4, 0x00B8F2E8, 0x0088C2B7, 0x007AAFA4, 0x006080B0, 0x00FF4444, 0x00FFCC44, 0x0044FF44],
    // 1: VioletGlass (Silk canon purple)
    [0x00503080, 0x00A060FF, 0x00604090, 0x00503080, 0x00302050, 0x00FF4080, 0x00FFAA00, 0x0040FF80],
    // 2: GraphiteGlass (dark neutral)
    [0x00282828, 0x00808080, 0x00404040, 0x00505050, 0x00303030, 0x00CC4444, 0x00CCAA44, 0x0044CC44],
    // 3: HighContrast (accessibility proof)
    [0x00000000, 0x00FFFFFF, 0x00111111, 0x00FFFF00, 0x00555555, 0x00FF4444, 0x00FFDD00, 0x0000FF44],
];

/// Human-readable preset names indexed by preset_idx (0..PRESET_COUNT-1).
/// Used by Atlas preset keyboard cycling proof markers.
#[rustfmt::skip]
pub(crate) static PRESET_NAMES: [&str; PRESET_COUNT] = [
    "Default",      // 0: BottleGlass (default teal)
    "Warm",         // 1: VioletGlass (purple)
    "Cool",         // 2: GraphiteGlass (dark neutral)
    "HighContrast", // 3: HighContrast (accessibility)
];

/// Return the name string for a preset index. Clamped to PRESET_COUNT-1.
pub(crate) fn get_preset_name(idx: u8) -> &'static str {
    let i = (idx as usize).min(PRESET_COUNT - 1);
    PRESET_NAMES[i]
}

/// In-memory appearance settings state. No persistence in V1.
/// Initialized to BottleGlass defaults at compile time.
#[derive(Clone, Copy)]
pub(crate) struct SceneAppearanceState {
    /// Active preset index (0..PRESET_COUNT-1).
    pub(crate) preset_idx: u8,
    /// 0 = use preset colors; nonzero = substitute nonzero custom_colors over preset.
    pub(crate) use_custom_colors: u8,
    /// Chrome layout flags (all bits reserved in V1; top bar via 0xFD, not here).
    pub(crate) chrome_flags: u8,
    /// Accessibility flags (bit 0 = high_contrast, bit 1 = colorblind_safe,
    /// bit 2 = stronger_focus_ring, bit 3 = larger_targets).
    pub(crate) accessibility_flags: u8,
    /// Custom color overrides (same layout as TokenPreset).
    /// Only slots with nonzero value override the preset when use_custom_colors != 0.
    pub(crate) custom_colors: [u32; 8],
}

pub(crate) const DEFAULT_SCENE_APPEARANCE: SceneAppearanceState = SceneAppearanceState {
    preset_idx: 0,
    use_custom_colors: 0,
    chrome_flags: 0,
    accessibility_flags: 0,
    custom_colors: [0u32; 8],
};

pub(crate) static mut SCENE_APPEARANCE_STATE: SceneAppearanceState = DEFAULT_SCENE_APPEARANCE;

pub(crate) const TINT_COUNT: usize = 5;
pub(crate) type TintBundle = [u32; 8];

// Slot order (indexed by APPEARANCE_TOKEN_* from silkbar-model):
//   focus_surface, frame_rim, frame_top_bar, active_tab, inactive_tab,
//   close_light, minimize_light, zoom_light
// Zero in any slot = keep preset value (handled by resolve_scene_render_tokens).
// Semantic lights (slots 5/6/7) are zero in all tints.
pub(crate) static CUSTOM_TINT_BUNDLES: [TintBundle; TINT_COUNT] = [
    // 0: Clear — all zeros → use_custom_colors = 0 (clean preset)
    [0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000],
    // 1: WarmTint — amber/copper rim + topbar
    [0x00000000, 0x00D4822A, 0x00B86420, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000],
    // 2: CoolTint — icy blue rim + topbar
    [0x00000000, 0x0080C8FF, 0x004488CC, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000],
    // 3: CoralTint — coral focus_surface + pink rim
    [0x00CC5566, 0x00FF8090, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000],
    // 4: GoldTint — gold rim + active tab
    [0x00000000, 0x00DDBB00, 0x00000000, 0x00DDBB00, 0x00000000, 0x00000000, 0x00000000, 0x00000000],
];

pub(crate) static mut ACTIVE_TINT_IDX: u8 = 0;

/// Set when a GET is in flight at boot. Guards against misinterpreting
/// a PUT ack (0x00 or 0x02) as a GET result. Cleared when reply arrives.
pub(crate) static mut SEXSTORE_LOAD_PENDING: bool = false;

#[inline]
pub(crate) fn pack_u32_pair(lo: u32, hi: u32) -> u64 {
    (lo as u64) | ((hi as u64) << 32)
}

/// Push a token preset to sexdisplay via OP_APPEARANCE_TOKENS (0xFC).
/// Two sequential pdx_call messages; sexdisplay state machine disambiguates calls.
/// Token indices use APPEARANCE_TOKEN_* from silkbar-model to prevent reorder drift (M7).
pub(crate) unsafe fn push_token_preset(p: &TokenPreset) {
    pdx_call(SLOT_DISPLAY, OP_APPEARANCE_TOKENS,
        pack_u32_pair(p[APPEARANCE_TOKEN_FOCUS_SURFACE], p[APPEARANCE_TOKEN_FRAME_RIM]),
        pack_u32_pair(p[APPEARANCE_TOKEN_FRAME_TOP_BAR], p[APPEARANCE_TOKEN_ACTIVE_TAB]),
        pack_u32_pair(p[APPEARANCE_TOKEN_INACTIVE_TAB], p[APPEARANCE_TOKEN_CLOSE_LIGHT]),
    );
    pdx_call(SLOT_DISPLAY, OP_APPEARANCE_TOKENS,
        pack_u32_pair(p[APPEARANCE_TOKEN_MINIMIZE_LIGHT], p[APPEARANCE_TOKEN_ZOOM_LIGHT]),
        0u64, // appearance_flags=0, effect_levels=0
        (SCENE_APPEARANCE_STATE.preset_idx == 0 && SCENE_APPEARANCE_STATE.use_custom_colors == 0) as u64, // 1: default preset, chrome follows the desktop theme (S6a)
    );
}

/// Resolve current SCENE_APPEARANCE_STATE to a sendable TokenPreset.
/// Starts from the active preset; substitutes nonzero custom_colors slots if enabled.
pub(crate) unsafe fn resolve_scene_render_tokens() -> TokenPreset {
    let idx = (SCENE_APPEARANCE_STATE.preset_idx as usize) % PRESET_COUNT;
    let base = TOKEN_PRESETS[idx];
    if SCENE_APPEARANCE_STATE.use_custom_colors == 0 {
        return base;
    }
    let mut result = base;
    let custom = &SCENE_APPEARANCE_STATE.custom_colors;
    for i in 0..8 {
        if custom[i] != 0 {
            result[i] = custom[i];
        }
    }
    result
}

/// Push resolved appearance tokens at boot. Preserves [shell.appearance.tokens.send] marker.
pub(crate) unsafe fn send_scene_render_tokens() {
    let tokens = resolve_scene_render_tokens();
    push_token_preset(&tokens);
    unsafe {
        static mut SHELL_TOKEN_SEND_BUDGET: u32 = 4;
        if SHELL_TOKEN_SEND_BUDGET > 0 {
            SHELL_TOKEN_SEND_BUDGET -= 1;
            serial_println!("[shell.appearance.tokens.send] seq=2 sent");
        }
        static mut STATE_BUDGET: u32 = 1;
        if STATE_BUDGET > 0 {
            STATE_BUDGET -= 1;
            serial_println!("[shell.appearance.state] preset={} custom={} chrome={} access={}",
                SCENE_APPEARANCE_STATE.preset_idx,
                SCENE_APPEARANCE_STATE.use_custom_colors,
                SCENE_APPEARANCE_STATE.chrome_flags,
                SCENE_APPEARANCE_STATE.accessibility_flags);
        }
    }
}

/// Pack current preset_idx + chrome_flags + accessibility_flags into a
/// single u64 for sexstore PUT. Layout (little-endian):
///
///   Byte 0: magic     = 0xAC
///   Byte 1: version   = 0x01
///   Byte 2: preset_idx
///   Byte 3: chrome_flags
///   Byte 4: accessibility_flags
///   Byte 5-6: reserved (0)
///   Byte 7: checksum  = XOR(byte0 .. byte6) & 0x7F  (bit 7 cleared, preserves bit 63 = 0)
pub(crate) fn pack_scene_settings_blob(preset_idx: u8, chrome: u8, access: u8) -> u64 {
    let b: [u8; 8] = [
        SCENE_BLOB_MAGIC,
        SCENE_BLOB_VERSION,
        preset_idx,
        chrome,
        access,
        0u8,
        0u8,
        0u8, // placeholder for checksum
    ];
    // Mask to 7 bits: bit 7 of byte 7 = bit 63 of the u64, reserved for REPLY_STATUS_BIT.
    let chk: u8 = (b[0] ^ b[1] ^ b[2] ^ b[3] ^ b[4] ^ b[5] ^ b[6]) & 0x7F;
    let mut out = b;
    out[7] = chk;
    u64::from_le_bytes(out)
}

/// Unpack and validate a u64 from sexstore GET reply.
/// Returns Some((preset_idx, chrome_flags, accessibility_flags)) on success,
/// None if magic/version/checksum mismatch.
/// Caller must clamp preset_idx to PRESET_COUNT-1 before use.
pub(crate) fn unpack_scene_settings_blob(blob: u64) -> Option<(u8, u8, u8)> {
    let b: [u8; 8] = blob.to_le_bytes();
    if b[0] != SCENE_BLOB_MAGIC || b[1] != SCENE_BLOB_VERSION {
        return None;
    }
    let expected: u8 = (b[0] ^ b[1] ^ b[2] ^ b[3] ^ b[4] ^ b[5] ^ b[6]) & 0x7F;
    if b[7] != expected {
        return None;
    }
    Some((b[2], b[3], b[4]))
}

// ── E* storage reply protocol — local constants (match servers/sexstore/src/main.rs) ──
pub(crate) const STORE_REPLY_STATUS_BIT: u64 = 0x8000_0000_0000_0000;
pub(crate) const STORE_KV_OK:            u64 = 0x00;
pub(crate) const STORE_KV_NOT_FOUND:     u64 = 0x01;
pub(crate) const STORE_KV_FULL:          u64 = 0x02;
pub(crate) const STORE_KV_INVALID_KEY:   u64 = 0x03;
pub(crate) const STORE_KV_INVALID_VALUE: u64 = 0x04;
pub(crate) const STORE_KV_DENIED:        u64 = 0x05;

#[inline(always)]
pub(crate) fn store_reply_is_status(reply: u64) -> bool { reply & STORE_REPLY_STATUS_BIT != 0 }
#[inline(always)]
pub(crate) fn store_reply_status(reply: u64) -> u64 { reply & !STORE_REPLY_STATUS_BIT }
#[inline(always)]
pub(crate) fn store_reply_is_value(reply: u64) -> bool { reply & STORE_REPLY_STATUS_BIT == 0 }

/// Handle a validated GET reply: apply persisted fields, reset ephemeral
/// state to defaults, re-send tokens to sexdisplay.
pub(crate) unsafe fn handle_sexstore_get_reply(value: u64) {
    // E* protocol: bit 63 = 1 means status reply, not stored value.
    if store_reply_is_status(value) {
        let code = store_reply_status(value);
        unsafe {
            static mut STATUS_BUDGET: u32 = 4;
            if STATUS_BUDGET > 0 {
                STATUS_BUDGET -= 1;
                match code {
                    STORE_KV_NOT_FOUND => serial_println!("[shell.store.reply.status] code=not_found key=0x01"),
                    STORE_KV_DENIED    => serial_println!("[shell.store.reply.status] code=denied key=0x01"),
                    STORE_KV_FULL      => serial_println!("[shell.store.reply.status] code=full key=0x01"),
                    STORE_KV_INVALID_KEY   => serial_println!("[shell.store.reply.status] code=invalid_key key=0x01"),
                    STORE_KV_INVALID_VALUE => serial_println!("[shell.store.reply.status] code=invalid_value key=0x01"),
                    STORE_KV_OK        => serial_println!("[shell.store.reply.status] code=ok key=0x01"),
                    _                  => serial_println!("[shell.store.reply.reject] code={:#x} key=0x01", code),
                }
            }
        }
        // Any status on GET → keep defaults already applied at boot.
        unsafe {
            static mut DEFAULT_BUDGET: u32 = 2;
            if DEFAULT_BUDGET > 0 { DEFAULT_BUDGET -= 1; serial_println!("[shell.store.default] reason=status_reply"); }
        }
        return;
    }
    serial_println!("[shell.store.reply.value] key=0x01");
    if let Some((preset, chrome, access)) = unpack_scene_settings_blob(value) {
        let clamped_preset = if (preset as usize) < PRESET_COUNT { preset } else { 0 };
        SCENE_APPEARANCE_STATE.preset_idx = clamped_preset;
        SCENE_APPEARANCE_STATE.chrome_flags = chrome;
        SCENE_APPEARANCE_STATE.accessibility_flags = access;
        // Ephemeral state (not persisted): reset to defaults.
        SCENE_APPEARANCE_STATE.use_custom_colors = 0;
        SCENE_APPEARANCE_STATE.custom_colors = [0u32; 8];
        ACTIVE_TINT_IDX = 0;
        // Re-send tokens with restored settings.
        let tokens = resolve_scene_render_tokens();
        push_token_preset(&tokens);
        unsafe {
            static mut LOAD_OK_BUDGET: u32 = 1;
            if LOAD_OK_BUDGET > 0 {
                LOAD_OK_BUDGET -= 1;
                serial_println!("[shell.scene.settings.load] ok=1 preset={} chrome={} access={}",
                    clamped_preset, chrome, access);
            }
        }
    } else {
        // Blob invalid: either sexstore returned 0 (not found) or
        // magic/version/checksum didn't match (corrupt).
        // Keep defaults already sent at boot.
        unsafe {
            static mut LOAD_FAIL_BUDGET: u32 = 1;
            if LOAD_FAIL_BUDGET > 0 {
                LOAD_FAIL_BUDGET -= 1;
                if value == 0 {
                    serial_println!("[shell.scene.settings.load] ok=0 not-found");
                } else {
                    serial_println!("[shell.scene.settings.load] ok=0 corrupt");
                }
            }
        }
    }
}

/// Fire GET at boot to request persisted scene appearance settings.
/// Default tokens are already sent before this call; the reply is handled
/// asynchronously in the main loop via type_id == 0x1.
pub(crate) unsafe fn boot_load_scene_settings() {
    let (status, _) = pdx_call(SLOT_SEXSTORE, OP_KV_GET, SCENE_SETTINGS_KEY_APPEARANCE, 0, 0);
    unsafe {
        static mut BOOT_LOAD_BUDGET: u32 = 1;
        if BOOT_LOAD_BUDGET > 0 {
            BOOT_LOAD_BUDGET -= 1;
            if status == 0 {
                SEXSTORE_LOAD_PENDING = true;
                serial_println!("[shell.scene.settings.load.request] ok=1 pending");
            } else {
                serial_println!("[shell.scene.settings.load.request] ok=0 status={}", status);
            }
        }
    }
}

/// Advance to next preset (wrapping), clear custom override, and push resolved tokens.
pub(crate) unsafe fn cycle_scene_render_token_preset() {
    SCENE_APPEARANCE_STATE.preset_idx =
        (SCENE_APPEARANCE_STATE.preset_idx + 1) % PRESET_COUNT as u8;
    SCENE_APPEARANCE_STATE.use_custom_colors = 0;
    ACTIVE_TINT_IDX = 0;
    let tokens = resolve_scene_render_tokens();
    push_token_preset(&tokens);
    unsafe {
        static mut CYCLE_BUDGET: u32 = 16;
        if CYCLE_BUDGET > 0 {
            CYCLE_BUDGET -= 1;
            serial_println!("[shell.appearance.preset] idx={}", SCENE_APPEARANCE_STATE.preset_idx);
        }
    }

    // ── PERSIST: save new preset_idx to sexstore (fire-and-forget) ──
    let blob = pack_scene_settings_blob(
        SCENE_APPEARANCE_STATE.preset_idx,
        SCENE_APPEARANCE_STATE.chrome_flags,
        SCENE_APPEARANCE_STATE.accessibility_flags,
    );
    pdx_call(SLOT_SEXSTORE, OP_KV_PUT, SCENE_SETTINGS_KEY_APPEARANCE, blob, 0);
    unsafe {
        static mut SAVE_BUDGET: u32 = 16;
        if SAVE_BUDGET > 0 {
            SAVE_BUDGET -= 1;
            serial_println!("[shell.scene.settings.save] preset={}", SCENE_APPEARANCE_STATE.preset_idx);
        }
    }
}

/// Go backward to previous preset (wrapping), clear custom override, and push resolved tokens.
pub(crate) unsafe fn cycle_prev_scene_render_token_preset() {
    SCENE_APPEARANCE_STATE.preset_idx = if SCENE_APPEARANCE_STATE.preset_idx == 0 {
        PRESET_COUNT as u8 - 1
    } else {
        SCENE_APPEARANCE_STATE.preset_idx - 1
    };
    SCENE_APPEARANCE_STATE.use_custom_colors = 0;
    ACTIVE_TINT_IDX = 0;
    let tokens = resolve_scene_render_tokens();
    push_token_preset(&tokens);
    unsafe {
        static mut CYCLE_PREV_BUDGET: u32 = 16;
        if CYCLE_PREV_BUDGET > 0 {
            CYCLE_PREV_BUDGET -= 1;
            serial_println!("[shell.appearance.preset] idx={}", SCENE_APPEARANCE_STATE.preset_idx);
        }
    }

    // ── PERSIST: save new preset_idx to sexstore (fire-and-forget) ──
    let blob = pack_scene_settings_blob(
        SCENE_APPEARANCE_STATE.preset_idx,
        SCENE_APPEARANCE_STATE.chrome_flags,
        SCENE_APPEARANCE_STATE.accessibility_flags,
    );
    pdx_call(SLOT_SEXSTORE, OP_KV_PUT, SCENE_SETTINGS_KEY_APPEARANCE, blob, 0);
    unsafe {
        static mut SAVE_PREV_BUDGET: u32 = 16;
        if SAVE_PREV_BUDGET > 0 {
            SAVE_PREV_BUDGET -= 1;
            serial_println!("[shell.scene.settings.save] preset={}", SCENE_APPEARANCE_STATE.preset_idx);
        }
    }
}

pub(crate) unsafe fn apply_custom_tint_bundle(idx: usize) {
    if idx == 0 {
        SCENE_APPEARANCE_STATE.use_custom_colors = 0;
    } else {
        let bundle = &CUSTOM_TINT_BUNDLES[idx];
        for i in 0..8 {
            SCENE_APPEARANCE_STATE.custom_colors[i] = bundle[i];
        }
        SCENE_APPEARANCE_STATE.use_custom_colors = 1;
    }
}

pub(crate) unsafe fn cycle_custom_tint() {
    ACTIVE_TINT_IDX = (ACTIVE_TINT_IDX + 1) % TINT_COUNT as u8;
    apply_custom_tint_bundle(ACTIVE_TINT_IDX as usize);
    let tokens = resolve_scene_render_tokens();
    push_token_preset(&tokens);
    unsafe {
        static mut TINT_BUDGET: u32 = 32;
        if TINT_BUDGET > 0 {
            TINT_BUDGET -= 1;
            serial_println!("[shell.appearance.custom] mode=tint tint={}", ACTIVE_TINT_IDX);
        }
    }
}

// ── Scene Settings command handler ───────────────────────────────────────
/// Handle a Scene Settings IPC command from any caller.
/// cmd: one of CMD_SET_PRESET..CMD_RESET_DEFAULTS
/// value: command-specific argument (preset index, tint index, flags, etc.)
/// _flags: reserved for future use; ignored in V1.
///
/// Mutation and persistence rules per SCENE_SETTINGS_PROTOCOL_PLAN_V1.
/// Never blocks. All commands are safe — invalid inputs are silently clamped or ignored.
pub(crate) unsafe fn handle_scene_settings_cmd(cmd: u64, value: u64, _flags: u64) {
    static mut CMD_BUDGET: u32 = 32;
    let b = &mut CMD_BUDGET;
    match cmd {
        CMD_SET_PRESET => {
            let idx = if (value as usize) < PRESET_COUNT { value as u8 } else { 0 };
            SCENE_APPEARANCE_STATE.preset_idx = idx;
            SCENE_APPEARANCE_STATE.use_custom_colors = 0;
            SCENE_APPEARANCE_STATE.custom_colors = [0u32; 8];
            ACTIVE_TINT_IDX = 0;
            let tokens = resolve_scene_render_tokens();
            push_token_preset(&tokens);
            let blob = pack_scene_settings_blob(
                SCENE_APPEARANCE_STATE.preset_idx,
                SCENE_APPEARANCE_STATE.chrome_flags,
                SCENE_APPEARANCE_STATE.accessibility_flags,
            );
            pdx_call(SLOT_SEXSTORE, OP_KV_PUT, SCENE_SETTINGS_KEY_APPEARANCE, blob, 0);
            if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.cmd] cmd=1 preset={} ok=1", idx); }
        }
        CMD_CYCLE_PRESET => {
            cycle_scene_render_token_preset();
            if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.cmd] cmd=2 ok=1"); }
        }
        CMD_SET_TINT => {
            let idx = (value as u8) % TINT_COUNT as u8;
            ACTIVE_TINT_IDX = idx;
            apply_custom_tint_bundle(idx as usize);
            let tokens = resolve_scene_render_tokens();
            push_token_preset(&tokens);
            if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.cmd] cmd=3 tint={} ok=1", idx); }
        }
        CMD_CYCLE_TINT => {
            cycle_custom_tint();
            if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.cmd] cmd=4 ok=1"); }
        }
        CMD_SET_CHROME_FLAGS => {
            SCENE_APPEARANCE_STATE.chrome_flags = value as u8;
            let tokens = resolve_scene_render_tokens();
            push_token_preset(&tokens);
            let blob = pack_scene_settings_blob(
                SCENE_APPEARANCE_STATE.preset_idx,
                SCENE_APPEARANCE_STATE.chrome_flags,
                SCENE_APPEARANCE_STATE.accessibility_flags,
            );
            pdx_call(SLOT_SEXSTORE, OP_KV_PUT, SCENE_SETTINGS_KEY_APPEARANCE, blob, 0);
            if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.cmd] cmd=5 flags={} ok=1", value as u8); }
        }
        CMD_TOGGLE_TOP_BAR => {
            toggle_top_bar_for_active_frame();
            if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.cmd] cmd=6 ok=1"); }
        }
        CMD_SET_ACCESSIBILITY => {
            SCENE_APPEARANCE_STATE.accessibility_flags = value as u8;
            let tokens = resolve_scene_render_tokens();
            push_token_preset(&tokens);
            let blob = pack_scene_settings_blob(
                SCENE_APPEARANCE_STATE.preset_idx,
                SCENE_APPEARANCE_STATE.chrome_flags,
                SCENE_APPEARANCE_STATE.accessibility_flags,
            );
            pdx_call(SLOT_SEXSTORE, OP_KV_PUT, SCENE_SETTINGS_KEY_APPEARANCE, blob, 0);
            if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.cmd] cmd=7 flags={} ok=1", value as u8); }
        }
        CMD_RESET_DEFAULTS => {
            SCENE_APPEARANCE_STATE = DEFAULT_SCENE_APPEARANCE;
            ACTIVE_TINT_IDX = 0;
            let tokens = resolve_scene_render_tokens();
            push_token_preset(&tokens);
            let blob = pack_scene_settings_blob(
                SCENE_APPEARANCE_STATE.preset_idx,
                SCENE_APPEARANCE_STATE.chrome_flags,
                SCENE_APPEARANCE_STATE.accessibility_flags,
            );
            pdx_call(SLOT_SEXSTORE, OP_KV_PUT, SCENE_SETTINGS_KEY_APPEARANCE, blob, 0);
            if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.cmd] cmd=8 ok=1"); }
        }
        _ => {
            // Unknown command — log and ignore.
            if *b > 0 { *b -= 1; serial_println!("[shell.scene.settings.cmd] cmd={} ok=0 unknown", cmd); }
        }
    }
}


