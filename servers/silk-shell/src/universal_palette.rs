// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Universal Command Palette for Silk Shell.
//!
//! Triggered by `Super+Space` or `Super+K`, searches across:
//! - `App`, `Window`, `Workspace`, `Setting`, `SystemAction`, `Clipboard`, `Calculator`
//!
//! Ranking combines:
//! - Dynamic-programming fuzzy subsequence scoring (prefix, acronym/word-boundary,
//!   and consecutive-run bonuses)
//! - Integer half-life frecency decay (no floating-point/SSE instructions)
//! - Built-in canonical SexOS system actions (`graft`, `prune`, `hotswap`, `Reboot`,
//!   lock, sleep, toggle DND, screenshot)
//!
//! Host-testable directly with:
//! `rustc --edition=2021 --test servers/silk-shell/src/universal_palette.rs -o /tmp/universal_palette_test && /tmp/universal_palette_test`

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Default frecency decay half-life: 1 hour (3,600,000 ms).
pub const DEFAULT_FRECENCY_HALF_LIFE_MS: u64 = 3_600_000;
/// Maximum frecency bonus added to a candidate's search score.
pub const MAX_FRECENCY_BONUS: u32 = 160;
/// Base frecency points added on each execution.
const FRECENCY_USE_BOOST: u32 = 40;
/// Maximum calculator recursion depth.
const CALC_MAX_DEPTH: usize = 32;

/// Keyboard chord that opened the universal command palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteTrigger {
    SuperSpace,
    SuperK,
}

/// Searchable domain categories surfaced by `CommandPalette`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PaletteCategory {
    Calculator,
    SystemAction,
    App,
    Window,
    Workspace,
    Setting,
    Clipboard,
}

impl PaletteCategory {
    pub const ALL: &'static [Self] = &[
        Self::App,
        Self::Window,
        Self::Workspace,
        Self::Setting,
        Self::SystemAction,
        Self::Clipboard,
        Self::Calculator,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::App => "App",
            Self::Window => "Window",
            Self::Workspace => "Workspace",
            Self::Setting => "Setting",
            Self::SystemAction => "System",
            Self::Clipboard => "Clipboard",
            Self::Calculator => "Calculator",
        }
    }
}

/// Canonical SexOS built-in system actions exposed by the command palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemActionKind {
    /// Canonical SexOS `graft` — grant a scoped Collar right.
    Graft,
    /// Canonical SexOS `prune` — revoke a scoped Collar right.
    Prune,
    /// Canonical SexOS `hotswap` — live-update a running service.
    Hotswap,
    /// Canonical SexOS `Reboot` — power-cycle the system.
    Reboot,
    /// Engage the Silk Shell lock screen immediately.
    Lock,
    /// Suspend the system to low-power sleep.
    Sleep,
    /// Toggle Do Not Disturb mode.
    ToggleDnd,
    /// Capture a desktop screenshot.
    Screenshot,
}

impl SystemActionKind {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Graft => "sys:graft",
            Self::Prune => "sys:prune",
            Self::Hotswap => "sys:hotswap",
            Self::Reboot => "sys:reboot",
            Self::Lock => "sys:lock",
            Self::Sleep => "sys:sleep",
            Self::ToggleDnd => "sys:toggle-dnd",
            Self::Screenshot => "sys:screenshot",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Graft => "Graft",
            Self::Prune => "Prune",
            Self::Hotswap => "Hotswap",
            Self::Reboot => "Reboot",
            Self::Lock => "Lock Screen",
            Self::Sleep => "Sleep",
            Self::ToggleDnd => "Toggle Do Not Disturb",
            Self::Screenshot => "Take Screenshot",
        }
    }

    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::Graft => "Grant a scoped Collar right (graft)",
            Self::Prune => "Revoke a scoped Collar right (prune)",
            Self::Hotswap => "Live-update a running service (hotswap)",
            Self::Reboot => "Reboot SexOS cleanly",
            Self::Lock => "Lock the active desktop session",
            Self::Sleep => "Suspend system to low-power sleep",
            Self::ToggleDnd => "Silence or resume notification toasts",
            Self::Screenshot => "Capture the active display to clipboard",
        }
    }
}

/// Executable payload produced when a palette entry is confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    LaunchApp(String),
    FocusWindow(u64),
    SwitchWorkspace(u8),
    OpenSetting(String),
    System(SystemActionKind),
    PasteClipboard(usize),
    CopyCalculation(String),
}

/// A single searchable item registered in `CommandPalette`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteEntry {
    pub id: String,
    pub category: PaletteCategory,
    pub title: String,
    pub subtitle: String,
    pub keywords: Vec<String>,
    pub action: PaletteAction,
}

impl PaletteEntry {
    pub fn new(
        id: &str,
        category: PaletteCategory,
        title: &str,
        subtitle: &str,
        action: PaletteAction,
    ) -> Self {
        Self {
            id: String::from(id),
            category,
            title: String::from(title),
            subtitle: String::from(subtitle),
            keywords: Vec::new(),
            action,
        }
    }

    pub fn with_keywords(mut self, keywords: &[&str]) -> Self {
        self.keywords = keywords.iter().map(|k| String::from(*k)).collect();
        self
    }
}

/// Ranked search result returned by `CommandPalette::search`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteMatch {
    pub id: String,
    pub category: PaletteCategory,
    pub title: String,
    pub subtitle: String,
    pub action: PaletteAction,
    pub fuzzy_score: u32,
    pub frecency_bonus: u32,
    pub total_score: u32,
}

/// Per-item frecency record with integer half-life decay.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FrecencyRecord {
    id: String,
    /// Decayed frecency score at `last_used_ms`.
    score: u32,
    use_count: u32,
    last_used_ms: u64,
}

#[inline]
fn is_word_boundary(bytes: &[u8], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = bytes[idx - 1];
    let curr = bytes[idx];
    !prev.is_ascii_alphanumeric() || (prev.is_ascii_lowercase() && curr.is_ascii_uppercase())
}

/// Pure integer exponential decay with half-life `half_life_ms`.
///
/// Each full `half_life_ms` halves `value` via right-shift; within a half-life,
/// linearly interpolates from `value` down to `value / 2`.
pub fn decay_integer(value: u32, elapsed_ms: u64, half_life_ms: u64) -> u32 {
    if value == 0 || elapsed_ms == 0 || half_life_ms == 0 {
        return value;
    }
    let full_halvings = elapsed_ms / half_life_ms;
    if full_halvings >= 32 {
        return 0;
    }
    let base = value >> (full_halvings as u32);
    if base == 0 {
        return 0;
    }
    let rem = elapsed_ms % half_life_ms;
    if rem == 0 {
        return base;
    }
    // Linear interpolation between `base` and `base / 2` over `rem / half_life_ms`.
    let half_drop = (base as u64).saturating_sub((base >> 1) as u64);
    let drop = (half_drop.saturating_mul(rem)) / half_life_ms;
    base.saturating_sub(drop as u32)
}

/// Fuzzy subsequence scorer with acronym/word-boundary and consecutive-match bonuses.
///
/// Uses dynamic programming to find the highest-scoring subsequence alignment of
/// `query` (ignoring ASCII spaces) inside `text`. Returns `None` if `query` is not
/// a subsequence of `text`, or `Some(score)` where higher is a better match.
pub fn fuzzy_score(query: &str, text: &str) -> Option<u32> {
    let q_bytes: Vec<u8> = query
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if q_bytes.is_empty() {
        return Some(1);
    }
    let t_bytes = text.as_bytes();
    let m = q_bytes.len();
    let n = t_bytes.len();
    if m > n {
        return None;
    }

    // Fast subsequence existence check before DP allocation.
    let mut qi = 0usize;
    for &tb in t_bytes {
        if tb.to_ascii_lowercase() == q_bytes[qi].to_ascii_lowercase() {
            qi += 1;
            if qi == m {
                break;
            }
        }
    }
    if qi < m {
        return None;
    }

    // DP tables:
    // `best_here[j]` = best score aligning q[0..=i] with q[i] matched at t[j].
    // `best_prefix[j]` = max_{k <= j} (best_here[k] - gap_penalty_from(k)).
    const NEG_INF: i32 = i32::MIN / 4;
    let mut prev_match = vec![NEG_INF; n];
    let mut curr_match = vec![NEG_INF; n];

    // Row 0: match q_bytes[0] at every matching position j.
    let q0_lower = q_bytes[0].to_ascii_lowercase();
    for j in 0..n {
        if t_bytes[j].to_ascii_lowercase() == q0_lower {
            let mut s: i32 = 16; // base char match
            if j == 0 {
                s += 28; // exact start-of-string prefix bonus
            }
            if is_word_boundary(t_bytes, j) {
                s += 22; // acronym / word-boundary bonus
            }
            if t_bytes[j] == q_bytes[0] {
                s += 2; // exact case match
            }
            // Small leading offset penalty (capped).
            s -= (j as i32).min(12);
            prev_match[j] = s;
        }
    }

    // Subsequent query characters.
    for i in 1..m {
        for slot in curr_match.iter_mut() {
            *slot = NEG_INF;
        }
        let qi_lower = q_bytes[i].to_ascii_lowercase();
        let mut best_prior = NEG_INF;

        for j in i..n {
            // Update `best_prior` from j-1 (any non-consecutive match at k < j-1).
            if j >= 2 && prev_match[j - 2] > NEG_INF / 2 {
                // Keep track of best prior adjusted for gap distance.
                let cand = prev_match[j - 2] - 2;
                if cand > best_prior {
                    best_prior = cand;
                }
            } else if best_prior > NEG_INF / 2 {
                // Additional gap penalty per skipped character (capped softly).
                best_prior -= 1;
            }

            if t_bytes[j].to_ascii_lowercase() == qi_lower {
                let boundary = is_word_boundary(t_bytes, j);
                let mut char_bonus: i32 = 16;
                if boundary {
                    char_bonus += 22; // acronym / word-boundary bonus
                }
                if t_bytes[j] == q_bytes[i] {
                    char_bonus += 2;
                }

                // Option 1: consecutive match from j-1.
                let consec = if prev_match[j - 1] > NEG_INF / 2 {
                    let mut c = prev_match[j - 1] + char_bonus + 18; // consecutive bonus
                    if j == i {
                        c += 10; // unbroken prefix run bonus
                    }
                    c
                } else {
                    NEG_INF
                };

                // Option 2: gapped match from best prior k <= j-2.
                let gapped = if best_prior > NEG_INF / 2 {
                    best_prior + char_bonus
                } else {
                    NEG_INF
                };

                curr_match[j] = consec.max(gapped);
            }
        }

        core::mem::swap(&mut prev_match, &mut curr_match);
    }

    let mut best = NEG_INF;
    for &s in &prev_match {
        if s > best {
            best = s;
        }
    }
    if best <= NEG_INF / 2 {
        return None;
    }

    // Exact full-string match bonus + gentle shorter-target tie-breaker.
    let mut final_score = best.max(1) as u32;
    if m == n {
        final_score = final_score.saturating_add(30);
    }
    let len_bonus = 24u32.saturating_sub((n.saturating_sub(m) as u32).min(24));
    Some(final_score.saturating_add(len_bonus))
}

/// Evaluate a safe integer arithmetic expression for `PaletteCategory::Calculator`.
///
/// Accepts leading `=` (e.g. `"=2+2*8"`, `"=(100-20)/4"`, `"=0xff+1"`) or bare
/// expressions containing at least one arithmetic operator (`+`, `-`, `*`, `/`, `%`).
pub fn eval_calculator(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (explicit_eq, expr) = if let Some(rest) = trimmed.strip_prefix('=') {
        (true, rest.trim())
    } else {
        (false, trimmed)
    };
    if expr.is_empty() {
        return None;
    }
    if !explicit_eq {
        let has_op = expr
            .bytes()
            .any(|b| matches!(b, b'+' | b'-' | b'*' | b'/' | b'%'));
        let has_digit = expr.bytes().any(|b| b.is_ascii_digit());
        if !has_op || !has_digit {
            return None;
        }
    }

    let mut parser = CalcParser::new(expr.as_bytes());
    let val = parser.parse_expr(0)?;
    parser.skip_ws();
    if parser.pos != parser.src.len() {
        return None;
    }
    Some(format!("{}", val))
}

struct CalcParser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> CalcParser<'a> {
    fn new(src: &'a [u8]) -> Self {
        Self { src, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.src.get(self.pos).copied()
    }

    fn parse_expr(&mut self, depth: usize) -> Option<i64> {
        if depth > CALC_MAX_DEPTH {
            return None;
        }
        let mut lhs = self.parse_term(depth + 1)?;
        loop {
            match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    let rhs = self.parse_term(depth + 1)?;
                    lhs = lhs.checked_add(rhs)?;
                }
                Some(b'-') => {
                    self.pos += 1;
                    let rhs = self.parse_term(depth + 1)?;
                    lhs = lhs.checked_sub(rhs)?;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_term(&mut self, depth: usize) -> Option<i64> {
        if depth > CALC_MAX_DEPTH {
            return None;
        }
        let mut lhs = self.parse_unary(depth + 1)?;
        loop {
            match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    let rhs = self.parse_unary(depth + 1)?;
                    lhs = lhs.checked_mul(rhs)?;
                }
                Some(b'/') => {
                    self.pos += 1;
                    let rhs = self.parse_unary(depth + 1)?;
                    if rhs == 0 {
                        return None;
                    }
                    lhs = lhs.checked_div(rhs)?;
                }
                Some(b'%') => {
                    self.pos += 1;
                    let rhs = self.parse_unary(depth + 1)?;
                    if rhs == 0 {
                        return None;
                    }
                    lhs = lhs.checked_rem(rhs)?;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_unary(&mut self, depth: usize) -> Option<i64> {
        if depth > CALC_MAX_DEPTH {
            return None;
        }
        match self.peek()? {
            b'-' => {
                self.pos += 1;
                self.parse_unary(depth + 1)?.checked_neg()
            }
            b'+' => {
                self.pos += 1;
                self.parse_unary(depth + 1)
            }
            _ => self.parse_primary(depth + 1),
        }
    }

    fn parse_primary(&mut self, depth: usize) -> Option<i64> {
        if depth > CALC_MAX_DEPTH {
            return None;
        }
        if self.peek()? == b'(' {
            self.pos += 1;
            let v = self.parse_expr(depth + 1)?;
            if self.peek() != Some(b')') {
                return None;
            }
            self.pos += 1;
            return Some(v);
        }

        // Hex literal: 0x... / 0X...
        if self.pos + 2 <= self.src.len()
            && self.src[self.pos] == b'0'
            && (self.src[self.pos + 1] == b'x' || self.src[self.pos + 1] == b'X')
        {
            self.pos += 2;
            let start = self.pos;
            let mut val: i64 = 0;
            while self.pos < self.src.len() {
                let d = match self.src[self.pos] {
                    b'0'..=b'9' => (self.src[self.pos] - b'0') as i64,
                    b'a'..=b'f' => (self.src[self.pos] - b'a' + 10) as i64,
                    b'A'..=b'F' => (self.src[self.pos] - b'A' + 10) as i64,
                    b'_' => {
                        self.pos += 1;
                        continue;
                    }
                    _ => break,
                };
                val = val.checked_mul(16)?.checked_add(d)?;
                self.pos += 1;
            }
            return (self.pos > start).then_some(val);
        }

        // Decimal literal.
        let start = self.pos;
        let mut val: i64 = 0;
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if b.is_ascii_digit() {
                val = val.checked_mul(10)?.checked_add((b - b'0') as i64)?;
                self.pos += 1;
            } else if b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        (self.pos > start).then_some(val)
    }
}

/// Universal `Super+Space` / `Super+K` Command Palette state machine.
pub struct CommandPalette {
    open: bool,
    trigger: Option<PaletteTrigger>,
    query: String,
    category_filter: Option<PaletteCategory>,
    selected_index: usize,
    entries: Vec<PaletteEntry>,
    frecency: Vec<FrecencyRecord>,
    half_life_ms: u64,
}

impl Default for CommandPalette {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandPalette {
    /// Create a new `CommandPalette` seeded with canonical SexOS system actions.
    pub fn new() -> Self {
        let mut palette = Self {
            open: false,
            trigger: None,
            query: String::new(),
            category_filter: None,
            selected_index: 0,
            entries: Vec::new(),
            frecency: Vec::new(),
            half_life_ms: DEFAULT_FRECENCY_HALF_LIFE_MS,
        };
        palette.seed_builtin_system_actions();
        palette
    }

    fn seed_builtin_system_actions(&mut self) {
        let builtins: &[(SystemActionKind, &[&str])] = &[
            (SystemActionKind::Graft, &["graft", "collar", "right", "grant", "scope"]),
            (SystemActionKind::Prune, &["prune", "collar", "right", "revoke", "scope"]),
            (SystemActionKind::Hotswap, &["hotswap", "update", "service", "live"]),
            (SystemActionKind::Reboot, &["reboot", "power", "cycle", "system"]),
            (SystemActionKind::Lock, &["lock", "screen", "security", "session"]),
            (SystemActionKind::Sleep, &["sleep", "suspend", "power", "idle"]),
            (SystemActionKind::ToggleDnd, &["dnd", "do not disturb", "mute", "notifications"]),
            (SystemActionKind::Screenshot, &["screenshot", "capture", "snap", "display"]),
        ];
        for &(kind, keywords) in builtins {
            self.upsert_entry(
                PaletteEntry::new(
                    kind.id(),
                    PaletteCategory::SystemAction,
                    kind.title(),
                    kind.subtitle(),
                    PaletteAction::System(kind),
                )
                .with_keywords(keywords),
            );
        }
    }

    #[inline]
    pub fn is_open(&self) -> bool {
        self.open
    }

    #[inline]
    pub fn active_trigger(&self) -> Option<PaletteTrigger> {
        self.trigger
    }

    #[inline]
    pub fn query(&self) -> &str {
        &self.query
    }

    #[inline]
    pub fn category_filter(&self) -> Option<PaletteCategory> {
        self.category_filter
    }

    #[inline]
    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    #[inline]
    pub fn entries(&self) -> &[PaletteEntry] {
        &self.entries
    }

    pub fn set_frecency_half_life_ms(&mut self, half_life_ms: u64) {
        self.half_life_ms = half_life_ms.max(1);
    }

    /// Open the command palette via `trigger`, resetting query and selection.
    pub fn open(&mut self, trigger: PaletteTrigger) {
        self.open = true;
        self.trigger = Some(trigger);
        self.query.clear();
        self.category_filter = None;
        self.selected_index = 0;
    }

    /// Close the command palette and clear transient query state.
    pub fn close(&mut self) {
        self.open = false;
        self.trigger = None;
        self.query.clear();
        self.category_filter = None;
        self.selected_index = 0;
    }

    /// Toggle the command palette via `Super+Space` or `Super+K`.
    /// Returns the new open state (`true` if now open).
    pub fn toggle(&mut self, trigger: PaletteTrigger) -> bool {
        if self.open {
            self.close();
            false
        } else {
            self.open(trigger);
            true
        }
    }

    pub fn set_query(&mut self, query: &str) {
        self.query.clear();
        self.query.push_str(query);
        self.selected_index = 0;
    }

    pub fn push_char(&mut self, ch: char) {
        self.query.push(ch);
        self.selected_index = 0;
    }

    pub fn pop_char(&mut self) {
        self.query.pop();
        self.selected_index = 0;
    }

    pub fn set_category_filter(&mut self, category: Option<PaletteCategory>) {
        self.category_filter = category;
        self.selected_index = 0;
    }

    /// Insert or replace an entry matching `entry.id`.
    pub fn upsert_entry(&mut self, entry: PaletteEntry) {
        if let Some(existing) = self.entries.iter_mut().find(|e| e.id == entry.id) {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
    }

    /// Remove all entries belonging to `category` (useful before re-syncing windows/workspaces/clipboard).
    pub fn clear_category(&mut self, category: PaletteCategory) {
        self.entries.retain(|e| e.category != category);
    }

    /// Record an execution of `id` at `now_ms`, updating decayed frecency score.
    pub fn record_execution(&mut self, id: &str, now_ms: u64) {
        if let Some(rec) = self.frecency.iter_mut().find(|r| r.id == id) {
            let elapsed = now_ms.saturating_sub(rec.last_used_ms);
            let decayed = decay_integer(rec.score, elapsed, self.half_life_ms);
            rec.score = decayed
                .saturating_add(FRECENCY_USE_BOOST)
                .min(MAX_FRECENCY_BONUS);
            rec.use_count = rec.use_count.saturating_add(1);
            rec.last_used_ms = now_ms;
        } else {
            self.frecency.push(FrecencyRecord {
                id: String::from(id),
                score: FRECENCY_USE_BOOST.min(MAX_FRECENCY_BONUS),
                use_count: 1,
                last_used_ms: now_ms,
            });
        }
    }

    /// Compute the current decayed frecency bonus for `id` at `now_ms`.
    pub fn frecency_bonus(&self, id: &str, now_ms: u64) -> u32 {
        let Some(rec) = self.frecency.iter().find(|r| r.id == id) else {
            return 0;
        };
        let elapsed = now_ms.saturating_sub(rec.last_used_ms);
        decay_integer(rec.score, elapsed, self.half_life_ms).min(MAX_FRECENCY_BONUS)
    }

    /// Search registered entries (plus inline calculator) for the current `query` at `now_ms`.
    pub fn search(&self, now_ms: u64) -> Vec<PaletteMatch> {
        self.search_query(&self.query, now_ms)
    }

    /// Search registered entries (plus inline calculator) for an explicit `query` at `now_ms`.
    pub fn search_query(&self, query: &str, now_ms: u64) -> Vec<PaletteMatch> {
        let mut results: Vec<PaletteMatch> = Vec::new();
        let trimmed = query.trim();

        // Inline calculator evaluation when allowed by category filter.
        let allow_calc = self.category_filter.is_none()
            || self.category_filter == Some(PaletteCategory::Calculator);
        if allow_calc {
            if let Some(answer) = eval_calculator(trimmed) {
                let expr_label = trimmed.strip_prefix('=').unwrap_or(trimmed).trim();
                results.push(PaletteMatch {
                    id: String::from("calc:inline"),
                    category: PaletteCategory::Calculator,
                    title: format!("= {}", answer),
                    subtitle: format!("Copy result of {}", expr_label),
                    action: PaletteAction::CopyCalculation(answer),
                    fuzzy_score: 500,
                    frecency_bonus: 0,
                    total_score: 500,
                });
            }
        }

        for entry in &self.entries {
            if let Some(filter) = self.category_filter {
                if entry.category != filter {
                    continue;
                }
            }

            let frec = self.frecency_bonus(&entry.id, now_ms);

            if trimmed.is_empty() {
                results.push(PaletteMatch {
                    id: entry.id.clone(),
                    category: entry.category,
                    title: entry.title.clone(),
                    subtitle: entry.subtitle.clone(),
                    action: entry.action.clone(),
                    fuzzy_score: 1,
                    frecency_bonus: frec,
                    total_score: 1u32.saturating_add(frec),
                });
                continue;
            }

            let mut best_fuzzy: Option<u32> = fuzzy_score(trimmed, &entry.title);
            for kw in &entry.keywords {
                if let Some(ks) = fuzzy_score(trimmed, kw) {
                    // Keywords carry 85% weight so direct title matches lead ties.
                    let weighted = (ks.saturating_mul(85)) / 100;
                    best_fuzzy = Some(best_fuzzy.map_or(weighted, |cur| cur.max(weighted)));
                }
            }
            if let Some(ss) = fuzzy_score(trimmed, &entry.subtitle) {
                // Subtitles carry 65% weight.
                let weighted = (ss.saturating_mul(65)) / 100;
                best_fuzzy = Some(best_fuzzy.map_or(weighted, |cur| cur.max(weighted)));
            }

            if let Some(fs) = best_fuzzy {
                results.push(PaletteMatch {
                    id: entry.id.clone(),
                    category: entry.category,
                    title: entry.title.clone(),
                    subtitle: entry.subtitle.clone(),
                    action: entry.action.clone(),
                    fuzzy_score: fs,
                    frecency_bonus: frec,
                    total_score: fs.saturating_add(frec),
                });
            }
        }

        // Deterministic descending score sort, breaking ties by category then title.
        results.sort_by(|a, b| {
            b.total_score
                .cmp(&a.total_score)
                .then_with(|| a.category.cmp(&b.category))
                .then_with(|| a.title.cmp(&b.title))
        });

        results
    }

    pub fn select_next(&mut self, now_ms: u64) {
        let count = self.search(now_ms).len();
        if count == 0 {
            self.selected_index = 0;
        } else {
            self.selected_index = (self.selected_index + 1) % count;
        }
    }

    pub fn select_prev(&mut self, now_ms: u64) {
        let count = self.search(now_ms).len();
        if count == 0 {
            self.selected_index = 0;
        } else if self.selected_index == 0 {
            self.selected_index = count - 1;
        } else {
            self.selected_index -= 1;
        }
    }

    /// Confirm the currently selected search match, record frecency, close the palette,
    /// and return its `PaletteAction`.
    pub fn execute_selected(&mut self, now_ms: u64) -> Option<PaletteAction> {
        let matches = self.search(now_ms);
        if matches.is_empty() {
            return None;
        }
        let idx = self.selected_index.min(matches.len() - 1);
        let chosen = matches[idx].clone();
        if chosen.category != PaletteCategory::Calculator {
            self.record_execution(&chosen.id, now_ms);
        }
        self.close();
        Some(chosen.action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_acronym_and_consecutive_bonuses_rank_accurately() {
        // Acronym match: "dnd" should beat a mid-word match for "Do Not Disturb".
        let acronym = fuzzy_score("dnd", "Do Not Disturb").expect("must match");
        let scattered = fuzzy_score("dnd", "Download Directory").expect("must match");
        assert!(
            acronym > scattered,
            "acronym score ({acronym}) must beat scattered mid-word score ({scattered})"
        );

        // Consecutive prefix match: "hot" should score higher on "Hotswap" than on "Health Output Toggle".
        let prefix_consec = fuzzy_score("hot", "Hotswap").expect("must match");
        let gapped_acro = fuzzy_score("hot", "Health Output Toggle").expect("must match");
        assert!(
            prefix_consec > gapped_acro,
            "consecutive prefix ({prefix_consec}) must beat gapped acronym ({gapped_acro})"
        );

        // Non-subsequence returns None.
        assert_eq!(fuzzy_score("xyz", "Hotswap"), None);
    }

    #[test]
    fn frecency_promotes_recent_items_and_decays_over_time() {
        let mut pal = CommandPalette::new();
        pal.set_frecency_half_life_ms(10_000);
        pal.upsert_entry(PaletteEntry::new(
            "app:alpha",
            PaletteCategory::App,
            "Alpha Notes",
            "Editor",
            PaletteAction::LaunchApp(String::from("Alpha Notes")),
        ));
        pal.upsert_entry(PaletteEntry::new(
            "app:atlas",
            PaletteCategory::App,
            "Atlas Notes",
            "Knowledge Base",
            PaletteAction::LaunchApp(String::from("Atlas Notes")),
        ));

        // Before execution, alphabetical tie-breaker puts Alpha before Atlas for "notes".
        let before = pal.search_query("notes", 1_000);
        assert_eq!(before[0].id, "app:alpha");

        // Record two executions of Atlas Notes -> frecency promotes Atlas to #1.
        pal.record_execution("app:atlas", 1_000);
        pal.record_execution("app:atlas", 1_500);
        let promoted = pal.search_query("notes", 2_000);
        assert_eq!(promoted[0].id, "app:atlas");
        assert!(promoted[0].frecency_bonus > 0);

        // After 10 half-lives (100_000 ms), frecency decays to 0.
        let decayed_bonus = pal.frecency_bonus("app:atlas", 102_000);
        assert_eq!(decayed_bonus, 0);
    }

    #[test]
    fn builtin_canonical_sexos_system_actions_present() {
        let pal = CommandPalette::new();
        let all = pal.search_query("", 0);
        let ids: Vec<&str> = all.iter().map(|m| m.id.as_str()).collect();
        for expected in [
            "sys:graft",
            "sys:prune",
            "sys:hotswap",
            "sys:reboot",
            "sys:lock",
            "sys:sleep",
            "sys:toggle-dnd",
            "sys:screenshot",
        ] {
            assert!(ids.contains(&expected), "missing built-in action {expected}");
        }

        // Verify canonical Reboot title and Graft/Prune/Hotswap searchability.
        let graft_hits = pal.search_query("graft", 0);
        assert_eq!(graft_hits[0].action, PaletteAction::System(SystemActionKind::Graft));

        let prune_hits = pal.search_query("prune", 0);
        assert_eq!(prune_hits[0].action, PaletteAction::System(SystemActionKind::Prune));

        let hotswap_hits = pal.search_query("hs", 0);
        assert!(hotswap_hits
            .iter()
            .any(|m| m.action == PaletteAction::System(SystemActionKind::Hotswap)));

        let reboot_hits = pal.search_query("reboot", 0);
        assert_eq!(reboot_hits[0].title, "Reboot");
        assert_eq!(reboot_hits[0].action, PaletteAction::System(SystemActionKind::Reboot));
    }

    #[test]
    fn calculator_evaluates_arithmetic_and_hex() {
        assert_eq!(eval_calculator("=2+2*8"), Some(String::from("18")));
        assert_eq!(eval_calculator("=(100 - 20) / 4"), Some(String::from("20")));
        assert_eq!(eval_calculator("=0xff + 1"), Some(String::from("256")));
        assert_eq!(eval_calculator("12 * 12"), Some(String::from("144")));
        assert_eq!(eval_calculator("=10 / 0"), None);
        assert_eq!(eval_calculator("hello"), None);

        let mut pal = CommandPalette::new();
        pal.open(PaletteTrigger::SuperSpace);
        pal.set_query("=6*7");
        let hits = pal.search(1_000);
        assert_eq!(hits[0].category, PaletteCategory::Calculator);
        assert_eq!(hits[0].title, "= 42");
        assert_eq!(
            pal.execute_selected(1_000),
            Some(PaletteAction::CopyCalculation(String::from("42")))
        );
        assert!(!pal.is_open());
    }

    #[test]
    fn trigger_toggle_and_category_filtering() {
        let mut pal = CommandPalette::new();
        assert!(!pal.is_open());
        assert!(pal.toggle(PaletteTrigger::SuperK));
        assert_eq!(pal.active_trigger(), Some(PaletteTrigger::SuperK));

        pal.upsert_entry(PaletteEntry::new(
            "ws:2",
            PaletteCategory::Workspace,
            "Space 3: Lab",
            "Switch to workspace 3",
            PaletteAction::SwitchWorkspace(2),
        ));
        pal.set_category_filter(Some(PaletteCategory::Workspace));
        let ws_only = pal.search(500);
        assert_eq!(ws_only.len(), 1);
        assert_eq!(ws_only[0].action, PaletteAction::SwitchWorkspace(2));

        assert!(!pal.toggle(PaletteTrigger::SuperSpace));
        assert!(!pal.is_open());
    }
}
