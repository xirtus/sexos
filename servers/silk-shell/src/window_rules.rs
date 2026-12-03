// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Declarative Window Rules Engine for Silk Shell.
//!
//! Hyprland / Omarchy-grade declarative rule engine matching window `app_id` and `title`
//! against exact, prefix, glob (`*` / `?`), or case-insensitive substring patterns and
//! resolving ordered actions with merge semantics and priority override.
//!
//! Host-testable directly with:
//! `rustc --edition=2021 --test servers/silk-shell/src/window_rules.rs -o /tmp/window_rules_test && /tmp/window_rules_test`

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Pattern matcher for a single window attribute (`app_id` or `title`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchPattern {
    /// Matches any value (including empty strings).
    Any,
    /// Exact string equality.
    Exact(String),
    /// Matches values starting with the given prefix.
    Prefix(String),
    /// Shell-style glob pattern supporting `*` (0+ chars) and `?` (1 char).
    Glob(String),
    /// ASCII case-insensitive substring match.
    SubstringCi(String),
}

impl MatchPattern {
    pub fn any() -> Self {
        Self::Any
    }

    pub fn exact(pattern: &str) -> Self {
        Self::Exact(String::from(pattern))
    }

    pub fn prefix(pattern: &str) -> Self {
        Self::Prefix(String::from(pattern))
    }

    pub fn glob(pattern: &str) -> Self {
        Self::Glob(String::from(pattern))
    }

    pub fn substring_ci(pattern: &str) -> Self {
        Self::SubstringCi(String::from(pattern))
    }

    /// Evaluate whether `value` satisfies this pattern.
    pub fn matches(&self, value: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Exact(p) => value == p.as_str(),
            Self::Prefix(p) => value.starts_with(p.as_str()),
            Self::Glob(p) => glob_match(p.as_str(), value),
            Self::SubstringCi(p) => contains_ascii_ci(value, p.as_str()),
        }
    }
}

/// Iterative, UTF-8-safe glob matcher supporting `*` (any sequence of chars)
/// and `?` (any single char) without exponential backtracking.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();

    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < txt.len() {
        if pi < pat.len() && (pat[pi] == '?' || pat[pi] == txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }

    pi == pat.len()
}

/// ASCII case-insensitive substring check (`haystack` contains `needle`).
pub fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let n = needle.as_bytes();
    let h = haystack.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    for start in 0..=(h.len() - n.len()) {
        let mut matched = true;
        for i in 0..n.len() {
            if !h[start + i].eq_ignore_ascii_case(&n[i]) {
                matched = false;
                break;
            }
        }
        if matched {
            return true;
        }
    }
    false
}

/// Declarative match specification over window `app_id` and `title`.
///
/// Every populated field must match (logical AND). An empty `MatchSpec`
/// matches all windows. Individual fields may optionally be negated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MatchSpec {
    pub app_id: Option<MatchPattern>,
    pub title: Option<MatchPattern>,
    pub negate_app_id: bool,
    pub negate_title: bool,
}

impl MatchSpec {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_app_id(mut self, pattern: MatchPattern) -> Self {
        self.app_id = Some(pattern);
        self
    }

    pub fn with_title(mut self, pattern: MatchPattern) -> Self {
        self.title = Some(pattern);
        self
    }

    pub fn with_negate_app_id(mut self, negate: bool) -> Self {
        self.negate_app_id = negate;
        self
    }

    pub fn with_negate_title(mut self, negate: bool) -> Self {
        self.negate_title = negate;
        self
    }

    pub fn app_exact(app_id: &str) -> Self {
        Self::new().with_app_id(MatchPattern::exact(app_id))
    }

    pub fn app_prefix(prefix: &str) -> Self {
        Self::new().with_app_id(MatchPattern::prefix(prefix))
    }

    pub fn app_glob(glob: &str) -> Self {
        Self::new().with_app_id(MatchPattern::glob(glob))
    }

    pub fn app_contains_ci(substr: &str) -> Self {
        Self::new().with_app_id(MatchPattern::substring_ci(substr))
    }

    pub fn title_exact(title: &str) -> Self {
        Self::new().with_title(MatchPattern::exact(title))
    }

    pub fn title_prefix(prefix: &str) -> Self {
        Self::new().with_title(MatchPattern::prefix(prefix))
    }

    pub fn title_glob(glob: &str) -> Self {
        Self::new().with_title(MatchPattern::glob(glob))
    }

    pub fn title_contains_ci(substr: &str) -> Self {
        Self::new().with_title(MatchPattern::substring_ci(substr))
    }

    /// Return `true` when `(app_id, title)` satisfies this specification.
    pub fn matches(&self, app_id: &str, title: &str) -> bool {
        if let Some(ref pat) = self.app_id {
            let ok = pat.matches(app_id);
            if ok == self.negate_app_id {
                return false;
            }
        }
        if let Some(ref pat) = self.title {
            let ok = pat.matches(title);
            if ok == self.negate_title {
                return false;
            }
        }
        true
    }
}

/// Individual declarative action attached to a `WindowRule`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleAction {
    /// Open window in floating mode.
    Float,
    /// Open window in tiled mode.
    Tile,
    /// Pin window to a specific zero-based workspace ID.
    PinWorkspace(u8),
    /// Assign window to a numbered scratchpad slot.
    AssignScratchpad(u8),
    /// Set window opacity (0 = transparent, 255 = fully opaque).
    Opacity(u8),
    /// Set preferred initial window size `(width, height)` in pixels.
    PreferredSize(u16, u16),
    /// Center window on its target monitor (typically paired with `Float`).
    CenterOnMonitor,
    /// Prevent unsolicited focus stealing when the window maps or requests attention.
    FocusStealGuard,
}

/// Resolved placement mode for a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacementMode {
    Tile,
    Float,
}

/// Merged, resolved set of actions produced by evaluating all matching rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowActions {
    pub placement: Option<PlacementMode>,
    pub pin_workspace: Option<u8>,
    pub scratchpad: Option<u8>,
    pub opacity: Option<u8>,
    pub preferred_size: Option<(u16, u16)>,
    pub center_on_monitor: bool,
    pub focus_steal_guard: bool,
    /// Rule IDs that matched, in the exact order they were applied.
    pub matched_rule_ids: Vec<u32>,
}

impl WindowActions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply a single `RuleAction`, overriding any conflicting field while
    /// preserving unrelated fields.
    pub fn apply_action(&mut self, action: RuleAction) {
        match action {
            RuleAction::Float => self.placement = Some(PlacementMode::Float),
            RuleAction::Tile => self.placement = Some(PlacementMode::Tile),
            RuleAction::PinWorkspace(ws) => self.pin_workspace = Some(ws),
            RuleAction::AssignScratchpad(slot) => self.scratchpad = Some(slot),
            RuleAction::Opacity(alpha) => self.opacity = Some(alpha),
            RuleAction::PreferredSize(w, h) => self.preferred_size = Some((w, h)),
            RuleAction::CenterOnMonitor => self.center_on_monitor = true,
            RuleAction::FocusStealGuard => self.focus_steal_guard = true,
        }
    }

    /// Merge `other` on top of `self`. Fields set in `other` override `self`;
    /// unset fields in `other` leave `self` intact.
    pub fn merge_from(&mut self, other: &WindowActions) {
        if let Some(p) = other.placement {
            self.placement = Some(p);
        }
        if let Some(ws) = other.pin_workspace {
            self.pin_workspace = Some(ws);
        }
        if let Some(sp) = other.scratchpad {
            self.scratchpad = Some(sp);
        }
        if let Some(op) = other.opacity {
            self.opacity = Some(op);
        }
        if let Some(sz) = other.preferred_size {
            self.preferred_size = Some(sz);
        }
        if other.center_on_monitor {
            self.center_on_monitor = true;
        }
        if other.focus_steal_guard {
            self.focus_steal_guard = true;
        }
        self.matched_rule_ids
            .extend_from_slice(&other.matched_rule_ids);
    }

    #[inline]
    pub fn is_floating(&self) -> bool {
        self.placement == Some(PlacementMode::Float)
    }

    #[inline]
    pub fn is_tiled(&self) -> bool {
        self.placement == Some(PlacementMode::Tile)
    }

    #[inline]
    pub fn blocks_focus_steal(&self) -> bool {
        self.focus_steal_guard
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.placement.is_none()
            && self.pin_workspace.is_none()
            && self.scratchpad.is_none()
            && self.opacity.is_none()
            && self.preferred_size.is_none()
            && !self.center_on_monitor
            && !self.focus_steal_guard
    }
}

/// A single declarative window rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowRule {
    pub id: u32,
    pub name: String,
    /// Higher priority rules override lower priority rules on conflicting actions.
    pub priority: i32,
    pub enabled: bool,
    pub matcher: MatchSpec,
    pub actions: Vec<RuleAction>,
    /// When `true`, stop evaluating lower-precedence or subsequent rules after this rule matches.
    pub stop_on_match: bool,
}

impl WindowRule {
    pub fn new(id: u32, name: &str, matcher: MatchSpec) -> Self {
        Self {
            id,
            name: String::from(name),
            priority: 0,
            enabled: true,
            matcher,
            actions: Vec::new(),
            stop_on_match: false,
        }
    }

    pub fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn with_stop_on_match(mut self, stop: bool) -> Self {
        self.stop_on_match = stop;
        self
    }

    pub fn with_action(mut self, action: RuleAction) -> Self {
        self.actions.push(action);
        self
    }

    pub fn with_actions(mut self, actions: &[RuleAction]) -> Self {
        self.actions.extend_from_slice(actions);
        self
    }
}

#[derive(Clone, Debug)]
struct RuleEntry {
    seq: u64,
    rule: WindowRule,
}

/// Ordered declarative window rule engine with merge semantics and priority override.
///
/// Evaluation order:
/// - Enabled matching rules are sorted by `(priority ASC, insertion_seq ASC)`.
/// - Each matching rule merges its actions onto the accumulated `WindowActions`.
/// - Therefore:
///   1. Non-conflicting actions from multiple matching rules are combined.
///   2. Within equal priority, later-declared rules override earlier ones on conflicts.
///   3. Higher-priority rules always override lower-priority rules on conflicts.
/// - If a matching rule has `stop_on_match == true`, no subsequent rules in the
///   evaluation order are applied.
#[derive(Clone, Debug, Default)]
pub struct RuleEngine {
    entries: Vec<RuleEntry>,
    next_id: u32,
    next_seq: u64,
}

impl RuleEngine {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_id: 1,
            next_seq: 1,
        }
    }

    /// Construct a `RuleEngine` pre-seeded with practical Silk Shell defaults:
    /// - Dialog / preferences windows float and center on monitor.
    /// - Picture-in-Picture windows float with focus-steal guard.
    /// - Background / toast windows enable focus-steal guard.
    pub fn with_defaults() -> Self {
        let mut engine = Self::new();
        engine.add_rule(
            WindowRule::new(
                0,
                "dialogs-float-center",
                MatchSpec::title_contains_ci("preferences"),
            )
            .with_priority(10)
            .with_actions(&[RuleAction::Float, RuleAction::CenterOnMonitor]),
        );
        engine.add_rule(
            WindowRule::new(
                0,
                "pip-float-guard",
                MatchSpec::title_contains_ci("picture-in-picture"),
            )
            .with_priority(20)
            .with_actions(&[
                RuleAction::Float,
                RuleAction::PreferredSize(480, 270),
                RuleAction::FocusStealGuard,
            ]),
        );
        engine.add_rule(
            WindowRule::new(
                0,
                "notify-focus-guard",
                MatchSpec::app_prefix("org.sexos.bell"),
            )
            .with_priority(30)
            .with_actions(&[RuleAction::Float, RuleAction::FocusStealGuard]),
        );
        engine
    }

    /// Add a rule to the engine. If `rule.id == 0`, assigns a unique monotonic ID.
    /// Returns the assigned rule ID.
    pub fn add_rule(&mut self, mut rule: WindowRule) -> u32 {
        if rule.id == 0 {
            while self.entries.iter().any(|e| e.rule.id == self.next_id) || self.next_id == 0 {
                self.next_id = self.next_id.wrapping_add(1);
            }
            rule.id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
        } else if rule.id >= self.next_id {
            self.next_id = rule.id.saturating_add(1);
        }
        let id = rule.id;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.entries.push(RuleEntry { seq, rule });
        id
    }

    /// Remove a rule by ID. Returns `true` if a rule was removed.
    pub fn remove_rule(&mut self, id: u32) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.rule.id != id);
        self.entries.len() != before
    }

    /// Enable or disable a rule by ID without changing its priority or order.
    pub fn set_enabled(&mut self, id: u32, enabled: bool) -> bool {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.rule.id == id) {
            entry.rule.enabled = enabled;
            true
        } else {
            false
        }
    }

    /// Remove all rules.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up a rule by ID.
    pub fn get_rule(&self, id: u32) -> Option<&WindowRule> {
        self.entries
            .iter()
            .find(|e| e.rule.id == id)
            .map(|e| &e.rule)
    }

    /// Evaluate all enabled rules against `(app_id, title)` and return the merged `WindowActions`.
    pub fn evaluate(&self, app_id: &str, title: &str) -> WindowActions {
        let mut matched: Vec<&RuleEntry> = self
            .entries
            .iter()
            .filter(|e| e.rule.enabled && e.rule.matcher.matches(app_id, title))
            .collect();

        // Ascending (priority, seq) so later/higher-priority rules override earlier/lower ones.
        matched.sort_by_key(|e| (e.rule.priority, e.seq));

        let mut resolved = WindowActions::new();
        for entry in matched {
            for &action in &entry.rule.actions {
                resolved.apply_action(action);
            }
            resolved.matched_rule_ids.push(entry.rule.id);
            if entry.rule.stop_on_match {
                break;
            }
        }
        resolved
    }

    /// Decide whether a window mapping/activation event should be allowed to take focus.
    ///
    /// User-initiated activations always receive focus; unsolicited activations are
    /// denied if any matching rule enables `FocusStealGuard`.
    pub fn should_allow_focus(&self, app_id: &str, title: &str, user_initiated: bool) -> bool {
        if user_initiated {
            return true;
        }
        !self.evaluate(app_id, title).blocks_focus_steal()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_and_prefix_and_substring_matching() {
        assert!(glob_match("org.sexos.*", "org.sexos.spindle"));
        assert!(glob_match("org.sexos.?", "org.sexos.a"));
        assert!(!glob_match("org.sexos.?", "org.sexos.ab"));
        assert!(glob_match("*term*v?", "my-terminal-v2"));
        assert!(!glob_match("*term*v?", "my-terminal-v20"));
        assert!(glob_match("***", "anything"));
        assert!(glob_match("", ""));
        assert!(!glob_match("a", ""));
        assert!(glob_match("café-*", "café-bar"));

        let p_exact = MatchPattern::exact("spindle");
        assert!(p_exact.matches("spindle"));
        assert!(!p_exact.matches("Spindle"));

        let p_prefix = MatchPattern::prefix("org.sexos.");
        assert!(p_prefix.matches("org.sexos.vegavis"));
        assert!(!p_prefix.matches("com.sexos.vegavis"));

        let p_ci = MatchPattern::substring_ci("Picture-In-Picture");
        assert!(p_ci.matches("YouTube — picture-in-picture (muted)"));
        assert!(!p_ci.matches("Main Browser Window"));
    }

    #[test]
    fn match_spec_combines_app_id_and_title_with_negation() {
        let spec = MatchSpec::app_glob("org.sexos.*")
            .with_title(MatchPattern::substring_ci("settings"))
            .with_negate_title(true);

        assert!(spec.matches("org.sexos.spindle", "Terminal — bash"));
        assert!(!spec.matches("org.sexos.spindle", "Spindle Settings"));
        assert!(!spec.matches("com.other.app", "Terminal — bash"));
    }

    #[test]
    fn ordered_rule_evaluation_merges_and_respects_priority_override() {
        let mut engine = RuleEngine::new();

        // Low-priority broad rule: tile, opacity 230, workspace 1
        let r_broad = engine.add_rule(
            WindowRule::new(0, "broad-apps", MatchSpec::app_prefix("org.sexos."))
                .with_priority(0)
                .with_actions(&[
                    RuleAction::Tile,
                    RuleAction::Opacity(230),
                    RuleAction::PinWorkspace(1),
                ]),
        );

        // Same-priority later rule: overrides workspace to 2 and sets preferred size
        let r_later = engine.add_rule(
            WindowRule::new(0, "spindle-size", MatchSpec::app_exact("org.sexos.spindle"))
                .with_priority(0)
                .with_actions(&[
                    RuleAction::PinWorkspace(2),
                    RuleAction::PreferredSize(1024, 640),
                ]),
        );

        // High-priority rule: overrides placement to Float, centers, assigns scratchpad 0
        // (added out of order with higher priority to prove priority beats insertion order)
        let r_high = engine.add_rule(
            WindowRule::new(
                0,
                "spindle-dropdown",
                MatchSpec::app_exact("org.sexos.spindle")
                    .with_title(MatchPattern::glob("*dropdown*")),
            )
            .with_priority(50)
            .with_actions(&[
                RuleAction::Float,
                RuleAction::CenterOnMonitor,
                RuleAction::AssignScratchpad(0),
            ]),
        );

        // Even lower priority rule added LAST should NOT override higher priority placement
        let r_low = engine.add_rule(
            WindowRule::new(0, "fallback-tile", MatchSpec::new())
                .with_priority(-10)
                .with_actions(&[RuleAction::Tile, RuleAction::Opacity(255)]),
        );

        let act = engine.evaluate("org.sexos.spindle", "Spindle [dropdown]");
        assert_eq!(act.placement, Some(PlacementMode::Float));
        assert!(act.is_floating());
        assert_eq!(act.pin_workspace, Some(2));
        assert_eq!(act.scratchpad, Some(0));
        assert_eq!(act.opacity, Some(230));
        assert_eq!(act.preferred_size, Some((1024, 640)));
        assert!(act.center_on_monitor);
        assert!(!act.focus_steal_guard);
        assert_eq!(act.matched_rule_ids, alloc::vec![r_low, r_broad, r_later, r_high]);
    }

    #[test]
    fn focus_steal_guard_blocks_unsolicited_focus_only() {
        let engine = RuleEngine::with_defaults();

        // Notification app matches FocusStealGuard
        assert!(!engine.should_allow_focus("org.sexos.bell.toast", "New message", false));
        // User-initiated click still focuses
        assert!(engine.should_allow_focus("org.sexos.bell.toast", "New message", true));
        // Unmatched normal app is allowed to focus
        assert!(engine.should_allow_focus("org.sexos.spindle", "shell", false));
    }

    #[test]
    fn disable_remove_and_stop_on_match_semantics() {
        let mut engine = RuleEngine::new();
        let r1 = engine.add_rule(
            WindowRule::new(0, "stop-rule", MatchSpec::app_exact("app.one"))
                .with_priority(5)
                .with_stop_on_match(true)
                .with_action(RuleAction::Float),
        );
        let r2 = engine.add_rule(
            WindowRule::new(0, "later-rule", MatchSpec::app_exact("app.one"))
                .with_priority(10)
                .with_actions(&[RuleAction::Tile, RuleAction::Opacity(200)]),
        );

        // r1 stops before r2 runs
        let act = engine.evaluate("app.one", "win");
        assert_eq!(act.placement, Some(PlacementMode::Float));
        assert_eq!(act.opacity, None);
        assert_eq!(act.matched_rule_ids, alloc::vec![r1]);

        // Disabling r1 allows r2 to apply
        assert!(engine.set_enabled(r1, false));
        let act2 = engine.evaluate("app.one", "win");
        assert_eq!(act2.placement, Some(PlacementMode::Tile));
        assert_eq!(act2.opacity, Some(200));
        assert_eq!(act2.matched_rule_ids, alloc::vec![r2]);

        // Removing r2 leaves empty actions
        assert!(engine.remove_rule(r2));
        assert!(engine.evaluate("app.one", "win").is_empty());
    }
}
