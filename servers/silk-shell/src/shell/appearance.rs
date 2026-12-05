// SPDX-License-Identifier: GPL-3.0-only
//! Scene appearance: presets, tints, look and stored settings.
use crate::*;

// Sexstore K/V opcodes (local copies to avoid sex-pdx ABI hash update).
// Matches servers/sexstore/src/main.rs.
const OP_KV_GET: u64 = 0xB0;
const OP_KV_PUT: u64 = 0xB1;
const CMD_CYCLE_PRESET: u64 = 2;
const CMD_SET_TINT: u64 = 3;
const CMD_SET_CHROME_FLAGS: u64 = 5;
const CMD_SET_ACCESSIBILITY: u64 = 7;

// Well-known key ID for scene appearance settings blob.
const SCENE_SETTINGS_KEY_APPEARANCE: u64 = 0x01;

// Packed blob magic/version constants (byte 0, byte 1 in the u64).
const SCENE_BLOB_MAGIC:   u8 = 0xAC;
const SCENE_BLOB_VERSION: u8 = 0x01;

// ── Scene Render Token presets ────────────────────────────────────────────────
// Fields (indexed by APPEARANCE_TOKEN_* from silkbar-model):
//   0=focus_surface, 1=frame_rim, 2=frame_top_bar, 3=active_tab,
//   4=inactive_tab, 5=close_light, 6=minimize_light, 7=zoom_light
const PRESET_COUNT: usize = 4;
pub(crate) type TokenPreset = [u32; 8];

static TOKEN_PRESETS: [TokenPreset; PRESET_COUNT] = [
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
static PRESET_NAMES: [&str; PRESET_COUNT] = [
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

const TINT_COUNT: usize = 5;
pub(crate) type TintBundle = [u32; 8];

// Slot order (indexed by APPEARANCE_TOKEN_* from silkbar-model):
//   focus_surface, frame_rim, frame_top_bar, active_tab, inactive_tab,
//   close_light, minimize_light, zoom_light
// Zero in any slot = keep preset value (handled by resolve_scene_render_tokens).
// Semantic lights (slots 5/6/7) are zero in all tints.
static CUSTOM_TINT_BUNDLES: [TintBundle; TINT_COUNT] = [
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

#[inline]
fn pack_u32_pair(lo: u32, hi: u32) -> u64 {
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
fn pack_scene_settings_blob(preset_idx: u8, chrome: u8, access: u8) -> u64 {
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
fn unpack_scene_settings_blob(blob: u64) -> Option<(u8, u8, u8)> {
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
const STORE_REPLY_STATUS_BIT: u64 = 0x8000_0000_0000_0000;
const STORE_KV_OK:            u64 = 0x00;
const STORE_KV_NOT_FOUND:     u64 = 0x01;
const STORE_KV_FULL:          u64 = 0x02;
const STORE_KV_INVALID_KEY:   u64 = 0x03;
const STORE_KV_INVALID_VALUE: u64 = 0x04;
const STORE_KV_DENIED:        u64 = 0x05;

#[inline(always)]
fn store_reply_is_status(reply: u64) -> bool { reply & STORE_REPLY_STATUS_BIT != 0 }
#[inline(always)]
fn store_reply_status(reply: u64) -> u64 { reply & !STORE_REPLY_STATUS_BIT }
#[inline(always)]
fn store_reply_is_value(reply: u64) -> bool { reply & STORE_REPLY_STATUS_BIT == 0 }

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

// ── Wallpaper and night light: the Shell chooses, Display paints. ──
pub(crate) static mut DESKTOP_LOOK: (u8, u8) = (0, 0);
/// Steps the wallpaper and the night light level, each wrapping around.
pub(crate) unsafe fn desktop_look_step(wallpaper: u8, night: u8) -> bool {
    use sex_pdx::desktop_look as look;
    let (w, n) = DESKTOP_LOOK;
    let next = ((w + wallpaper) % look::WALLPAPERS.len() as u8, (n + night) % look::NIGHT_LEVELS);
    let ok = desktop_look_apply(next.0, next.1);
    if ok { use sex_pdx::config::schema::id; config_watch::changed_here(id::WALLPAPER, next.0 as i32); config_watch::changed_here(id::NIGHT_LIGHT, next.1 as i32); }
    ok
}
/// Shows a wallpaper and night light level (from a key or from settings).
pub(crate) unsafe fn desktop_look_apply(wallpaper: u8, night: u8) -> bool {
    use sex_pdx::desktop_look as look;
    let next = (wallpaper % look::WALLPAPERS.len() as u8, night % look::NIGHT_LEVELS);
    let theme = theme_glue::word();
    let word = if config_watch::current() { theme | look::SETTINGS_CURRENT } else { theme };
    let ok = pdx_call(SLOT_DISPLAY, look::OP_DESKTOP_LOOK, next.0 as u64, next.1 as u64, word).0 == 0;
    if ok { DESKTOP_LOOK = next; meta_hub_glue::mark_dirty(); }
    theme_glue::sent(theme, ok);
    sex_pdx::serial_record!("[shell.look] wallpaper={} name={} night={} ok={}", next.0, look::WALLPAPERS[next.0 as usize].0, next.1, ok as u8);
    ok
}
const FRAME_TINT_SHIFT: u32 = 24;
const FRAME_TINT_MASK: u32 = 0x0F << FRAME_TINT_SHIFT;
/// Returns the per-window candy swatch for `frame_id` (0 = Auto, 1..=8 = swatch).
pub unsafe fn frame_candy_tint(frame_id: u32) -> u8 {
    let flags = wm_frame_flags(frame_id).unwrap_or(0);
    let t = ((flags & FRAME_TINT_MASK) >> FRAME_TINT_SHIFT) as u8;
    if t as usize <= sex_pdx::window_menu::SWATCH_COUNT { t } else { 0 }
}
/// Sets `frame_id`'s candy swatch (0 = Auto, 1..=8 = swatch) and immediately repaints its chrome.
pub unsafe fn set_frame_candy_tint(frame_id: u32, swatch: u8) -> bool {
    let swatch = if swatch as usize <= sex_pdx::window_menu::SWATCH_COUNT { swatch } else { 0 };
    let mut found = false;
    for slot in FRAMES.iter_mut() {
        if let Some(f) = slot {
            if f.frame_id == frame_id {
                f.flags = (f.flags & !FRAME_TINT_MASK) | ((swatch as u32) << FRAME_TINT_SHIFT);
                found = true;
                break;
            }
        }
    }
    if !found { return false; }
    send_frame_tab_info(frame_id);
    sex_pdx::serial_record!("[shell.frame.tint] frame={} swatch={}", frame_id, swatch);
    true
}
/// Cycles the focused window's candy swatch (0 -> 1 -> ... -> 8 -> 0).
pub(crate) unsafe fn cycle_focused_window_tint() -> bool {
    let Some(fid) = selected_frame_id() else { return false };
    let cur = frame_candy_tint(fid);
    let next = (cur + 1) % (sex_pdx::window_menu::SWATCH_COUNT as u8 + 1);
    set_frame_candy_tint(fid, next)
}
/// Quickly toggles between Light (0) and Dark (1) desktop modes and pushes the look to Display.
pub(crate) unsafe fn toggle_theme_mode() -> bool {
    use sex_pdx::config::schema::id;
    let cur = config_watch::value(id::THEME);
    let next = if cur == 1 { 0 } else { 1 };
    config_watch::changed_here(id::THEME, next);
    let (w, n) = DESKTOP_LOOK;
    desktop_look_apply(w, n)
}
