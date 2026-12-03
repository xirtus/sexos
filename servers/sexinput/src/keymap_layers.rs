// SPDX-License-Identifier: GPL-3.0-only
//! OS-native QMK-style keymap layers, tap-hold dual-role keys, and per-app
//! layer overrides (`no_std`-compatible, zero heap, fixed-capacity tables).
//!
//! Keycodes follow SexOS's normalized PS/2 Set-1 scancode space (`u8`), matching
//! `servers/sexinput/src/main.rs::hid_to_ps2`.
//!
//! Designed to run both inside `servers/sexinput` on `x86_64-sex.json` and
//! standalone under `rustc --edition=2021 --test` on the host.

#[path = "chord_engine.rs"]
#[allow(dead_code)]
pub mod chord_engine;
#[path = "pointer_accel.rs"]
#[allow(dead_code)]
pub mod pointer_accel;

/// Maximum number of configurable keymap layers (0 = base, 1..7 = overlays).
pub const MAX_LAYERS: usize = 8;

/// Maximum explicit key bindings stored per layer.
pub const MAX_BINDINGS_PER_LAYER: usize = 32;

/// Maximum registered per-app layer overrides.
pub const MAX_APP_OVERRIDES: usize = 16;

/// Maximum simultaneously held physical keys tracked for clean key-up.
pub const MAX_HELD_KEYS: usize = 16;

/// Maximum simultaneously pending tap-hold decisions.
pub const MAX_PENDING_TAP_HOLDS: usize = 4;

/// Maximum logical events emitted by a single input call or tick.
pub const MAX_EMIT_EVENTS: usize = 16;

/// Default QMK tapping term in milliseconds (`< 180 ms` = tap, `>= 180 ms` = hold).
pub const DEFAULT_TAP_TERM_MS: u64 = 180;

/// Standard layer indices for `KeymapEngine::with_default_layers()`.
pub const LAYER_BASE: u8 = 0;
pub const LAYER_NAV: u8 = 1;
pub const LAYER_SYM: u8 = 2;
pub const LAYER_NUM: u8 = 3;

/// SexOS normalized PS/2 Set-1 scancodes (matching `hid_to_ps2` in `sexinput`).
pub mod keys {
    pub const KEY_ESC: u8 = 0x01;
    pub const KEY_1: u8 = 0x02;
    pub const KEY_2: u8 = 0x03;
    pub const KEY_3: u8 = 0x04;
    pub const KEY_4: u8 = 0x05;
    pub const KEY_5: u8 = 0x06;
    pub const KEY_6: u8 = 0x07;
    pub const KEY_7: u8 = 0x08;
    pub const KEY_8: u8 = 0x09;
    pub const KEY_9: u8 = 0x0A;
    pub const KEY_0: u8 = 0x0B;
    pub const KEY_MINUS: u8 = 0x0C;
    pub const KEY_EQUAL: u8 = 0x0D;
    pub const KEY_BACKSPACE: u8 = 0x0E;
    pub const KEY_TAB: u8 = 0x0F;

    pub const KEY_Q: u8 = 0x10;
    pub const KEY_W: u8 = 0x11;
    pub const KEY_E: u8 = 0x12;
    pub const KEY_R: u8 = 0x13;
    pub const KEY_T: u8 = 0x14;
    pub const KEY_Y: u8 = 0x15;
    pub const KEY_U: u8 = 0x16;
    pub const KEY_I: u8 = 0x17;
    pub const KEY_O: u8 = 0x18;
    pub const KEY_P: u8 = 0x19;
    pub const KEY_LBRACKET: u8 = 0x1A;
    pub const KEY_RBRACKET: u8 = 0x1B;
    pub const KEY_ENTER: u8 = 0x1C;
    pub const KEY_LCTRL: u8 = 0x1D;

    pub const KEY_A: u8 = 0x1E;
    pub const KEY_S: u8 = 0x1F;
    pub const KEY_D: u8 = 0x20;
    pub const KEY_F: u8 = 0x21;
    pub const KEY_G: u8 = 0x22;
    pub const KEY_H: u8 = 0x23;
    pub const KEY_J: u8 = 0x24;
    pub const KEY_K: u8 = 0x25;
    pub const KEY_L: u8 = 0x26;
    pub const KEY_SEMICOLON: u8 = 0x27;
    pub const KEY_APOSTROPHE: u8 = 0x28;
    pub const KEY_GRAVE: u8 = 0x29;
    pub const KEY_LSHIFT: u8 = 0x2A;
    pub const KEY_BACKSLASH: u8 = 0x2B;

    pub const KEY_Z: u8 = 0x2C;
    pub const KEY_X: u8 = 0x2D;
    pub const KEY_C: u8 = 0x2E;
    pub const KEY_V: u8 = 0x2F;
    pub const KEY_B: u8 = 0x30;
    pub const KEY_N: u8 = 0x31;
    pub const KEY_M: u8 = 0x32;
    pub const KEY_COMMA: u8 = 0x33;
    pub const KEY_DOT: u8 = 0x34;
    pub const KEY_SLASH: u8 = 0x35;
    pub const KEY_RSHIFT: u8 = 0x36;
    pub const KEY_LALT: u8 = 0x38;
    pub const KEY_SPACE: u8 = 0x39;
    pub const KEY_CAPSLOCK: u8 = 0x3A;

    pub const KEY_HOME: u8 = 0x47;
    pub const KEY_UP: u8 = 0x48;
    pub const KEY_PAGEUP: u8 = 0x49;
    pub const KEY_LEFT: u8 = 0x4B;
    pub const KEY_RIGHT: u8 = 0x4D;
    pub const KEY_END: u8 = 0x4F;
    pub const KEY_DOWN: u8 = 0x50;
    pub const KEY_PAGEDOWN: u8 = 0x51;
    pub const KEY_INSERT: u8 = 0x52;
    pub const KEY_DELETE: u8 = 0x53;

    pub const KEY_LGUI: u8 = 0x5B;
    pub const KEY_MENU: u8 = 0x5D;
    pub const KEY_RALT: u8 = 0x64;
}

/// Logical key event emitted by `KeymapEngine` toward the shell / active window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub code: u8,
    pub pressed: bool,
}

impl KeyEvent {
    pub const fn down(code: u8) -> Self {
        Self { code, pressed: true }
    }

    pub const fn up(code: u8) -> Self {
        Self { code, pressed: false }
    }
}

/// Fixed-capacity stack buffer of emitted `KeyEvent`s (zero heap allocation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmitBuf {
    events: [KeyEvent; MAX_EMIT_EVENTS],
    len: usize,
}

impl EmitBuf {
    pub const fn new() -> Self {
        Self {
            events: [KeyEvent { code: 0, pressed: false }; MAX_EMIT_EVENTS],
            len: 0,
        }
    }

    #[inline]
    pub fn push(&mut self, ev: KeyEvent) -> bool {
        if self.len < MAX_EMIT_EVENTS {
            self.events[self.len] = ev;
            self.len += 1;
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[KeyEvent] {
        &self.events[..self.len]
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Action bound to a physical scancode on a keymap layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Fall through to the next lower active layer (or raw physical key on base).
    Transparent,
    /// Suppress the key completely (emits nothing).
    None,
    /// Emit a specific logical scancode.
    Key(u8),
    /// Momentarily activate `layer` while the physical key is held (`MO(layer)`).
    MomentaryLayer(u8),
    /// Toggle `layer` on press (`TG(layer)`).
    ToggleLayer(u8),
    /// Dual-role tap-hold key (`MT(hold_key, tap_key)`):
    /// - Released within `< term_ms` without another key pressed -> taps `tap_key`.
    /// - Held `>= term_ms` or chorded with another key -> holds `hold_key`.
    TapHoldKey {
        tap_key: u8,
        hold_key: u8,
        term_ms: u64,
    },
    /// Dual-role tap-hold layer (`LT(hold_layer, tap_key)`):
    /// - Released within `< term_ms` without another key pressed -> taps `tap_key`.
    /// - Held `>= term_ms` or chorded with another key -> momentarily activates `hold_layer`.
    TapHoldLayer {
        tap_key: u8,
        hold_layer: u8,
        term_ms: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LayerBinding {
    physical: u8,
    action: KeyAction,
    used: bool,
}

impl LayerBinding {
    const fn empty() -> Self {
        Self {
            physical: 0,
            action: KeyAction::Transparent,
            used: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layer {
    bindings: [LayerBinding; MAX_BINDINGS_PER_LAYER],
}

impl Layer {
    const fn empty() -> Self {
        Self {
            bindings: [LayerBinding::empty(); MAX_BINDINGS_PER_LAYER],
        }
    }

    fn get(&self, physical: u8) -> KeyAction {
        for b in &self.bindings {
            if b.used && b.physical == physical {
                return b.action;
            }
        }
        KeyAction::Transparent
    }

    fn set(&mut self, physical: u8, action: KeyAction) -> bool {
        if action == KeyAction::Transparent {
            self.clear(physical);
            return true;
        }
        for b in &mut self.bindings {
            if b.used && b.physical == physical {
                b.action = action;
                return true;
            }
        }
        for b in &mut self.bindings {
            if !b.used {
                b.physical = physical;
                b.action = action;
                b.used = true;
                return true;
            }
        }
        false
    }

    fn clear(&mut self, physical: u8) {
        for b in &mut self.bindings {
            if b.used && b.physical == physical {
                b.used = false;
                b.physical = 0;
                b.action = KeyAction::Transparent;
                return;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AppOverride {
    app_id: u32,
    layer: u8,
    used: bool,
}

impl AppOverride {
    const fn empty() -> Self {
        Self {
            app_id: 0,
            layer: 0,
            used: false,
        }
    }
}

/// What a currently-held physical key activated on press, so key-up always
/// releases the exact same logical key or layer regardless of later layer changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeldKind {
    Key(u8),
    Layer(u8),
    Noop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HeldEntry {
    physical: u8,
    kind: HeldKind,
    used: bool,
}

impl HeldEntry {
    const fn empty() -> Self {
        Self {
            physical: 0,
            kind: HeldKind::Noop,
            used: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingHoldTarget {
    Key(u8),
    Layer(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingTapHold {
    physical: u8,
    tap_key: u8,
    hold: PendingHoldTarget,
    pressed_at_ms: u64,
    term_ms: u64,
    used: bool,
}

impl PendingTapHold {
    const fn empty() -> Self {
        Self {
            physical: 0,
            tap_key: 0,
            hold: PendingHoldTarget::Key(0),
            pressed_at_ms: 0,
            term_ms: DEFAULT_TAP_TERM_MS,
            used: false,
        }
    }
}

/// Zero-heap OS-native QMK/home-row keymap engine.
///
/// Layer resolution order (highest priority first):
/// 1. Active momentary or toggled overlay layers (`MAX_LAYERS - 1` down to `0`, skipping `base_layer`)
/// 2. Focused application's override layer (if registered)
/// 3. Configured `base_layer`
/// 4. Physical scancode pass-through
pub struct KeymapEngine {
    layers: [Layer; MAX_LAYERS],
    base_layer: u8,
    /// Reference counts for momentary layer holds (handles multiple keys activating same layer).
    momentary_refs: [u8; MAX_LAYERS],
    /// Bitmask of toggled-on overlay layers.
    toggled_mask: u8,
    /// Per-app layer override table.
    app_overrides: [AppOverride; MAX_APP_OVERRIDES],
    /// Currently focused application ID (from shell/window manager), if any.
    focused_app: Option<u32>,
    /// Active physical -> logical key/layer bindings for stuck-free key-up.
    held: [HeldEntry; MAX_HELD_KEYS],
    /// Undecided tap-hold dual-role keys awaiting release, chord, or timeout.
    pending: [PendingTapHold; MAX_PENDING_TAP_HOLDS],
}

impl KeymapEngine {
    /// Create a clean engine with transparent layers and base layer 0.
    pub const fn new() -> Self {
        Self {
            layers: [Layer::empty(); MAX_LAYERS],
            base_layer: LAYER_BASE,
            momentary_refs: [0; MAX_LAYERS],
            toggled_mask: 0,
            app_overrides: [AppOverride::empty(); MAX_APP_OVERRIDES],
            focused_app: None,
            held: [HeldEntry::empty(); MAX_HELD_KEYS],
            pending: [PendingTapHold::empty(); MAX_PENDING_TAP_HOLDS],
        }
    }

    /// Create an engine pre-populated with SexOS default productivity layers:
    /// - Base layer (`0`):
    ///   - `CapsLock`: tap `< 180 ms` = `Esc`, hold `>= 180 ms` or chord = `LeftCtrl`
    ///   - `RightAlt`: momentary `Nav` layer (`1`)
    /// - `Nav` layer (`1`):
    ///   - `H/J/K/L` -> `Left/Down/Up/Right`
    ///   - `U/O` -> `Home/End`, `I/N` -> `PageUp/PageDown`, `Backspace` -> `Delete`
    pub fn with_default_layers() -> Self {
        let mut eng = Self::new();
        eng.bind(
            LAYER_BASE,
            keys::KEY_CAPSLOCK,
            KeyAction::TapHoldKey {
                tap_key: keys::KEY_ESC,
                hold_key: keys::KEY_LCTRL,
                term_ms: DEFAULT_TAP_TERM_MS,
            },
        );
        eng.bind(
            LAYER_BASE,
            keys::KEY_RALT,
            KeyAction::MomentaryLayer(LAYER_NAV),
        );

        eng.bind(LAYER_NAV, keys::KEY_H, KeyAction::Key(keys::KEY_LEFT));
        eng.bind(LAYER_NAV, keys::KEY_J, KeyAction::Key(keys::KEY_DOWN));
        eng.bind(LAYER_NAV, keys::KEY_K, KeyAction::Key(keys::KEY_UP));
        eng.bind(LAYER_NAV, keys::KEY_L, KeyAction::Key(keys::KEY_RIGHT));
        eng.bind(LAYER_NAV, keys::KEY_U, KeyAction::Key(keys::KEY_HOME));
        eng.bind(LAYER_NAV, keys::KEY_O, KeyAction::Key(keys::KEY_END));
        eng.bind(LAYER_NAV, keys::KEY_I, KeyAction::Key(keys::KEY_PAGEUP));
        eng.bind(LAYER_NAV, keys::KEY_N, KeyAction::Key(keys::KEY_PAGEDOWN));
        eng.bind(LAYER_NAV, keys::KEY_BACKSPACE, KeyAction::Key(keys::KEY_DELETE));
        eng
    }

    /// Bind a physical scancode to an action on `layer`. Returns `false` if
    /// `layer >= MAX_LAYERS` or the layer's binding table is full.
    pub fn bind(&mut self, layer: u8, physical: u8, action: KeyAction) -> bool {
        if (layer as usize) >= MAX_LAYERS {
            return false;
        }
        self.layers[layer as usize].set(physical, action)
    }

    /// Remove a binding on `layer` (reverts to `KeyAction::Transparent`).
    pub fn unbind(&mut self, layer: u8, physical: u8) {
        if (layer as usize) < MAX_LAYERS {
            self.layers[layer as usize].clear(physical);
        }
    }

    /// Set the active base layer index (`0..MAX_LAYERS`).
    pub fn set_base_layer(&mut self, layer: u8) -> bool {
        if (layer as usize) >= MAX_LAYERS {
            return false;
        }
        self.base_layer = layer;
        true
    }

    #[inline]
    pub fn base_layer(&self) -> u8 {
        self.base_layer
    }

    /// Register or update a per-app override layer for `app_id`.
    pub fn set_app_override(&mut self, app_id: u32, layer: u8) -> bool {
        if (layer as usize) >= MAX_LAYERS {
            return false;
        }
        for slot in &mut self.app_overrides {
            if slot.used && slot.app_id == app_id {
                slot.layer = layer;
                return true;
            }
        }
        for slot in &mut self.app_overrides {
            if !slot.used {
                slot.app_id = app_id;
                slot.layer = layer;
                slot.used = true;
                return true;
            }
        }
        false
    }

    /// Remove a per-app override for `app_id`.
    pub fn clear_app_override(&mut self, app_id: u32) {
        for slot in &mut self.app_overrides {
            if slot.used && slot.app_id == app_id {
                slot.used = false;
                slot.app_id = 0;
                slot.layer = 0;
                return;
            }
        }
    }

    /// Notify the engine of the currently focused application ID.
    /// Does not disturb any currently-held keys (their original logical codes
    /// remain tracked in `held` until released).
    pub fn set_focused_app(&mut self, app_id: Option<u32>) {
        self.focused_app = app_id;
    }

    #[inline]
    pub fn focused_app(&self) -> Option<u32> {
        self.focused_app
    }

    /// Return the active per-app override layer for the currently focused app, if any.
    pub fn active_app_override_layer(&self) -> Option<u8> {
        let app = self.focused_app?;
        for slot in &self.app_overrides {
            if slot.used && slot.app_id == app {
                return Some(slot.layer);
            }
        }
        None
    }

    /// Returns whether `layer` is currently active (as base, app override,
    /// momentary hold, or toggled overlay).
    pub fn is_layer_active(&self, layer: u8) -> bool {
        if (layer as usize) >= MAX_LAYERS {
            return false;
        }
        if layer == self.base_layer {
            return true;
        }
        if self.active_app_override_layer() == Some(layer) {
            return true;
        }
        self.momentary_refs[layer as usize] > 0 || (self.toggled_mask & (1u8 << layer)) != 0
    }

    /// Number of currently tracked held physical keys.
    pub fn held_count(&self) -> usize {
        self.held.iter().filter(|e| e.used).count()
    }

    /// Number of currently undecided tap-hold keys.
    pub fn pending_count(&self) -> usize {
        self.pending.iter().filter(|e| e.used).count()
    }

    /// Process a physical key press or release at timestamp `now_ms`.
    pub fn process_key(&mut self, physical: u8, pressed: bool, now_ms: u64) -> EmitBuf {
        let mut out = EmitBuf::new();
        if pressed {
            self.handle_press(physical, now_ms, &mut out);
        } else {
            self.handle_release(physical, now_ms, &mut out);
        }
        out
    }

    /// Advance time to `now_ms`, promoting any pending tap-hold keys whose
    /// tapping term has elapsed into their hold state.
    pub fn tick(&mut self, now_ms: u64) -> EmitBuf {
        let mut out = EmitBuf::new();
        for i in 0..MAX_PENDING_TAP_HOLDS {
            if self.pending[i].used {
                let p = self.pending[i];
                if now_ms.saturating_sub(p.pressed_at_ms) >= p.term_ms {
                    self.pending[i].used = false;
                    self.activate_hold(p.physical, p.hold, &mut out);
                }
            }
        }
        out
    }

    /// Force-release every held key and clear all momentary layers and pending
    /// tap-holds (useful on suspend, VT switch, or device disconnect).
    pub fn release_all(&mut self) -> EmitBuf {
        let mut out = EmitBuf::new();
        for p in &mut self.pending {
            *p = PendingTapHold::empty();
        }
        for h in &mut self.held {
            if h.used {
                if let HeldKind::Key(logical) = h.kind {
                    out.push(KeyEvent::up(logical));
                }
                *h = HeldEntry::empty();
            }
        }
        self.momentary_refs = [0; MAX_LAYERS];
        out
    }

    fn resolve_action(&self, physical: u8) -> KeyAction {
        // 1. Active overlay layers (momentary or toggled), highest index first.
        let mut idx = MAX_LAYERS;
        while idx > 0 {
            idx -= 1;
            let layer = idx as u8;
            if layer == self.base_layer {
                continue;
            }
            let active =
                self.momentary_refs[idx] > 0 || (self.toggled_mask & (1u8 << layer)) != 0;
            if active {
                let action = self.layers[idx].get(physical);
                if action != KeyAction::Transparent {
                    return action;
                }
            }
        }

        // 2. Per-app override layer (if focused app has one).
        if let Some(app_layer) = self.active_app_override_layer() {
            if (app_layer as usize) < MAX_LAYERS && app_layer != self.base_layer {
                let action = self.layers[app_layer as usize].get(physical);
                if action != KeyAction::Transparent {
                    return action;
                }
            }
        }

        // 3. Base layer.
        let base_action = self.layers[self.base_layer as usize].get(physical);
        if base_action != KeyAction::Transparent {
            return base_action;
        }

        // 4. Default pass-through: emit physical scancode as-is.
        KeyAction::Key(physical)
    }

    fn record_held(&mut self, physical: u8, kind: HeldKind) {
        for h in &mut self.held {
            if h.used && h.physical == physical {
                h.kind = kind;
                return;
            }
        }
        for h in &mut self.held {
            if !h.used {
                h.physical = physical;
                h.kind = kind;
                h.used = true;
                return;
            }
        }
    }

    fn is_held(&self, physical: u8) -> bool {
        self.held.iter().any(|h| h.used && h.physical == physical)
    }

    fn is_pending(&self, physical: u8) -> bool {
        self.pending.iter().any(|p| p.used && p.physical == physical)
    }

    fn activate_hold(&mut self, physical: u8, target: PendingHoldTarget, out: &mut EmitBuf) {
        match target {
            PendingHoldTarget::Key(hold_key) => {
                self.record_held(physical, HeldKind::Key(hold_key));
                out.push(KeyEvent::down(hold_key));
            }
            PendingHoldTarget::Layer(hold_layer) => {
                if (hold_layer as usize) < MAX_LAYERS {
                    self.momentary_refs[hold_layer as usize] =
                        self.momentary_refs[hold_layer as usize].saturating_add(1);
                    self.record_held(physical, HeldKind::Layer(hold_layer));
                } else {
                    self.record_held(physical, HeldKind::Noop);
                }
            }
        }
    }

    /// Promote all pending tap-hold keys (other than `excluding_physical`) to their
    /// hold state because another key was pressed while they were held (chording).
    fn promote_pending_for_chord(&mut self, excluding_physical: u8, out: &mut EmitBuf) {
        for i in 0..MAX_PENDING_TAP_HOLDS {
            if self.pending[i].used && self.pending[i].physical != excluding_physical {
                let p = self.pending[i];
                self.pending[i].used = false;
                self.activate_hold(p.physical, p.hold, out);
            }
        }
    }

    fn handle_press(&mut self, physical: u8, now_ms: u64, out: &mut EmitBuf) {
        // Ignore hardware auto-repeat for an already-held physical key so we
        // never double-refcount layers or overwrite the original logical key.
        if self.is_held(physical) {
            return;
        }

        // If this physical key is already pending tap-hold (auto-repeat while held),
        // promote it only if its tapping term has elapsed; otherwise ignore repeat.
        if self.is_pending(physical) {
            for i in 0..MAX_PENDING_TAP_HOLDS {
                if self.pending[i].used && self.pending[i].physical == physical {
                    let p = self.pending[i];
                    if now_ms.saturating_sub(p.pressed_at_ms) >= p.term_ms {
                        self.pending[i].used = false;
                        self.activate_hold(p.physical, p.hold, out);
                    }
                    return;
                }
            }
            return;
        }

        // Chording: pressing any new key while a tap-hold key is pending
        // immediately promotes the pending key to its hold role BEFORE we
        // resolve the new key (so `TapHoldLayer` activates in time for the chord).
        self.promote_pending_for_chord(physical, out);

        let action = self.resolve_action(physical);
        match action {
            KeyAction::Transparent => {
                self.record_held(physical, HeldKind::Key(physical));
                out.push(KeyEvent::down(physical));
            }
            KeyAction::None => {
                self.record_held(physical, HeldKind::Noop);
            }
            KeyAction::Key(logical) => {
                self.record_held(physical, HeldKind::Key(logical));
                out.push(KeyEvent::down(logical));
            }
            KeyAction::MomentaryLayer(layer) => {
                if (layer as usize) < MAX_LAYERS {
                    self.momentary_refs[layer as usize] =
                        self.momentary_refs[layer as usize].saturating_add(1);
                    self.record_held(physical, HeldKind::Layer(layer));
                } else {
                    self.record_held(physical, HeldKind::Noop);
                }
            }
            KeyAction::ToggleLayer(layer) => {
                if (layer as usize) < MAX_LAYERS {
                    self.toggled_mask ^= 1u8 << layer;
                }
                self.record_held(physical, HeldKind::Noop);
            }
            KeyAction::TapHoldKey {
                tap_key,
                hold_key,
                term_ms,
            } => {
                if !self.push_pending(
                    physical,
                    tap_key,
                    PendingHoldTarget::Key(hold_key),
                    now_ms,
                    term_ms,
                ) {
                    // Pending queue full: fall back cleanly to immediate tap key.
                    self.record_held(physical, HeldKind::Key(tap_key));
                    out.push(KeyEvent::down(tap_key));
                }
            }
            KeyAction::TapHoldLayer {
                tap_key,
                hold_layer,
                term_ms,
            } => {
                if !self.push_pending(
                    physical,
                    tap_key,
                    PendingHoldTarget::Layer(hold_layer),
                    now_ms,
                    term_ms,
                ) {
                    self.record_held(physical, HeldKind::Key(tap_key));
                    out.push(KeyEvent::down(tap_key));
                }
            }
        }
    }

    fn push_pending(
        &mut self,
        physical: u8,
        tap_key: u8,
        hold: PendingHoldTarget,
        pressed_at_ms: u64,
        term_ms: u64,
    ) -> bool {
        for slot in &mut self.pending {
            if !slot.used {
                *slot = PendingTapHold {
                    physical,
                    tap_key,
                    hold,
                    pressed_at_ms,
                    term_ms,
                    used: true,
                };
                return true;
            }
        }
        false
    }

    fn handle_release(&mut self, physical: u8, now_ms: u64, out: &mut EmitBuf) {
        // 1. Check undecided tap-hold keys first.
        for i in 0..MAX_PENDING_TAP_HOLDS {
            if self.pending[i].used && self.pending[i].physical == physical {
                let p = self.pending[i];
                self.pending[i] = PendingTapHold::empty();
                let elapsed = now_ms.saturating_sub(p.pressed_at_ms);
                if elapsed < p.term_ms {
                    // Fast tap: emit tap_key down + up.
                    out.push(KeyEvent::down(p.tap_key));
                    out.push(KeyEvent::up(p.tap_key));
                } else {
                    // Released at or past tapping term without an intervening tick():
                    // emit a complete hold pulse for TapHoldKey; TapHoldLayer needs no emit.
                    if let PendingHoldTarget::Key(hold_key) = p.hold {
                        out.push(KeyEvent::down(hold_key));
                        out.push(KeyEvent::up(hold_key));
                    }
                }
                return;
            }
        }

        // 2. Release whatever logical key or layer this physical key activated on press.
        for i in 0..MAX_HELD_KEYS {
            if self.held[i].used && self.held[i].physical == physical {
                let kind = self.held[i].kind;
                self.held[i] = HeldEntry::empty();
                match kind {
                    HeldKind::Key(logical) => {
                        out.push(KeyEvent::up(logical));
                    }
                    HeldKind::Layer(layer) => {
                        if (layer as usize) < MAX_LAYERS {
                            self.momentary_refs[layer as usize] =
                                self.momentary_refs[layer as usize].saturating_sub(1);
                        }
                    }
                    HeldKind::Noop => {}
                }
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_plain_keys() {
        let mut eng = KeymapEngine::with_default_layers();
        let d = eng.process_key(keys::KEY_A, true, 100);
        assert_eq!(d.as_slice(), &[KeyEvent::down(keys::KEY_A)]);
        assert_eq!(eng.held_count(), 1);

        let u = eng.process_key(keys::KEY_A, false, 150);
        assert_eq!(u.as_slice(), &[KeyEvent::up(keys::KEY_A)]);
        assert_eq!(eng.held_count(), 0);
    }

    #[test]
    fn capslock_tap_under_180ms_emits_esc() {
        let mut eng = KeymapEngine::with_default_layers();
        // Press CapsLock at t=100: nothing emitted yet while undecided.
        let d = eng.process_key(keys::KEY_CAPSLOCK, true, 100);
        assert!(d.is_empty());
        assert_eq!(eng.pending_count(), 1);

        // Release at t=279 (179 ms < 180 ms): emits Esc down + up.
        let u = eng.process_key(keys::KEY_CAPSLOCK, false, 279);
        assert_eq!(
            u.as_slice(),
            &[KeyEvent::down(keys::KEY_ESC), KeyEvent::up(keys::KEY_ESC)]
        );
        assert_eq!(eng.pending_count(), 0);
        assert_eq!(eng.held_count(), 0);
    }

    #[test]
    fn capslock_hold_at_180ms_tick_emits_lctrl() {
        let mut eng = KeymapEngine::with_default_layers();
        assert!(eng.process_key(keys::KEY_CAPSLOCK, true, 100).is_empty());

        // Tick at t=279 (179 ms): still pending.
        assert!(eng.tick(279).is_empty());
        assert_eq!(eng.pending_count(), 1);

        // Tick at t=280 (180 ms): promoted to LeftCtrl down.
        let t = eng.tick(280);
        assert_eq!(t.as_slice(), &[KeyEvent::down(keys::KEY_LCTRL)]);
        assert_eq!(eng.pending_count(), 0);
        assert_eq!(eng.held_count(), 1);

        // Release at t=400: LeftCtrl up.
        let u = eng.process_key(keys::KEY_CAPSLOCK, false, 400);
        assert_eq!(u.as_slice(), &[KeyEvent::up(keys::KEY_LCTRL)]);
        assert_eq!(eng.held_count(), 0);
    }

    #[test]
    fn capslock_hold_without_tick_releases_cleanly() {
        let mut eng = KeymapEngine::with_default_layers();
        assert!(eng.process_key(keys::KEY_CAPSLOCK, true, 100).is_empty());
        // Released at t=300 (200 ms >= 180 ms) with no intervening tick():
        let u = eng.process_key(keys::KEY_CAPSLOCK, false, 300);
        assert_eq!(
            u.as_slice(),
            &[KeyEvent::down(keys::KEY_LCTRL), KeyEvent::up(keys::KEY_LCTRL)]
        );
        assert_eq!(eng.pending_count(), 0);
        assert_eq!(eng.held_count(), 0);
    }

    #[test]
    fn capslock_chorded_under_180ms_promotes_to_lctrl_before_chord_key() {
        let mut eng = KeymapEngine::with_default_layers();
        assert!(eng.process_key(keys::KEY_CAPSLOCK, true, 100).is_empty());

        // Press C only 30 ms later: CapsLock immediately becomes LeftCtrl down,
        // followed by C down.
        let chord = eng.process_key(keys::KEY_C, true, 130);
        assert_eq!(
            chord.as_slice(),
            &[KeyEvent::down(keys::KEY_LCTRL), KeyEvent::down(keys::KEY_C)]
        );
        assert_eq!(eng.pending_count(), 0);
        assert_eq!(eng.held_count(), 2);

        // Release in reverse order (CapsLock first, then C): no stuck keys.
        let u1 = eng.process_key(keys::KEY_CAPSLOCK, false, 160);
        assert_eq!(u1.as_slice(), &[KeyEvent::up(keys::KEY_LCTRL)]);
        let u2 = eng.process_key(keys::KEY_C, false, 175);
        assert_eq!(u2.as_slice(), &[KeyEvent::up(keys::KEY_C)]);
        assert_eq!(eng.held_count(), 0);
    }

    #[test]
    fn nav_layer_maps_hjkl_and_never_leaves_stuck_keys_when_layer_released_first() {
        let mut eng = KeymapEngine::with_default_layers();

        // Hold RightAlt -> Nav layer active.
        assert!(eng.process_key(keys::KEY_RALT, true, 10).is_empty());
        assert!(eng.is_layer_active(LAYER_NAV));

        // Press H, J, K, L while Nav is active.
        assert_eq!(
            eng.process_key(keys::KEY_H, true, 20).as_slice(),
            &[KeyEvent::down(keys::KEY_LEFT)]
        );
        assert_eq!(
            eng.process_key(keys::KEY_J, true, 25).as_slice(),
            &[KeyEvent::down(keys::KEY_DOWN)]
        );

        // Release Nav layer key BEFORE releasing H and J!
        assert!(eng.process_key(keys::KEY_RALT, false, 40).is_empty());
        assert!(!eng.is_layer_active(LAYER_NAV));

        // Releasing physical H and J MUST release Left and Down (never H/J, never stuck).
        assert_eq!(
            eng.process_key(keys::KEY_H, false, 50).as_slice(),
            &[KeyEvent::up(keys::KEY_LEFT)]
        );
        assert_eq!(
            eng.process_key(keys::KEY_J, false, 55).as_slice(),
            &[KeyEvent::up(keys::KEY_DOWN)]
        );
        assert_eq!(eng.held_count(), 0);

        // Now H on base layer emits H again.
        assert_eq!(
            eng.process_key(keys::KEY_H, true, 70).as_slice(),
            &[KeyEvent::down(keys::KEY_H)]
        );
        assert_eq!(
            eng.process_key(keys::KEY_H, false, 80).as_slice(),
            &[KeyEvent::up(keys::KEY_H)]
        );
    }

    #[test]
    fn tap_hold_layer_space_nav_tap_and_chord() {
        let mut eng = KeymapEngine::with_default_layers();
        eng.bind(
            LAYER_BASE,
            keys::KEY_SPACE,
            KeyAction::TapHoldLayer {
                tap_key: keys::KEY_SPACE,
                hold_layer: LAYER_NAV,
                term_ms: DEFAULT_TAP_TERM_MS,
            },
        );

        // Quick tap emits Space down + up.
        assert!(eng.process_key(keys::KEY_SPACE, true, 100).is_empty());
        assert_eq!(
            eng.process_key(keys::KEY_SPACE, false, 180).as_slice(),
            &[KeyEvent::down(keys::KEY_SPACE), KeyEvent::up(keys::KEY_SPACE)]
        );

        // Chord Space + K -> activates Nav immediately and emits Up.
        assert!(eng.process_key(keys::KEY_SPACE, true, 200).is_empty());
        assert_eq!(
            eng.process_key(keys::KEY_K, true, 230).as_slice(),
            &[KeyEvent::down(keys::KEY_UP)]
        );
        assert!(eng.is_layer_active(LAYER_NAV));

        // Release Space first, then K: Nav deactivates, Up releases cleanly.
        assert!(eng.process_key(keys::KEY_SPACE, false, 250).is_empty());
        assert!(!eng.is_layer_active(LAYER_NAV));
        assert_eq!(
            eng.process_key(keys::KEY_K, false, 260).as_slice(),
            &[KeyEvent::up(keys::KEY_UP)]
        );
        assert_eq!(eng.held_count(), 0);
    }

    #[test]
    fn per_app_layer_override_and_focus_switch_while_key_held() {
        let mut eng = KeymapEngine::with_default_layers();
        // Layer 2: custom app layer remapping J -> Enter and suppressing Q.
        assert!(eng.bind(LAYER_SYM, keys::KEY_J, KeyAction::Key(keys::KEY_ENTER)));
        assert!(eng.bind(LAYER_SYM, keys::KEY_Q, KeyAction::None));
        assert!(eng.set_app_override(42, LAYER_SYM));

        // Focused on app 7 (no override): J -> J.
        eng.set_focused_app(Some(7));
        assert_eq!(
            eng.process_key(keys::KEY_J, true, 10).as_slice(),
            &[KeyEvent::down(keys::KEY_J)]
        );
        assert_eq!(
            eng.process_key(keys::KEY_J, false, 20).as_slice(),
            &[KeyEvent::up(keys::KEY_J)]
        );

        // Focus app 42: J -> Enter, Q -> suppressed, A -> transparent falls through to A.
        eng.set_focused_app(Some(42));
        assert!(eng.is_layer_active(LAYER_SYM));
        assert!(eng.process_key(keys::KEY_Q, true, 30).is_empty());
        assert!(eng.process_key(keys::KEY_Q, false, 35).is_empty());
        assert_eq!(
            eng.process_key(keys::KEY_A, true, 40).as_slice(),
            &[KeyEvent::down(keys::KEY_A)]
        );
        assert_eq!(
            eng.process_key(keys::KEY_A, false, 45).as_slice(),
            &[KeyEvent::up(keys::KEY_A)]
        );

        // Press J in app 42 (emits Enter down), then switch focus to app 7 BEFORE releasing J.
        assert_eq!(
            eng.process_key(keys::KEY_J, true, 50).as_slice(),
            &[KeyEvent::down(keys::KEY_ENTER)]
        );
        eng.set_focused_app(Some(7));
        assert!(!eng.is_layer_active(LAYER_SYM));
        // Releasing J still emits Enter up — no stuck Enter!
        assert_eq!(
            eng.process_key(keys::KEY_J, false, 60).as_slice(),
            &[KeyEvent::up(keys::KEY_ENTER)]
        );
        assert_eq!(eng.held_count(), 0);
    }

    #[test]
    fn toggle_layer_and_hardware_repeat_and_release_all() {
        let mut eng = KeymapEngine::with_default_layers();
        eng.bind(LAYER_BASE, keys::KEY_MENU, KeyAction::ToggleLayer(LAYER_NAV));

        // Toggle Nav on.
        assert!(eng.process_key(keys::KEY_MENU, true, 10).is_empty());
        assert!(eng.is_layer_active(LAYER_NAV));
        // Hardware repeat on Menu while held must NOT toggle Nav back off.
        assert!(eng.process_key(keys::KEY_MENU, true, 50).is_empty());
        assert!(eng.is_layer_active(LAYER_NAV));
        assert!(eng.process_key(keys::KEY_MENU, false, 80).is_empty());
        assert!(eng.is_layer_active(LAYER_NAV));

        // Press L while Nav toggled on -> Right down.
        assert_eq!(
            eng.process_key(keys::KEY_L, true, 90).as_slice(),
            &[KeyEvent::down(keys::KEY_RIGHT)]
        );
        // Hardware repeat on L does not duplicate held entries.
        assert!(eng.process_key(keys::KEY_L, true, 110).is_empty());
        assert_eq!(eng.held_count(), 1);

        // release_all() cleanly releases Right.
        let flushed = eng.release_all();
        assert_eq!(flushed.as_slice(), &[KeyEvent::up(keys::KEY_RIGHT)]);
        assert_eq!(eng.held_count(), 0);

        // Toggle Nav off.
        assert!(eng.process_key(keys::KEY_MENU, true, 150).is_empty());
        assert!(eng.process_key(keys::KEY_MENU, false, 160).is_empty());
        assert!(!eng.is_layer_active(LAYER_NAV));
    }

    #[test]
    fn base_layer_switch_changes_default_layout() {
        let mut eng = KeymapEngine::new();
        // Layer 3 as an alternate base layout (e.g. Colemak/Dvorak subset: E -> F).
        assert!(eng.bind(LAYER_NUM, keys::KEY_E, KeyAction::Key(keys::KEY_F)));
        assert!(eng.set_base_layer(LAYER_NUM));
        assert_eq!(eng.base_layer(), LAYER_NUM);

        assert_eq!(
            eng.process_key(keys::KEY_E, true, 10).as_slice(),
            &[KeyEvent::down(keys::KEY_F)]
        );
        assert_eq!(
            eng.process_key(keys::KEY_E, false, 20).as_slice(),
            &[KeyEvent::up(keys::KEY_F)]
        );
    }
}
