// SPDX-License-Identifier: GPL-3.0-only
//! OS-native home-row mods / dual-role tap-hold engine, multi-key chord/combo
//! detector, and tap-dance multi-tap counter (`no_std`-compatible, zero heap,
//! fixed-capacity tables).
//!
//! Designed to run both inside `servers/sexinput` on `x86_64-sex.json` and
//! standalone under `rustc --edition=2021 --test` on the host.

/// Maximum dual-role tap-hold bindings supported simultaneously.
pub const MAX_TAP_HOLD_BINDINGS: usize = 16;

/// Maximum simultaneously undecided tap-hold keys.
pub const MAX_PENDING_TAP_HOLDS: usize = 4;

/// Maximum buffered other-key events while a tap-hold key is undecided.
pub const MAX_BUFFERED_EVENTS: usize = 16;

/// Maximum tracked held physical keys for clean stuck-free key-up.
pub const MAX_HELD_KEYS: usize = 24;

/// Maximum registered multi-key chords.
pub const MAX_CHORDS: usize = 24;

/// Maximum physical keys in a single chord definition.
pub const MAX_CHORD_KEYS: usize = 4;

/// Maximum key taps in a chord macro sequence.
pub const MAX_MACRO_LEN: usize = 8;

/// Maximum keys buffered while waiting for a chord window.
pub const MAX_CHORD_PENDING: usize = 8;

/// Maximum simultaneously active held chords.
pub const MAX_ACTIVE_CHORDS: usize = 4;

/// Maximum registered tap-dance bindings.
pub const MAX_TAP_DANCE_BINDINGS: usize = 16;

/// Maximum logical events emitted by a single call or tick.
pub const MAX_EMIT_EVENTS: usize = 32;

/// Default tapping term for home-row mods / dual-role keys (ms).
pub const DEFAULT_TAPPING_TERM_MS: u64 = 200;

/// Default simultaneous chord detection window (ms).
pub const DEFAULT_CHORD_WINDOW_MS: u64 = 45;

/// Default multi-tap window for tap-dance (ms).
pub const DEFAULT_TAP_DANCE_WINDOW_MS: u64 = 220;

/// Logical key event emitted by the chord / tap-hold / tap-dance engines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChordKeyEvent {
    pub code: u8,
    pub pressed: bool,
}

impl ChordKeyEvent {
    #[inline]
    pub const fn down(code: u8) -> Self {
        Self { code, pressed: true }
    }

    #[inline]
    pub const fn up(code: u8) -> Self {
        Self { code, pressed: false }
    }
}

/// Fixed-capacity stack buffer of emitted `ChordKeyEvent`s (zero heap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventBuf {
    events: [ChordKeyEvent; MAX_EMIT_EVENTS],
    len: usize,
}

impl EventBuf {
    pub const fn new() -> Self {
        Self {
            events: [ChordKeyEvent { code: 0, pressed: false }; MAX_EMIT_EVENTS],
            len: 0,
        }
    }

    #[inline]
    pub fn push(&mut self, ev: ChordKeyEvent) -> bool {
        if self.len < MAX_EMIT_EVENTS {
            self.events[self.len] = ev;
            self.len += 1;
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn push_tap(&mut self, code: u8) {
        self.push(ChordKeyEvent::down(code));
        self.push(ChordKeyEvent::up(code));
    }

    #[inline]
    pub fn as_slice(&self) -> &[ChordKeyEvent] {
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

impl Default for EventBuf {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// 1. Home-Row Mods / Dual-Role Tap-Hold Engine (TapHoldState)
// ============================================================================

/// Configuration for home-row mods / dual-role tap-hold behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapHoldConfig {
    /// Default tapping term in milliseconds.
    pub tapping_term_ms: u64,
    /// Permissive hold: if another key is pressed AND released completely
    /// inside an undecided tap-hold key's press span, promote the tap-hold
    /// key to its hold role even before `tapping_term_ms` elapses.
    pub permissive_hold: bool,
    /// Rolling-typing accidental-mod rejection: if another key is pressed
    /// while a tap-hold key is undecided, and the tap-hold key is released
    /// BEFORE that other key is released (interleaved roll) within
    /// `tapping_term_ms`, resolve the tap-hold key as TAP instead of HOLD.
    pub rolling_reject: bool,
    /// Typing-streak guard (ms): if a normal key was pressed within
    /// `prior_idle_ms` before a tap-hold key is pressed, immediately emit the
    /// tap key to prevent accidental modifiers during fast typing. `0` disables.
    pub prior_idle_ms: u64,
}

impl TapHoldConfig {
    pub const fn default_home_row() -> Self {
        Self {
            tapping_term_ms: DEFAULT_TAPPING_TERM_MS,
            permissive_hold: true,
            rolling_reject: true,
            prior_idle_ms: 0,
        }
    }
}

impl Default for TapHoldConfig {
    fn default() -> Self {
        Self::default_home_row()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TapHoldBinding {
    physical: u8,
    tap_key: u8,
    hold_key: u8,
    term_ms: u64,
    used: bool,
}

impl TapHoldBinding {
    const fn empty() -> Self {
        Self {
            physical: 0,
            tap_key: 0,
            hold_key: 0,
            term_ms: DEFAULT_TAPPING_TERM_MS,
            used: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingTapHold {
    physical: u8,
    tap_key: u8,
    hold_key: u8,
    pressed_at_ms: u64,
    term_ms: u64,
    /// True once a nested other key was both pressed and released while this
    /// tap-hold key remained held.
    nested_tap_seen: bool,
    used: bool,
}

impl PendingTapHold {
    const fn empty() -> Self {
        Self {
            physical: 0,
            tap_key: 0,
            hold_key: 0,
            pressed_at_ms: 0,
            term_ms: DEFAULT_TAPPING_TERM_MS,
            nested_tap_seen: false,
            used: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BufferedEvent {
    physical: u8,
    pressed: bool,
    at_ms: u64,
    used: bool,
}

impl BufferedEvent {
    const fn empty() -> Self {
        Self {
            physical: 0,
            pressed: false,
            at_ms: 0,
            used: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HeldKey {
    physical: u8,
    logical: u8,
    used: bool,
}

impl HeldKey {
    const fn empty() -> Self {
        Self {
            physical: 0,
            logical: 0,
            used: false,
        }
    }
}

/// Home-row mods and dual-role tap-hold state machine with configurable
/// tapping term, permissive-hold nested detection, rolling-typing
/// accidental-mod rejection, and optional prior-idle typing-streak protection.
pub struct TapHoldState {
    config: TapHoldConfig,
    bindings: [TapHoldBinding; MAX_TAP_HOLD_BINDINGS],
    pending: [PendingTapHold; MAX_PENDING_TAP_HOLDS],
    pending_len: usize,
    buffered: [BufferedEvent; MAX_BUFFERED_EVENTS],
    buffered_len: usize,
    held: [HeldKey; MAX_HELD_KEYS],
    last_non_mod_press_ms: Option<u64>,
}

impl TapHoldState {
    pub const fn new(config: TapHoldConfig) -> Self {
        Self {
            config,
            bindings: [TapHoldBinding::empty(); MAX_TAP_HOLD_BINDINGS],
            pending: [PendingTapHold::empty(); MAX_PENDING_TAP_HOLDS],
            pending_len: 0,
            buffered: [BufferedEvent::empty(); MAX_BUFFERED_EVENTS],
            buffered_len: 0,
            held: [HeldKey::empty(); MAX_HELD_KEYS],
            last_non_mod_press_ms: None,
        }
    }

    pub const fn config(&self) -> TapHoldConfig {
        self.config
    }

    pub fn set_config(&mut self, config: TapHoldConfig) {
        self.config = config;
    }

    /// Bind a physical key as a dual-role tap-hold key.
    /// If `term_ms` is `None`, uses `config.tapping_term_ms`.
    pub fn bind(
        &mut self,
        physical: u8,
        tap_key: u8,
        hold_key: u8,
        term_ms: Option<u64>,
    ) -> bool {
        let term = term_ms.unwrap_or(self.config.tapping_term_ms);
        for b in &mut self.bindings {
            if b.used && b.physical == physical {
                b.tap_key = tap_key;
                b.hold_key = hold_key;
                b.term_ms = term;
                return true;
            }
        }
        for b in &mut self.bindings {
            if !b.used {
                *b = TapHoldBinding {
                    physical,
                    tap_key,
                    hold_key,
                    term_ms: term,
                    used: true,
                };
                return true;
            }
        }
        false
    }

    /// Remove a tap-hold binding for `physical`.
    pub fn unbind(&mut self, physical: u8) {
        for b in &mut self.bindings {
            if b.used && b.physical == physical {
                *b = TapHoldBinding::empty();
                return;
            }
        }
    }

    #[inline]
    pub fn pending_count(&self) -> usize {
        self.pending_len
    }

    #[inline]
    pub fn held_count(&self) -> usize {
        self.held.iter().filter(|h| h.used).count()
    }

    /// Process a physical key press or release at `now_ms`.
    pub fn process_key(&mut self, physical: u8, pressed: bool, now_ms: u64) -> EventBuf {
        let mut out = EventBuf::new();
        // First promote any pending tap-hold whose tapping term already expired.
        self.promote_expired(now_ms, &mut out);

        if pressed {
            self.handle_press(physical, now_ms, &mut out);
        } else {
            self.handle_release(physical, now_ms, &mut out);
        }
        out
    }

    /// Advance time to `now_ms`, promoting any undecided tap-hold keys whose
    /// tapping term has elapsed into their hold state and flushing buffered keys.
    pub fn tick(&mut self, now_ms: u64) -> EventBuf {
        let mut out = EventBuf::new();
        self.promote_expired(now_ms, &mut out);
        out
    }

    /// Release all held keys and clear pending/buffered state cleanly.
    pub fn release_all(&mut self) -> EventBuf {
        let mut out = EventBuf::new();
        self.pending = [PendingTapHold::empty(); MAX_PENDING_TAP_HOLDS];
        self.pending_len = 0;
        self.buffered = [BufferedEvent::empty(); MAX_BUFFERED_EVENTS];
        self.buffered_len = 0;
        for h in &mut self.held {
            if h.used {
                out.push(ChordKeyEvent::up(h.logical));
                *h = HeldKey::empty();
            }
        }
        out
    }

    fn find_binding(&self, physical: u8) -> Option<TapHoldBinding> {
        for b in &self.bindings {
            if b.used && b.physical == physical {
                return Some(*b);
            }
        }
        None
    }

    fn is_held(&self, physical: u8) -> bool {
        self.held.iter().any(|h| h.used && h.physical == physical)
    }

    fn record_held(&mut self, physical: u8, logical: u8) {
        for h in &mut self.held {
            if h.used && h.physical == physical {
                h.logical = logical;
                return;
            }
        }
        for h in &mut self.held {
            if !h.used {
                *h = HeldKey {
                    physical,
                    logical,
                    used: true,
                };
                return;
            }
        }
    }

    fn take_held(&mut self, physical: u8) -> Option<u8> {
        for h in &mut self.held {
            if h.used && h.physical == physical {
                let logical = h.logical;
                *h = HeldKey::empty();
                return Some(logical);
            }
        }
        None
    }

    fn pending_index(&self, physical: u8) -> Option<usize> {
        for i in 0..self.pending_len {
            if self.pending[i].used && self.pending[i].physical == physical {
                return Some(i);
            }
        }
        None
    }

    fn remove_pending(&mut self, idx: usize) -> PendingTapHold {
        let item = self.pending[idx];
        for i in idx + 1..self.pending_len {
            self.pending[i - 1] = self.pending[i];
        }
        self.pending_len -= 1;
        self.pending[self.pending_len] = PendingTapHold::empty();
        item
    }

    fn push_buffered(&mut self, physical: u8, pressed: bool, at_ms: u64) -> bool {
        if self.buffered_len < MAX_BUFFERED_EVENTS {
            self.buffered[self.buffered_len] = BufferedEvent {
                physical,
                pressed,
                at_ms,
                used: true,
            };
            self.buffered_len += 1;
            true
        } else {
            false
        }
    }

    fn buffered_has_press(&self, physical: u8) -> bool {
        for i in 0..self.buffered_len {
            if self.buffered[i].used
                && self.buffered[i].physical == physical
                && self.buffered[i].pressed
            {
                return true;
            }
        }
        false
    }

    fn emit_raw_event(&mut self, physical: u8, pressed: bool, out: &mut EventBuf) {
        if pressed {
            if !self.is_held(physical) {
                let logical = self
                    .find_binding(physical)
                    .map(|b| b.tap_key)
                    .unwrap_or(physical);
                self.record_held(physical, logical);
                out.push(ChordKeyEvent::down(logical));
            }
        } else if let Some(logical) = self.take_held(physical) {
            out.push(ChordKeyEvent::up(logical));
        }
    }

    /// Flush all buffered events in FIFO order.
    fn flush_buffered(&mut self, out: &mut EventBuf) {
        let count = self.buffered_len;
        let copy = self.buffered;
        self.buffered = [BufferedEvent::empty(); MAX_BUFFERED_EVENTS];
        self.buffered_len = 0;

        for i in 0..count {
            let ev = copy[i];
            if ev.used {
                self.emit_raw_event(ev.physical, ev.pressed, out);
            }
        }
    }

    /// Promote any pending tap-hold keys whose tapping term has elapsed.
    fn promote_expired(&mut self, now_ms: u64, out: &mut EventBuf) {
        let mut promoted_any = false;
        let mut i = 0;
        while i < self.pending_len {
            let p = self.pending[i];
            if now_ms.saturating_sub(p.pressed_at_ms) >= p.term_ms {
                let p = self.remove_pending(i);
                self.record_held(p.physical, p.hold_key);
                out.push(ChordKeyEvent::down(p.hold_key));
                promoted_any = true;
            } else {
                i += 1;
            }
        }
        if promoted_any && self.pending_len == 0 && self.buffered_len > 0 {
            self.flush_buffered(out);
        }
    }

    /// Promote all currently pending tap-hold keys to HOLD and flush buffered events.
    fn promote_all_pending_to_hold(&mut self, out: &mut EventBuf) {
        while self.pending_len > 0 {
            let p = self.remove_pending(0);
            self.record_held(p.physical, p.hold_key);
            out.push(ChordKeyEvent::down(p.hold_key));
        }
        if self.buffered_len > 0 {
            self.flush_buffered(out);
        }
    }

    fn handle_press(&mut self, physical: u8, now_ms: u64, out: &mut EventBuf) {
        // Ignore hardware auto-repeat for an already held or pending key.
        if self.is_held(physical) || self.pending_index(physical).is_some() {
            return;
        }

        if let Some(binding) = self.find_binding(physical) {
            // Prior-idle typing streak guard: if a normal key was pressed very
            // recently, emit the tap key immediately without entering pending.
            if self.config.prior_idle_ms > 0 {
                if let Some(last_ms) = self.last_non_mod_press_ms {
                    if now_ms.saturating_sub(last_ms) < self.config.prior_idle_ms
                        && self.pending_len == 0
                    {
                        self.record_held(physical, binding.tap_key);
                        out.push(ChordKeyEvent::down(binding.tap_key));
                        self.last_non_mod_press_ms = Some(now_ms);
                        return;
                    }
                }
            }

            if self.pending_len < MAX_PENDING_TAP_HOLDS {
                self.pending[self.pending_len] = PendingTapHold {
                    physical,
                    tap_key: binding.tap_key,
                    hold_key: binding.hold_key,
                    pressed_at_ms: now_ms,
                    term_ms: binding.term_ms,
                    nested_tap_seen: false,
                    used: true,
                };
                self.pending_len += 1;
            } else {
                // Pending queue full: fall back cleanly to immediate tap key.
                self.record_held(physical, binding.tap_key);
                out.push(ChordKeyEvent::down(binding.tap_key));
            }
            return;
        }

        // Regular (non-tap-hold) key pressed.
        self.last_non_mod_press_ms = Some(now_ms);

        if self.pending_len > 0 {
            if !self.config.rolling_reject && !self.config.permissive_hold {
                // Eager hold-on-other-key-press mode: promote immediately.
                self.promote_all_pending_to_hold(out);
                self.record_held(physical, physical);
                out.push(ChordKeyEvent::down(physical));
            } else {
                // Buffer the key until we see whether this is a nested tap
                // (permissive hold), a rolling overlap (tap-hold released first),
                // or a tapping-term timeout.
                if !self.push_buffered(physical, true, now_ms) {
                    // Buffer full: promote pending and flush so nothing is lost.
                    self.promote_all_pending_to_hold(out);
                    self.record_held(physical, physical);
                    out.push(ChordKeyEvent::down(physical));
                }
            }
        } else {
            self.record_held(physical, physical);
            out.push(ChordKeyEvent::down(physical));
        }
    }

    fn handle_release(&mut self, physical: u8, now_ms: u64, out: &mut EventBuf) {
        // 1. Releasing an undecided tap-hold key.
        if let Some(idx) = self.pending_index(physical) {
            let p = self.remove_pending(idx);
            let elapsed = now_ms.saturating_sub(p.pressed_at_ms);

            if elapsed >= p.term_ms {
                // Past tapping term: treat as hold pulse, then flush buffered.
                out.push(ChordKeyEvent::down(p.hold_key));
                if self.pending_len == 0 && self.buffered_len > 0 {
                    self.flush_buffered(out);
                }
                out.push(ChordKeyEvent::up(p.hold_key));
            } else if p.nested_tap_seen && self.config.permissive_hold {
                // Nested tap already occurred (should have promoted on inner up,
                // but guard defensively).
                out.push(ChordKeyEvent::down(p.hold_key));
                if self.pending_len == 0 && self.buffered_len > 0 {
                    self.flush_buffered(out);
                }
                out.push(ChordKeyEvent::up(p.hold_key));
            } else {
                // Released before tapping term and before any buffered key was
                // released -> either a clean solo tap OR rolling-typing overlap.
                // Resolve as TAP, then flush any buffered keys if no other
                // tap-hold keys remain pending!
                out.push_tap(p.tap_key);
                if self.pending_len == 0 && self.buffered_len > 0 {
                    self.flush_buffered(out);
                }
            }
            return;
        }

        // 2. Releasing a key while one or more tap-hold keys are still pending.
        if self.pending_len > 0 {
            if self.buffered_has_press(physical) {
                // This key was pressed AND released completely inside the
                // pending tap-hold key(s)' press span -> nested tap!
                let _ = self.push_buffered(physical, false, now_ms);
                if self.config.permissive_hold {
                    // Permissive hold: promote all pending tap-hold keys to HOLD
                    // and flush the buffered press+release under the modifier!
                    self.promote_all_pending_to_hold(out);
                } else {
                    for i in 0..self.pending_len {
                        self.pending[i].nested_tap_seen = true;
                    }
                }
                return;
            }
        }

        // 3. Releasing an already-held key (whether normal or promoted hold).
        if let Some(logical) = self.take_held(physical) {
            out.push(ChordKeyEvent::up(logical));
        }
    }
}

// ============================================================================
// 2. Multi-Key Chord & Combo Detector (ChordDetector)
// ============================================================================

/// Action emitted when a simultaneous multi-key chord is recognized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordAction {
    /// Emit a virtual keycode down while the chord is held, and up on release.
    VirtualKey(u8),
    /// Emit a modifier+key tap (e.g. Ctrl+C) immediately on chord match.
    ModKey { modifier: u8, key: u8 },
    /// Emit a fixed macro sequence of key taps immediately on chord match.
    Macro {
        keys: [u8; MAX_MACRO_LEN],
        len: u8,
    },
}

impl ChordAction {
    pub const fn macro_from_slice(slice: &[u8]) -> Self {
        let mut keys = [0u8; MAX_MACRO_LEN];
        let len = if slice.len() > MAX_MACRO_LEN {
            MAX_MACRO_LEN
        } else {
            slice.len()
        };
        let mut i = 0;
        while i < len {
            keys[i] = slice[i];
            i += 1;
        }
        Self::Macro {
            keys,
            len: len as u8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChordDef {
    keys: [u8; MAX_CHORD_KEYS],
    key_count: u8,
    action: ChordAction,
    window_ms: u64,
    used: bool,
}

impl ChordDef {
    const fn empty() -> Self {
        Self {
            keys: [0; MAX_CHORD_KEYS],
            key_count: 0,
            action: ChordAction::VirtualKey(0),
            window_ms: DEFAULT_CHORD_WINDOW_MS,
            used: false,
        }
    }

    fn contains(&self, key: u8) -> bool {
        for i in 0..self.key_count as usize {
            if self.keys[i] == key {
                return true;
            }
        }
        false
    }

    /// Returns true if every key in `set[..set_len]` is contained in this chord.
    fn is_superset_of(&self, set: &[u8]) -> bool {
        if (self.key_count as usize) < set.len() {
            return false;
        }
        for &k in set {
            if !self.contains(k) {
                return false;
            }
        }
        true
    }

    /// Returns true if this chord's key set exactly equals `set` (order-independent).
    fn exact_match(&self, set: &[u8]) -> bool {
        (self.key_count as usize) == set.len() && self.is_superset_of(set)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingChordKey {
    physical: u8,
    pressed_at_ms: u64,
    used: bool,
}

impl PendingChordKey {
    const fn empty() -> Self {
        Self {
            physical: 0,
            pressed_at_ms: 0,
            used: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveChord {
    keys: [u8; MAX_CHORD_KEYS],
    key_count: u8,
    /// Bitmask of keys in `keys[..key_count]` that are still physically down.
    down_mask: u8,
    /// Virtual keycode to release when the chord ends (for `VirtualKey`), if any.
    virtual_key: Option<u8>,
    used: bool,
}

impl ActiveChord {
    const fn empty() -> Self {
        Self {
            keys: [0; MAX_CHORD_KEYS],
            key_count: 0,
            down_mask: 0,
            virtual_key: None,
            used: false,
        }
    }
}

/// Simultaneous multi-key chord and combo detector.
///
/// Keys participating in any registered chord are held for up to `window_ms`.
/// When all keys of a chord arrive within the window (in any order), the raw
/// keys are suppressed and the chord's `VirtualKey`, `ModKey`, or `Macro`
/// fires. If the window expires or a non-matching key arrives, buffered keys
/// flush cleanly in press order.
pub struct ChordDetector {
    default_window_ms: u64,
    chords: [ChordDef; MAX_CHORDS],
    pending: [PendingChordKey; MAX_CHORD_PENDING],
    pending_len: usize,
    active: [ActiveChord; MAX_ACTIVE_CHORDS],
}

impl ChordDetector {
    pub const fn new(default_window_ms: u64) -> Self {
        Self {
            default_window_ms,
            chords: [ChordDef::empty(); MAX_CHORDS],
            pending: [PendingChordKey::empty(); MAX_CHORD_PENDING],
            pending_len: 0,
            active: [ActiveChord::empty(); MAX_ACTIVE_CHORDS],
        }
    }

    /// Register a chord of 2..=4 physical keys. Returns `false` if invalid or full.
    pub fn add_chord(
        &mut self,
        keys: &[u8],
        action: ChordAction,
        window_ms: Option<u64>,
    ) -> bool {
        if keys.len() < 2 || keys.len() > MAX_CHORD_KEYS {
            return false;
        }
        // Reject duplicate keys inside a single chord definition.
        for i in 0..keys.len() {
            for j in (i + 1)..keys.len() {
                if keys[i] == keys[j] {
                    return false;
                }
            }
        }
        let mut arr = [0u8; MAX_CHORD_KEYS];
        let mut i = 0;
        while i < keys.len() {
            arr[i] = keys[i];
            i += 1;
        }
        let win = window_ms.unwrap_or(self.default_window_ms);
        for slot in &mut self.chords {
            if !slot.used {
                *slot = ChordDef {
                    keys: arr,
                    key_count: keys.len() as u8,
                    action,
                    window_ms: win,
                    used: true,
                };
                return true;
            }
        }
        false
    }

    #[inline]
    pub fn pending_count(&self) -> usize {
        self.pending_len
    }

    #[inline]
    pub fn active_chord_count(&self) -> usize {
        self.active.iter().filter(|a| a.used).count()
    }

    /// Process a physical key press or release at `now_ms`.
    pub fn process_key(&mut self, physical: u8, pressed: bool, now_ms: u64) -> EventBuf {
        let mut out = EventBuf::new();
        self.flush_if_expired(now_ms, &mut out);

        if pressed {
            self.handle_press(physical, now_ms, &mut out);
        } else {
            self.handle_release(physical, &mut out);
        }
        out
    }

    /// Advance time to `now_ms`, firing a matched chord that was waiting for a
    /// larger superset, or flushing expired non-matching buffered keys.
    pub fn tick(&mut self, now_ms: u64) -> EventBuf {
        let mut out = EventBuf::new();
        self.flush_if_expired(now_ms, &mut out);
        out
    }

    /// Reset all pending and active chords, releasing any held virtual keys.
    pub fn release_all(&mut self) -> EventBuf {
        let mut out = EventBuf::new();
        self.pending = [PendingChordKey::empty(); MAX_CHORD_PENDING];
        self.pending_len = 0;
        for a in &mut self.active {
            if a.used {
                if let Some(vk) = a.virtual_key {
                    out.push(ChordKeyEvent::up(vk));
                }
                *a = ActiveChord::empty();
            }
        }
        out
    }

    fn key_in_any_chord(&self, physical: u8) -> bool {
        self.chords.iter().any(|c| c.used && c.contains(physical))
    }

    fn pending_keys_slice(&self, buf: &mut [u8; MAX_CHORD_PENDING]) -> usize {
        for i in 0..self.pending_len {
            buf[i] = self.pending[i].physical;
        }
        self.pending_len
    }

    fn max_window_for_pending(&self) -> u64 {
        let mut keys = [0u8; MAX_CHORD_PENDING];
        let len = self.pending_keys_slice(&mut keys);
        let slice = &keys[..len];
        let mut win = 0u64;
        for c in &self.chords {
            if c.used && c.is_superset_of(slice) && c.window_ms > win {
                win = c.window_ms;
            }
        }
        if win == 0 {
            self.default_window_ms
        } else {
            win
        }
    }

    fn find_exact_match(&self, slice: &[u8]) -> Option<usize> {
        for (idx, c) in self.chords.iter().enumerate() {
            if c.used && c.exact_match(slice) {
                return Some(idx);
            }
        }
        None
    }

    fn has_strict_superset(&self, slice: &[u8]) -> bool {
        self.chords
            .iter()
            .any(|c| c.used && (c.key_count as usize) > slice.len() && c.is_superset_of(slice))
    }

    fn has_any_superset(&self, slice: &[u8]) -> bool {
        self.chords
            .iter()
            .any(|c| c.used && c.is_superset_of(slice))
    }

    fn fire_chord(&mut self, chord_idx: usize, out: &mut EventBuf) {
        let def = self.chords[chord_idx];
        self.pending = [PendingChordKey::empty(); MAX_CHORD_PENDING];
        self.pending_len = 0;

        let down_mask = ((1u16 << def.key_count) - 1) as u8;
        let virtual_key = match def.action {
            ChordAction::VirtualKey(vk) => {
                out.push(ChordKeyEvent::down(vk));
                Some(vk)
            }
            ChordAction::ModKey { modifier, key } => {
                out.push(ChordKeyEvent::down(modifier));
                out.push(ChordKeyEvent::down(key));
                out.push(ChordKeyEvent::up(key));
                out.push(ChordKeyEvent::up(modifier));
                None
            }
            ChordAction::Macro { keys, len } => {
                for i in 0..(len as usize).min(MAX_MACRO_LEN) {
                    out.push_tap(keys[i]);
                }
                None
            }
        };

        for slot in &mut self.active {
            if !slot.used {
                *slot = ActiveChord {
                    keys: def.keys,
                    key_count: def.key_count,
                    down_mask,
                    virtual_key,
                    used: true,
                };
                return;
            }
        }
    }

    fn flush_pending_as_raw(&mut self, out: &mut EventBuf) {
        for i in 0..self.pending_len {
            if self.pending[i].used {
                out.push(ChordKeyEvent::down(self.pending[i].physical));
            }
        }
        self.pending = [PendingChordKey::empty(); MAX_CHORD_PENDING];
        self.pending_len = 0;
    }

    fn flush_if_expired(&mut self, now_ms: u64, out: &mut EventBuf) {
        if self.pending_len == 0 {
            return;
        }
        let first_ms = self.pending[0].pressed_at_ms;
        let win = self.max_window_for_pending();
        if now_ms.saturating_sub(first_ms) >= win {
            let mut keys = [0u8; MAX_CHORD_PENDING];
            let len = self.pending_keys_slice(&mut keys);
            if let Some(idx) = self.find_exact_match(&keys[..len]) {
                self.fire_chord(idx, out);
            } else {
                self.flush_pending_as_raw(out);
            }
        }
    }

    fn handle_press(&mut self, physical: u8, now_ms: u64, out: &mut EventBuf) {
        // Ignore auto-repeat if already pending or part of an active chord.
        for i in 0..self.pending_len {
            if self.pending[i].physical == physical {
                return;
            }
        }
        for a in &self.active {
            if a.used {
                for i in 0..a.key_count as usize {
                    if a.keys[i] == physical && (a.down_mask & (1u8 << i)) != 0 {
                        return;
                    }
                }
            }
        }

        if self.pending_len == 0 {
            if self.key_in_any_chord(physical) {
                self.pending[0] = PendingChordKey {
                    physical,
                    pressed_at_ms: now_ms,
                    used: true,
                };
                self.pending_len = 1;
            } else {
                out.push(ChordKeyEvent::down(physical));
            }
            return;
        }

        // Check if adding `physical` to pending keeps a valid chord prefix/match.
        let mut candidate = [0u8; MAX_CHORD_PENDING];
        let cur_len = self.pending_keys_slice(&mut candidate);
        if cur_len < MAX_CHORD_PENDING {
            candidate[cur_len] = physical;
            let new_len = cur_len + 1;
            let cand_slice = &candidate[..new_len];

            if self.has_any_superset(cand_slice) {
                self.pending[self.pending_len] = PendingChordKey {
                    physical,
                    pressed_at_ms: now_ms,
                    used: true,
                };
                self.pending_len += 1;

                // If we have an exact match AND no larger superset chord exists,
                // fire immediately with zero extra latency!
                if let Some(idx) = self.find_exact_match(cand_slice) {
                    if !self.has_strict_superset(cand_slice) {
                        self.fire_chord(idx, out);
                    }
                }
                return;
            }
        }

        // Adding `physical` does not match any chord. First check if the
        // existing pending keys already formed an exact chord (waiting for a
        // superset); if so, fire it, otherwise flush raw keys.
        if let Some(idx) = self.find_exact_match(&candidate[..cur_len]) {
            self.fire_chord(idx, out);
        } else {
            self.flush_pending_as_raw(out);
        }

        // Now process the new key itself.
        if self.key_in_any_chord(physical) {
            self.pending[0] = PendingChordKey {
                physical,
                pressed_at_ms: now_ms,
                used: true,
            };
            self.pending_len = 1;
        } else {
            out.push(ChordKeyEvent::down(physical));
        }
    }

    fn handle_release(&mut self, physical: u8, out: &mut EventBuf) {
        // 1. Check active chords: suppress raw key-up for consumed chord keys.
        for a in &mut self.active {
            if a.used {
                for i in 0..a.key_count as usize {
                    if a.keys[i] == physical && (a.down_mask & (1u8 << i)) != 0 {
                        a.down_mask &= !(1u8 << i);
                        // For VirtualKey chords, release the virtual key as soon as
                        // the first chord key lifts (standard QMK combo release).
                        if let Some(vk) = a.virtual_key.take() {
                            out.push(ChordKeyEvent::up(vk));
                        }
                        if a.down_mask == 0 {
                            *a = ActiveChord::empty();
                        }
                        return;
                    }
                }
            }
        }

        // 2. Check if the released key was buffered in pending.
        let mut was_pending = false;
        for i in 0..self.pending_len {
            if self.pending[i].physical == physical {
                was_pending = true;
                break;
            }
        }
        if was_pending {
            let mut keys = [0u8; MAX_CHORD_PENDING];
            let len = self.pending_keys_slice(&mut keys);
            if let Some(idx) = self.find_exact_match(&keys[..len]) {
                // Pending set was an exact match (waiting for a 3+ key superset)
                // and a key just lifted -> fire the matched chord, then process
                // the release against the newly-active chord!
                self.fire_chord(idx, out);
                self.handle_release(physical, out);
            } else {
                self.flush_pending_as_raw(out);
                out.push(ChordKeyEvent::up(physical));
            }
            return;
        }

        // 3. Plain key release pass-through.
        out.push(ChordKeyEvent::up(physical));
    }
}

// ============================================================================
// 3. Tap-Dance Multi-Tap Counter (TapDanceEngine)
// ============================================================================

/// Multi-tap binding for a single physical key (single / double / triple tap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapDanceBinding {
    pub physical: u8,
    pub single_tap: u8,
    pub double_tap: u8,
    pub triple_tap: Option<u8>,
    pub window_ms: u64,
    used: bool,
}

impl TapDanceBinding {
    const fn empty() -> Self {
        Self {
            physical: 0,
            single_tap: 0,
            double_tap: 0,
            triple_tap: None,
            window_ms: DEFAULT_TAP_DANCE_WINDOW_MS,
            used: false,
        }
    }

    #[inline]
    fn max_taps(&self) -> u8 {
        if self.triple_tap.is_some() {
            3
        } else {
            2
        }
    }

    fn key_for_count(&self, count: u8) -> u8 {
        match count {
            1 => self.single_tap,
            2 => self.double_tap,
            _ => self.triple_tap.unwrap_or(self.double_tap),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveTapDance {
    binding_idx: usize,
    physical: u8,
    tap_count: u8,
    is_down: bool,
    last_event_ms: u64,
    window_ms: u64,
}

/// Tap-dance multi-tap counter (single / double / triple tap actions).
pub struct TapDanceEngine {
    default_window_ms: u64,
    bindings: [TapDanceBinding; MAX_TAP_DANCE_BINDINGS],
    active: Option<ActiveTapDance>,
}

impl TapDanceEngine {
    pub const fn new(default_window_ms: u64) -> Self {
        Self {
            default_window_ms,
            bindings: [TapDanceBinding::empty(); MAX_TAP_DANCE_BINDINGS],
            active: None,
        }
    }

    /// Bind a physical key to single, double, and optional triple tap outputs.
    pub fn bind(
        &mut self,
        physical: u8,
        single_tap: u8,
        double_tap: u8,
        triple_tap: Option<u8>,
        window_ms: Option<u64>,
    ) -> bool {
        let win = window_ms.unwrap_or(self.default_window_ms);
        for b in &mut self.bindings {
            if b.used && b.physical == physical {
                b.single_tap = single_tap;
                b.double_tap = double_tap;
                b.triple_tap = triple_tap;
                b.window_ms = win;
                return true;
            }
        }
        for b in &mut self.bindings {
            if !b.used {
                *b = TapDanceBinding {
                    physical,
                    single_tap,
                    double_tap,
                    triple_tap,
                    window_ms: win,
                    used: true,
                };
                return true;
            }
        }
        false
    }

    #[inline]
    pub fn active_tap_count(&self) -> u8 {
        self.active.map(|a| a.tap_count).unwrap_or(0)
    }

    /// Process a physical key press or release at `now_ms`.
    pub fn process_key(&mut self, physical: u8, pressed: bool, now_ms: u64) -> EventBuf {
        let mut out = EventBuf::new();
        self.commit_if_expired(now_ms, &mut out);

        if let Some(binding_idx) = self.find_binding(physical) {
            if pressed {
                // If another tap-dance key was active, commit it first.
                if let Some(act) = self.active {
                    if act.physical != physical {
                        self.commit_active(&mut out);
                    }
                }
                match &mut self.active {
                    Some(act) if act.physical == physical => {
                        if !act.is_down {
                            act.is_down = true;
                            act.tap_count = act.tap_count.saturating_add(1);
                            act.last_event_ms = now_ms;
                        }
                    }
                    _ => {
                        let win = self.bindings[binding_idx].window_ms;
                        self.active = Some(ActiveTapDance {
                            binding_idx,
                            physical,
                            tap_count: 1,
                            is_down: true,
                            last_event_ms: now_ms,
                            window_ms: win,
                        });
                    }
                }
            } else if let Some(act) = &mut self.active {
                if act.physical == physical && act.is_down {
                    act.is_down = false;
                    act.last_event_ms = now_ms;
                    let max_taps = self.bindings[act.binding_idx].max_taps();
                    if act.tap_count >= max_taps {
                        // Reached max configured tap count: commit immediately!
                        self.commit_active(&mut out);
                    }
                }
            }
            return out;
        }

        // Non-tap-dance key pressed: immediately commit any pending tap-dance
        // so typing never stalls or reorders.
        if pressed && self.active.is_some() {
            self.commit_active(&mut out);
        }
        out.push(ChordKeyEvent {
            code: physical,
            pressed,
        });
        out
    }

    /// Advance time to `now_ms`, committing any pending tap-dance whose
    /// multi-tap window has elapsed.
    pub fn tick(&mut self, now_ms: u64) -> EventBuf {
        let mut out = EventBuf::new();
        self.commit_if_expired(now_ms, &mut out);
        out
    }

    /// Reset pending tap-dance state.
    pub fn reset(&mut self) {
        self.active = None;
    }

    fn find_binding(&self, physical: u8) -> Option<usize> {
        for (idx, b) in self.bindings.iter().enumerate() {
            if b.used && b.physical == physical {
                return Some(idx);
            }
        }
        None
    }

    fn commit_active(&mut self, out: &mut EventBuf) {
        if let Some(act) = self.active.take() {
            let b = self.bindings[act.binding_idx];
            if act.tap_count > 0 {
                out.push_tap(b.key_for_count(act.tap_count));
            }
        }
    }

    fn commit_if_expired(&mut self, now_ms: u64, out: &mut EventBuf) {
        if let Some(act) = self.active {
            if !act.is_down && now_ms.saturating_sub(act.last_event_ms) >= act.window_ms {
                self.commit_active(out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_ESC: u8 = 0x01;
    const KEY_TAB: u8 = 0x0F;
    const KEY_Q: u8 = 0x10;
    const KEY_W: u8 = 0x11;
    const KEY_E: u8 = 0x12;
    const KEY_LCTRL: u8 = 0x1D;
    const KEY_A: u8 = 0x1E;
    const KEY_S: u8 = 0x1F;
    const KEY_D: u8 = 0x20;
    const KEY_F: u8 = 0x21;
    const KEY_J: u8 = 0x24;
    const KEY_K: u8 = 0x25;
    const KEY_L: u8 = 0x26;
    const KEY_LSHIFT: u8 = 0x2A;
    const KEY_C: u8 = 0x2E;
    const KEY_LALT: u8 = 0x38;
    const KEY_SPACE: u8 = 0x39;
    const KEY_LGUI: u8 = 0x5B;
    const KEY_BACKSPACE: u8 = 0x0E;
    const KEY_ENTER: u8 = 0x1C;

    #[test]
    fn tap_hold_quick_tap_vs_timeout_hold() {
        let mut th = TapHoldState::new(TapHoldConfig::default_home_row());
        assert!(th.bind(KEY_A, KEY_A, KEY_LGUI, Some(200)));

        // Quick tap: 120 ms < 200 ms -> emits tap key A down+up.
        assert!(th.process_key(KEY_A, true, 100).is_empty());
        assert_eq!(th.pending_count(), 1);
        let up = th.process_key(KEY_A, false, 220);
        assert_eq!(
            up.as_slice(),
            &[ChordKeyEvent::down(KEY_A), ChordKeyEvent::up(KEY_A)]
        );
        assert_eq!(th.pending_count(), 0);
        assert_eq!(th.held_count(), 0);

        // Hold past tapping term: tick at 200 ms -> emits LGui down.
        assert!(th.process_key(KEY_A, true, 500).is_empty());
        assert!(th.tick(699).is_empty());
        let promoted = th.tick(700);
        assert_eq!(promoted.as_slice(), &[ChordKeyEvent::down(KEY_LGUI)]);
        assert_eq!(th.pending_count(), 0);
        assert_eq!(th.held_count(), 1);

        // Release emits LGui up.
        let rel = th.process_key(KEY_A, false, 800);
        assert_eq!(rel.as_slice(), &[ChordKeyEvent::up(KEY_LGUI)]);
        assert_eq!(th.held_count(), 0);
    }

    #[test]
    fn permissive_hold_nested_tap_activates_modifier_under_tapping_term() {
        let mut th = TapHoldState::new(TapHoldConfig::default_home_row());
        assert!(th.bind(KEY_F, KEY_F, KEY_LCTRL, Some(200)));

        // Press F (home-row Ctrl) at t=100, then press+release C inside F's hold at t=130..160.
        assert!(th.process_key(KEY_F, true, 100).is_empty());
        assert!(th.process_key(KEY_C, true, 130).is_empty());

        // C releases while F is still held -> permissive hold emits Ctrl down, C down, C up.
        let nested = th.process_key(KEY_C, false, 160);
        assert_eq!(
            nested.as_slice(),
            &[
                ChordKeyEvent::down(KEY_LCTRL),
                ChordKeyEvent::down(KEY_C),
                ChordKeyEvent::up(KEY_C),
            ]
        );
        assert_eq!(th.pending_count(), 0);
        assert_eq!(th.held_count(), 1);

        // Release F at t=190 -> Ctrl up.
        let rel = th.process_key(KEY_F, false, 190);
        assert_eq!(rel.as_slice(), &[ChordKeyEvent::up(KEY_LCTRL)]);
        assert_eq!(th.held_count(), 0);
    }

    #[test]
    fn rolling_typing_accidental_mod_rejection() {
        let mut th = TapHoldState::new(TapHoldConfig::default_home_row());
        assert!(th.bind(KEY_A, KEY_A, KEY_LGUI, Some(200)));

        // Fast rolling typing: press A at t=100, press S at t=130, release A at t=155 (before S!).
        assert!(th.process_key(KEY_A, true, 100).is_empty());
        assert!(th.process_key(KEY_S, true, 130).is_empty());

        // A lifts before S lifts and within tapping term -> MUST emit A tap + S down (NO LGui!).
        let roll = th.process_key(KEY_A, false, 155);
        assert_eq!(
            roll.as_slice(),
            &[
                ChordKeyEvent::down(KEY_A),
                ChordKeyEvent::up(KEY_A),
                ChordKeyEvent::down(KEY_S),
            ]
        );
        assert_eq!(th.pending_count(), 0);
        assert_eq!(th.held_count(), 1);

        // S lifts at t=190 -> S up.
        let s_up = th.process_key(KEY_S, false, 190);
        assert_eq!(s_up.as_slice(), &[ChordKeyEvent::up(KEY_S)]);
        assert_eq!(th.held_count(), 0);
    }

    #[test]
    fn prior_idle_typing_streak_bypasses_tap_hold_delay() {
        let mut cfg = TapHoldConfig::default_home_row();
        cfg.prior_idle_ms = 120;
        let mut th = TapHoldState::new(cfg);
        assert!(th.bind(KEY_D, KEY_D, KEY_LSHIFT, Some(200)));

        // Type E at t=100..130.
        assert_eq!(
            th.process_key(KEY_E, true, 100).as_slice(),
            &[ChordKeyEvent::down(KEY_E)]
        );
        assert_eq!(
            th.process_key(KEY_E, false, 130).as_slice(),
            &[ChordKeyEvent::up(KEY_E)]
        );

        // Press D only 60 ms after E (< 120 ms prior_idle_ms): emits D immediately!
        assert_eq!(
            th.process_key(KEY_D, true, 160).as_slice(),
            &[ChordKeyEvent::down(KEY_D)]
        );
        assert_eq!(th.pending_count(), 0);
        assert_eq!(
            th.process_key(KEY_D, false, 200).as_slice(),
            &[ChordKeyEvent::up(KEY_D)]
        );

        // Wait 200 ms (> 120 ms prior_idle_ms): pressing D now enters pending tap-hold.
        assert!(th.process_key(KEY_D, true, 400).is_empty());
        assert_eq!(th.pending_count(), 1);
        assert_eq!(
            th.tick(600).as_slice(),
            &[ChordKeyEvent::down(KEY_LSHIFT)]
        );
        assert_eq!(
            th.process_key(KEY_D, false, 650).as_slice(),
            &[ChordKeyEvent::up(KEY_LSHIFT)]
        );
    }

    #[test]
    fn chord_detector_simultaneous_two_key_virtual_key_any_order() {
        let mut cd = ChordDetector::new(45);
        assert!(cd.add_chord(&[KEY_J, KEY_K], ChordAction::VirtualKey(KEY_ESC), None));

        // Press K then J within 20 ms (reverse order of definition).
        assert!(cd.process_key(KEY_K, true, 100).is_empty());
        assert_eq!(cd.pending_count(), 1);

        let fired = cd.process_key(KEY_J, true, 120);
        assert_eq!(fired.as_slice(), &[ChordKeyEvent::down(KEY_ESC)]);
        assert_eq!(cd.pending_count(), 0);
        assert_eq!(cd.active_chord_count(), 1);

        // Releasing first key releases virtual Esc; releasing second key is suppressed cleanly.
        let r1 = cd.process_key(KEY_K, false, 160);
        assert_eq!(r1.as_slice(), &[ChordKeyEvent::up(KEY_ESC)]);
        let r2 = cd.process_key(KEY_J, false, 170);
        assert!(r2.is_empty());
        assert_eq!(cd.active_chord_count(), 0);
    }

    #[test]
    fn chord_detector_window_expiry_flushes_raw_keys() {
        let mut cd = ChordDetector::new(40);
        assert!(cd.add_chord(&[KEY_J, KEY_K], ChordAction::VirtualKey(KEY_ESC), None));

        // Press J at t=100, then wait 50 ms (>= 40 ms) before pressing K.
        assert!(cd.process_key(KEY_J, true, 100).is_empty());
        let flushed = cd.tick(140);
        assert_eq!(flushed.as_slice(), &[ChordKeyEvent::down(KEY_J)]);

        // Now K is buffered fresh and released at t=160 -> K down + K up.
        assert!(cd.process_key(KEY_K, true, 150).is_empty());
        let k_rel = cd.process_key(KEY_K, false, 160);
        assert_eq!(
            k_rel.as_slice(),
            &[ChordKeyEvent::down(KEY_K), ChordKeyEvent::up(KEY_K)]
        );
        assert_eq!(
            cd.process_key(KEY_J, false, 170).as_slice(),
            &[ChordKeyEvent::up(KEY_J)]
        );
    }

    #[test]
    fn chord_detector_macro_and_superset_disambiguation() {
        let mut cd = ChordDetector::new(50);
        assert!(cd.add_chord(
            &[KEY_D, KEY_F],
            ChordAction::VirtualKey(KEY_BACKSPACE),
            None
        ));
        assert!(cd.add_chord(
            &[KEY_D, KEY_F, KEY_SPACE],
            ChordAction::macro_from_slice(&[KEY_TAB, KEY_ENTER]),
            None
        ));

        // 3-key superset chord fires macro immediately on 3rd key.
        assert!(cd.process_key(KEY_D, true, 100).is_empty());
        // D+F waits because D+F+Space superset exists.
        assert!(cd.process_key(KEY_F, true, 110).is_empty());
        let macro_out = cd.process_key(KEY_SPACE, true, 125);
        assert_eq!(
            macro_out.as_slice(),
            &[
                ChordKeyEvent::down(KEY_TAB),
                ChordKeyEvent::up(KEY_TAB),
                ChordKeyEvent::down(KEY_ENTER),
                ChordKeyEvent::up(KEY_ENTER),
            ]
        );
        // Releasing all 3 keys emits nothing.
        assert!(cd.process_key(KEY_D, false, 150).is_empty());
        assert!(cd.process_key(KEY_F, false, 155).is_empty());
        assert!(cd.process_key(KEY_SPACE, false, 160).is_empty());

        // 2-key subset chord fires once window elapses without Space.
        assert!(cd.process_key(KEY_D, true, 300).is_empty());
        assert!(cd.process_key(KEY_F, true, 310).is_empty());
        let sub_out = cd.tick(350);
        assert_eq!(sub_out.as_slice(), &[ChordKeyEvent::down(KEY_BACKSPACE)]);
        assert_eq!(
            cd.process_key(KEY_D, false, 380).as_slice(),
            &[ChordKeyEvent::up(KEY_BACKSPACE)]
        );
        assert!(cd.process_key(KEY_F, false, 390).is_empty());
    }

    #[test]
    fn tap_dance_single_double_triple_and_interrupt() {
        let mut td = TapDanceEngine::new(200);
        assert!(td.bind(KEY_Q, KEY_Q, KEY_W, Some(KEY_E), None));
        assert!(td.bind(KEY_L, KEY_L, KEY_ENTER, None, None));

        // Single tap on Q: waits for window, then commits Q.
        assert!(td.process_key(KEY_Q, true, 100).is_empty());
        assert!(td.process_key(KEY_Q, false, 130).is_empty());
        assert_eq!(td.active_tap_count(), 1);
        assert!(td.tick(329).is_empty());
        assert_eq!(
            td.tick(330).as_slice(),
            &[ChordKeyEvent::down(KEY_Q), ChordKeyEvent::up(KEY_Q)]
        );
        assert_eq!(td.active_tap_count(), 0);

        // Double tap on Q: waits for triple window, then commits W.
        assert!(td.process_key(KEY_Q, true, 500).is_empty());
        assert!(td.process_key(KEY_Q, false, 530).is_empty());
        assert!(td.process_key(KEY_Q, true, 600).is_empty());
        assert!(td.process_key(KEY_Q, false, 630).is_empty());
        assert_eq!(td.active_tap_count(), 2);
        assert_eq!(
            td.tick(830).as_slice(),
            &[ChordKeyEvent::down(KEY_W), ChordKeyEvent::up(KEY_W)]
        );

        // Triple tap on Q: hits max_taps (3) -> commits E immediately on 3rd release!
        assert!(td.process_key(KEY_Q, true, 1000).is_empty());
        assert!(td.process_key(KEY_Q, false, 1020).is_empty());
        assert!(td.process_key(KEY_Q, true, 1060).is_empty());
        assert!(td.process_key(KEY_Q, false, 1080).is_empty());
        assert!(td.process_key(KEY_Q, true, 1120).is_empty());
        let triple = td.process_key(KEY_Q, false, 1140);
        assert_eq!(
            triple.as_slice(),
            &[ChordKeyEvent::down(KEY_E), ChordKeyEvent::up(KEY_E)]
        );
        assert_eq!(td.active_tap_count(), 0);

        // 2-tap-only binding on L: commits Enter immediately on 2nd release.
        assert!(td.process_key(KEY_L, true, 1500).is_empty());
        assert!(td.process_key(KEY_L, false, 1520).is_empty());
        assert!(td.process_key(KEY_L, true, 1560).is_empty());
        let dbl = td.process_key(KEY_L, false, 1580);
        assert_eq!(
            dbl.as_slice(),
            &[ChordKeyEvent::down(KEY_ENTER), ChordKeyEvent::up(KEY_ENTER)]
        );

        // Interrupting single tap with another key flushes tap-dance first in order.
        assert!(td.process_key(KEY_Q, true, 2000).is_empty());
        assert!(td.process_key(KEY_Q, false, 2020).is_empty());
        let inter = td.process_key(KEY_LALT, true, 2050);
        assert_eq!(
            inter.as_slice(),
            &[
                ChordKeyEvent::down(KEY_Q),
                ChordKeyEvent::up(KEY_Q),
                ChordKeyEvent::down(KEY_LALT),
            ]
        );
    }
}
