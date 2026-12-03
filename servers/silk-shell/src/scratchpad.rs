// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]`, zero-allocation, host-testable Scratchpads & Per-App Window Rules
//! for Silk Shell.
//!
//! Provides:
//! - `ScratchpadManager`: named scratchpads (default `Super+Grave` -> centered dropdown
//!   Spindle, `Super+Shift+A` -> Vegavis) that remember visibility and user-adjusted
//!   geometry across Spaces.
//! - `WindowRuleTable`: per-app window placement rules (match app name -> default float,
//!   initial size %, target Space, centered).
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silk-shell/src/scratchpad.rs -o /tmp/scratchpad_test && /tmp/scratchpad_test`

#![allow(dead_code)]

/// Maximum number of named scratchpad slots.
pub const MAX_SCRATCHPADS: usize = 8;

/// Maximum number of per-app window rules.
pub const MAX_WINDOW_RULES: usize = 32;

/// Set-1 scancodes matching `wm::code`.
pub mod scancode {
    pub const GRAVE: u8 = 0x29;
    pub const A: u8 = 0x1E;
}

/// Axis-aligned rectangle in desktop pixel coordinates (matches `tiling::Rect` / `wm::Rect`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub const fn right(&self) -> i64 {
        self.x as i64 + self.w as i64
    }

    #[inline]
    pub const fn bottom(&self) -> i64 {
        self.y as i64 + self.h as i64
    }

    /// Clamp this rectangle so it fits within `bounds` while preserving size where possible.
    pub fn clamp_inside(self, bounds: Rect) -> Rect {
        let w = self.w.clamp(1, bounds.w.max(1));
        let h = self.h.clamp(1, bounds.h.max(1));
        let max_x = bounds.x + bounds.w.saturating_sub(w) as i32;
        let max_y = bounds.y + bounds.h.saturating_sub(h) as i32;
        let x = self.x.clamp(bounds.x, max_x);
        let y = self.y.clamp(bounds.y, max_y);
        Rect { x, y, w, h }
    }
}

/// Compute a percentage-sized floating rectangle inside `work_area`.
///
/// - `width_pct` and `height_pct` are clamped to `10..=100`.
/// - When `dropdown` is true, the rectangle is horizontally centered and anchored
///   near the top edge of `work_area` (with a 12 px inset if space allows).
/// - Otherwise when `centered` is true, it is centered on both axes.
pub fn compute_placement(
    work_area: Rect,
    width_pct: u8,
    height_pct: u8,
    centered: bool,
    dropdown: bool,
) -> Rect {
    let wp = (width_pct.clamp(10, 100)) as u64;
    let hp = (height_pct.clamp(10, 100)) as u64;
    let w = ((work_area.w as u64 * wp) / 100).max(1) as u32;
    let h = ((work_area.h as u64 * hp) / 100).max(1) as u32;
    let x = if centered || dropdown {
        work_area.x + (work_area.w.saturating_sub(w) / 2) as i32
    } else {
        work_area.x
    };
    let y = if dropdown {
        let top_pad = 12u32.min(work_area.h.saturating_sub(h));
        work_area.y + top_pad as i32
    } else if centered {
        work_area.y + (work_area.h.saturating_sub(h) / 2) as i32
    } else {
        work_area.y
    };
    Rect { x, y, w, h }
}

/// Hotkey descriptor for a named scratchpad (Super modifier is implied).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScratchpadKey {
    pub code: u8,
    pub shift: bool,
    pub ctrl: bool,
}

impl ScratchpadKey {
    pub const fn new(code: u8, shift: bool, ctrl: bool) -> Self {
        Self { code, shift, ctrl }
    }

    #[inline]
    pub const fn matches(self, code: u8, shift: bool, ctrl: bool) -> bool {
        self.code == code && self.shift == shift && self.ctrl == ctrl
    }
}

/// Anchor style for a scratchpad window's default placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScratchpadAnchor {
    /// Horizontally centered, anchored near the top of the work area (Quake/dropdown style).
    CenteredDropdown,
    /// Centered both horizontally and vertically in the work area.
    Centered,
}

/// Configuration and runtime state for a single named scratchpad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScratchpadSlot {
    pub name: &'static str,
    pub hotkey: ScratchpadKey,
    pub width_pct: u8,
    pub height_pct: u8,
    pub anchor: ScratchpadAnchor,
    /// Bound Silk Shell frame/surface ID once launched.
    pub window_id: Option<u32>,
    /// Whether the scratchpad is currently shown.
    pub visible: bool,
    /// Last Space index (0-based) on which the scratchpad was shown.
    pub last_space: u8,
    /// User-adjusted geometry remembered across hide/show and Space switches.
    pub saved_geometry: Option<Rect>,
}

impl ScratchpadSlot {
    pub const fn new(
        name: &'static str,
        hotkey: ScratchpadKey,
        width_pct: u8,
        height_pct: u8,
        anchor: ScratchpadAnchor,
    ) -> Self {
        Self {
            name,
            hotkey,
            width_pct,
            height_pct,
            anchor,
            window_id: None,
            visible: false,
            last_space: 0,
            saved_geometry: None,
        }
    }

    /// Effective geometry for this scratchpad in `work_area`:
    /// uses `saved_geometry` (clamped inside `work_area`) if present, otherwise default placement.
    pub fn effective_geometry(&self, work_area: Rect) -> Rect {
        if let Some(saved) = self.saved_geometry {
            saved.clamp_inside(work_area)
        } else {
            let dropdown = matches!(self.anchor, ScratchpadAnchor::CenteredDropdown);
            compute_placement(work_area, self.width_pct, self.height_pct, true, dropdown)
        }
    }
}

/// Action returned by `ScratchpadManager::toggle*` for Silk Shell to execute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScratchpadAction {
    /// Show (or summon to `space`) the scratchpad at `geometry`.
    /// If `window_id` is `None`, Silk Shell should spawn `name` and bind its window ID.
    Show {
        slot: usize,
        name: &'static str,
        window_id: Option<u32>,
        space: u8,
        geometry: Rect,
    },
    /// Hide the currently visible scratchpad on the active Space.
    Hide {
        slot: usize,
        name: &'static str,
        window_id: Option<u32>,
    },
}

/// Pure `#![no_std]` manager for named scratchpads.
#[derive(Clone, Copy, Debug)]
pub struct ScratchpadManager {
    slots: [Option<ScratchpadSlot>; MAX_SCRATCHPADS],
    count: usize,
}

impl ScratchpadManager {
    /// Empty manager with no registered scratchpads.
    pub const fn empty() -> Self {
        Self {
            slots: [None; MAX_SCRATCHPADS],
            count: 0,
        }
    }

    /// Default Silk Shell Pro scratchpads:
    /// - Slot 0: `Super+Grave` -> centered dropdown **Spindle** (78% x 56%)
    /// - Slot 1: `Super+Shift+A` -> centered **Vegavis** (68% x 72%)
    pub const fn with_defaults() -> Self {
        let mut slots = [None; MAX_SCRATCHPADS];
        slots[0] = Some(ScratchpadSlot::new(
            "Spindle",
            ScratchpadKey::new(scancode::GRAVE, false, false),
            78,
            56,
            ScratchpadAnchor::CenteredDropdown,
        ));
        slots[1] = Some(ScratchpadSlot::new(
            "Vegavis",
            ScratchpadKey::new(scancode::A, true, false),
            68,
            72,
            ScratchpadAnchor::Centered,
        ));
        Self { slots, count: 2 }
    }

    /// Number of registered scratchpad slots.
    #[inline]
    pub const fn len(&self) -> usize {
        self.count
    }

    /// Returns `true` if no scratchpads are registered.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Inspect a scratchpad slot by index.
    pub fn slot(&self, index: usize) -> Option<&ScratchpadSlot> {
        self.slots.get(index)?.as_ref()
    }

    /// Register a new named scratchpad slot. Returns its index, or `None` if full.
    pub fn register(&mut self, slot: ScratchpadSlot) -> Option<usize> {
        // Replace existing slot with the same name if present.
        for i in 0..self.count {
            if let Some(existing) = &mut self.slots[i] {
                if existing.name.eq_ignore_ascii_case(slot.name) {
                    *existing = slot;
                    return Some(i);
                }
            }
        }
        if self.count >= MAX_SCRATCHPADS {
            return None;
        }
        let idx = self.count;
        self.slots[idx] = Some(slot);
        self.count += 1;
        Some(idx)
    }

    /// Look up the scratchpad slot index matching `(code, shift, ctrl)`.
    pub fn match_hotkey(&self, code: u8, shift: bool, ctrl: bool) -> Option<usize> {
        for i in 0..self.count {
            if let Some(s) = &self.slots[i] {
                if s.hotkey.matches(code, shift, ctrl) {
                    return Some(i);
                }
            }
        }
        None
    }

    /// Find a scratchpad slot index by name (case-insensitive).
    pub fn find_by_name(&self, name: &str) -> Option<usize> {
        for i in 0..self.count {
            if let Some(s) = &self.slots[i] {
                if s.name.eq_ignore_ascii_case(name) {
                    return Some(i);
                }
            }
        }
        None
    }

    /// Bind a live window/surface ID to a scratchpad slot.
    pub fn bind_window(&mut self, slot: usize, window_id: u32) -> bool {
        if let Some(Some(s)) = self.slots.get_mut(slot) {
            s.window_id = Some(window_id);
            true
        } else {
            false
        }
    }

    /// Unbind a closed window ID (preserving saved geometry for next spawn).
    pub fn unbind_window(&mut self, window_id: u32) -> Option<usize> {
        for i in 0..self.count {
            if let Some(s) = &mut self.slots[i] {
                if s.window_id == Some(window_id) {
                    s.window_id = None;
                    s.visible = false;
                    return Some(i);
                }
            }
        }
        None
    }

    /// Remember user-adjusted geometry for a scratchpad window so it survives
    /// hide/show cycles and Space switches.
    pub fn remember_geometry(&mut self, window_id: u32, geometry: Rect) -> bool {
        for i in 0..self.count {
            if let Some(s) = &mut self.slots[i] {
                if s.window_id == Some(window_id) {
                    s.saved_geometry = Some(geometry);
                    return true;
                }
            }
        }
        false
    }

    /// Remember geometry directly by slot index.
    pub fn set_slot_geometry(&mut self, slot: usize, geometry: Rect) -> bool {
        if let Some(Some(s)) = self.slots.get_mut(slot) {
            s.saved_geometry = Some(geometry);
            true
        } else {
            false
        }
    }

    /// Toggle scratchpad `slot` on `current_space` within `work_area`.
    ///
    /// - If hidden: shows on `current_space` using remembered geometry (or default).
    /// - If visible on a *different* Space: summons it to `current_space` keeping
    ///   `visible = true` and its remembered geometry.
    /// - If visible on `current_space`: hides it while preserving `saved_geometry`.
    pub fn toggle(
        &mut self,
        slot: usize,
        current_space: u8,
        work_area: Rect,
    ) -> Option<ScratchpadAction> {
        let s = self.slots.get_mut(slot)?.as_mut()?;
        if s.visible && s.last_space == current_space {
            s.visible = false;
            Some(ScratchpadAction::Hide {
                slot,
                name: s.name,
                window_id: s.window_id,
            })
        } else {
            s.visible = true;
            s.last_space = current_space;
            let geometry = s.effective_geometry(work_area);
            // Persist initial computed geometry if none was saved yet.
            if s.saved_geometry.is_none() {
                s.saved_geometry = Some(geometry);
            }
            Some(ScratchpadAction::Show {
                slot,
                name: s.name,
                window_id: s.window_id,
                space: current_space,
                geometry,
            })
        }
    }

    /// Toggle whichever scratchpad matches `(code, shift, ctrl)`.
    pub fn toggle_by_hotkey(
        &mut self,
        code: u8,
        shift: bool,
        ctrl: bool,
        current_space: u8,
        work_area: Rect,
    ) -> Option<ScratchpadAction> {
        let slot = self.match_hotkey(code, shift, ctrl)?;
        self.toggle(slot, current_space, work_area)
    }

    /// Notify the manager that the user switched to `new_space`.
    /// Returns the number of visible scratchpads that are remembered as active on other Spaces.
    pub fn count_visible(&self) -> usize {
        self.slots[..self.count]
            .iter()
            .flatten()
            .filter(|s| s.visible)
            .count()
    }
}

impl Default for ScratchpadManager {
    fn default() -> Self {
        Self::with_defaults()
    }
}

// ── Per-App Window Rules ──────────────────────────────────────────────────────

/// Per-app placement and behavior rule matched by application name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowRule {
    /// App name pattern (case-insensitive exact match, or trailing `*` prefix match).
    pub app_pattern: &'static str,
    /// Whether new windows for this app start floating instead of tiled.
    pub default_float: bool,
    /// Optional initial width as percentage of work area (10..=100).
    pub width_pct: Option<u8>,
    /// Optional initial height as percentage of work area (10..=100).
    pub height_pct: Option<u8>,
    /// Optional target Space index (0-based).
    pub target_space: Option<u8>,
    /// Whether the initial floating geometry should be centered in the work area.
    pub centered: bool,
}

impl WindowRule {
    pub const fn new(
        app_pattern: &'static str,
        default_float: bool,
        width_pct: Option<u8>,
        height_pct: Option<u8>,
        target_space: Option<u8>,
        centered: bool,
    ) -> Self {
        Self {
            app_pattern,
            default_float,
            width_pct,
            height_pct,
            target_space,
            centered,
        }
    }

    /// Returns `true` if `app_name` matches `self.app_pattern` (case-insensitive).
    /// Supports trailing `*` wildcard (e.g. `"Spindle*"`).
    pub fn matches(&self, app_name: &str) -> bool {
        if let Some(prefix) = self.app_pattern.strip_suffix('*') {
            if app_name.len() < prefix.len() {
                return false;
            }
            app_name.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
        } else {
            self.app_pattern.eq_ignore_ascii_case(app_name)
        }
    }
}

/// Concrete placement result produced by resolving a `WindowRule` against a `work_area`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedWindowRule {
    pub default_float: bool,
    pub target_space: Option<u8>,
    pub centered: bool,
    pub initial_rect: Option<Rect>,
}

/// Pure `#![no_std]` fixed-capacity per-app window rule table.
#[derive(Clone, Copy, Debug)]
pub struct WindowRuleTable {
    rules: [Option<WindowRule>; MAX_WINDOW_RULES],
    count: usize,
}

impl WindowRuleTable {
    /// Empty rule table.
    pub const fn empty() -> Self {
        Self {
            rules: [None; MAX_WINDOW_RULES],
            count: 0,
        }
    }

    /// Default Silk Shell per-app window rules using SexOS canon app names.
    pub const fn with_defaults() -> Self {
        let mut rules = [None; MAX_WINDOW_RULES];
        rules[0] = Some(WindowRule::new("Collar", true, Some(46), Some(40), None, true));
        rules[1] = Some(WindowRule::new("Bell", true, Some(42), Some(55), None, true));
        rules[2] = Some(WindowRule::new("Vegavis", true, Some(68), Some(72), None, true));
        rules[3] = Some(WindowRule::new("Jot", true, Some(55), Some(65), None, true));
        rules[4] = Some(WindowRule::new("Qupid", true, Some(60), Some(64), Some(2), true));
        rules[5] = Some(WindowRule::new("Kaleidoscope", false, None, None, Some(1), false));
        Self { rules, count: 6 }
    }

    #[inline]
    pub const fn len(&self) -> usize {
        self.count
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Insert or update a rule for `rule.app_pattern`. Returns `false` if the table is full.
    pub fn add_rule(&mut self, rule: WindowRule) -> bool {
        for i in 0..self.count {
            if let Some(existing) = &mut self.rules[i] {
                if existing.app_pattern.eq_ignore_ascii_case(rule.app_pattern) {
                    *existing = rule;
                    return true;
                }
            }
        }
        if self.count >= MAX_WINDOW_RULES {
            return false;
        }
        self.rules[self.count] = Some(rule);
        self.count += 1;
        true
    }

    /// Remove a rule by exact pattern (case-insensitive). Returns `true` if removed.
    pub fn remove_rule(&mut self, app_pattern: &str) -> bool {
        for i in 0..self.count {
            if self.rules[i]
                .as_ref()
                .is_some_and(|r| r.app_pattern.eq_ignore_ascii_case(app_pattern))
            {
                for j in i..self.count - 1 {
                    self.rules[j] = self.rules[j + 1];
                }
                self.rules[self.count - 1] = None;
                self.count -= 1;
                return true;
            }
        }
        false
    }

    /// Find the best matching rule for `app_name`: exact matches take priority over wildcards.
    pub fn match_app(&self, app_name: &str) -> Option<&WindowRule> {
        let mut wildcard_hit: Option<&WindowRule> = None;
        for i in 0..self.count {
            if let Some(rule) = &self.rules[i] {
                if !rule.app_pattern.ends_with('*') && rule.matches(app_name) {
                    return Some(rule);
                }
                if wildcard_hit.is_none() && rule.app_pattern.ends_with('*') && rule.matches(app_name)
                {
                    wildcard_hit = Some(rule);
                }
            }
        }
        wildcard_hit
    }

    /// Resolve a matching rule for `app_name` into concrete geometry within `work_area`.
    pub fn resolve(&self, app_name: &str, work_area: Rect) -> Option<ResolvedWindowRule> {
        let rule = self.match_app(app_name)?;
        let initial_rect = match (rule.width_pct, rule.height_pct) {
            (Some(wp), Some(hp)) => Some(compute_placement(work_area, wp, hp, rule.centered, false)),
            (Some(wp), None) => Some(compute_placement(work_area, wp, 60, rule.centered, false)),
            (None, Some(hp)) => Some(compute_placement(work_area, 60, hp, rule.centered, false)),
            (None, None) => None,
        };
        Some(ResolvedWindowRule {
            default_float: rule.default_float,
            target_space: rule.target_space,
            centered: rule.centered,
            initial_rect,
        })
    }
}

impl Default for WindowRuleTable {
    fn default() -> Self {
        Self::with_defaults()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK_AREA: Rect = Rect::new(0, 48, 1280, 672);

    #[test]
    fn default_scratchpads_match_super_grave_and_super_shift_a() {
        let mut mgr = ScratchpadManager::with_defaults();
        assert_eq!(mgr.len(), 2);

        // Super+Grave toggles centered dropdown Spindle.
        let act = mgr
            .toggle_by_hotkey(scancode::GRAVE, false, false, 0, WORK_AREA)
            .unwrap();
        match act {
            ScratchpadAction::Show {
                slot,
                name,
                space,
                geometry,
                ..
            } => {
                assert_eq!(slot, 0);
                assert_eq!(name, "Spindle");
                assert_eq!(space, 0);
                // Horizontally centered and anchored near top (dropdown).
                assert_eq!(geometry.y, WORK_AREA.y + 12);
                let left_margin = geometry.x - WORK_AREA.x;
                let right_margin = (WORK_AREA.right() - geometry.right()) as i32;
                assert!((left_margin - right_margin).abs() <= 1);
            }
            _ => panic!("expected Show for Spindle"),
        }

        // Pressing Super+Grave again on the same Space hides it.
        let act2 = mgr
            .toggle_by_hotkey(scancode::GRAVE, false, false, 0, WORK_AREA)
            .unwrap();
        assert!(matches!(act2, ScratchpadAction::Hide { slot: 0, name: "Spindle", .. }));

        // Super+Shift+A toggles centered Vegavis.
        let veg = mgr
            .toggle_by_hotkey(scancode::A, true, false, 1, WORK_AREA)
            .unwrap();
        match veg {
            ScratchpadAction::Show {
                slot,
                name,
                space,
                geometry,
                ..
            } => {
                assert_eq!(slot, 1);
                assert_eq!(name, "Vegavis");
                assert_eq!(space, 1);
                let top_margin = geometry.y - WORK_AREA.y;
                let bot_margin = (WORK_AREA.bottom() - geometry.bottom()) as i32;
                assert!((top_margin - bot_margin).abs() <= 1);
            }
            _ => panic!("expected Show for Vegavis"),
        }
    }

    #[test]
    fn scratchpad_remembers_geometry_and_summons_across_spaces() {
        let mut mgr = ScratchpadManager::with_defaults();
        mgr.bind_window(0, 42);

        // Show on Space 0.
        assert!(matches!(
            mgr.toggle(0, 0, WORK_AREA),
            Some(ScratchpadAction::Show { space: 0, window_id: Some(42), .. })
        ));

        // User moves & resizes the scratchpad.
        let custom = Rect::new(100, 90, 800, 400);
        assert!(mgr.remember_geometry(42, custom));

        // User switches to Space 3 and presses Super+Grave: summons to Space 3 with custom geometry.
        let summoned = mgr.toggle(0, 3, WORK_AREA).unwrap();
        assert_eq!(
            summoned,
            ScratchpadAction::Show {
                slot: 0,
                name: "Spindle",
                window_id: Some(42),
                space: 3,
                geometry: custom,
            }
        );

        // Toggle again on Space 3 hides it, then re-opening on Space 2 still keeps custom geometry.
        assert!(matches!(mgr.toggle(0, 3, WORK_AREA), Some(ScratchpadAction::Hide { .. })));
        let reopened = mgr.toggle(0, 2, WORK_AREA).unwrap();
        assert_eq!(
            reopened,
            ScratchpadAction::Show {
                slot: 0,
                name: "Spindle",
                window_id: Some(42),
                space: 2,
                geometry: custom,
            }
        );
    }

    #[test]
    fn window_rule_table_matches_exact_and_wildcard_and_computes_geometry() {
        let mut rules = WindowRuleTable::with_defaults();
        assert!(rules.add_rule(WindowRule::new("Spindle*", true, Some(50), Some(50), Some(0), true)));
        assert!(rules.add_rule(WindowRule::new("Spindle-Logs", false, None, None, Some(4), false)));

        // Exact match takes precedence over wildcard.
        let exact = rules.resolve("spindle-logs", WORK_AREA).unwrap();
        assert!(!exact.default_float);
        assert_eq!(exact.target_space, Some(4));
        assert_eq!(exact.initial_rect, None);

        // Wildcard catches other Spindle variants.
        let wild = rules.resolve("Spindle-Quick", WORK_AREA).unwrap();
        assert!(wild.default_float);
        assert!(wild.centered);
        assert_eq!(wild.target_space, Some(0));
        let r = wild.initial_rect.unwrap();
        assert_eq!(r.w, 640);
        assert_eq!(r.h, 336);
        assert_eq!(r.x, 320);
        assert_eq!(r.y, 48 + 168);

        // Default Qupid rule floats centered on Space 2.
        let qupid = rules.resolve("Qupid", WORK_AREA).unwrap();
        assert!(qupid.default_float);
        assert_eq!(qupid.target_space, Some(2));
        assert!(qupid.centered);
        assert!(qupid.initial_rect.is_some());

        // Unknown app returns None.
        assert_eq!(rules.resolve("UnknownApp", WORK_AREA), None);
    }

    #[test]
    fn window_rule_removal_and_update() {
        let mut rules = WindowRuleTable::empty();
        assert!(rules.add_rule(WindowRule::new("Jot", true, Some(40), Some(50), None, true)));
        assert_eq!(rules.len(), 1);
        // Updating existing pattern does not duplicate.
        assert!(rules.add_rule(WindowRule::new("Jot", false, Some(70), Some(70), Some(1), false)));
        assert_eq!(rules.len(), 1);
        let r = rules.match_app("jot").unwrap();
        assert!(!r.default_float);
        assert_eq!(r.target_space, Some(1));

        assert!(rules.remove_rule("JOT"));
        assert!(rules.is_empty());
        assert!(rules.match_app("Jot").is_none());
    }
}
