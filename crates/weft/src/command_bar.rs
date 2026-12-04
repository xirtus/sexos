// SPDX-License-Identifier: GPL-3.0-only
//! Unified macOS / Omarchy `Cmd/Ctrl+K` [`CommandBar`] overlay.
//!
//! Unites [`QuickOpen`] (actions and recent/indexed files), [`ShortcutRegistry`]
//! (desktop and app keybinds), and [`ThemePreset`] live theme switching into one
//! fuzzy-ranked keyboard-first command palette.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::dnd::{fuzzy_match_positions, QuickOpen, QuickOpenItem, QuickOpenKind};
use crate::geom::Rect;
use crate::input::{Key, Nav, Shortcut};
use crate::menu::Commands;
use crate::overlays::{ShortcutBinding, ShortcutCategory, ShortcutRegistry};
use crate::theme::{Mode, ThemePreset};

/// PS/2 set-1 scan code for `K` (`Ctrl+K` / `Cmd+K` trigger).
const KEY_K: u8 = 0x25;

/// Source category for an entry displayed inside [`CommandBar`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CommandBarCategory {
    /// Application or system action/command.
    Action,
    /// Keybind entry surfaced from [`ShortcutRegistry`].
    Shortcut,
    /// Curated [`ThemePreset`] switch.
    Theme,
    /// Recently opened or indexed file path.
    RecentFile,
}

impl CommandBarCategory {
    /// Human-readable badge/section label.
    pub const fn label(self) -> &'static str {
        match self {
            CommandBarCategory::Action => "Action",
            CommandBarCategory::Shortcut => "Shortcut",
            CommandBarCategory::Theme => "Theme",
            CommandBarCategory::RecentFile => "Recent",
        }
    }

    /// Default ordering priority when scores are equal (lower ranks first).
    const fn tie_order(self) -> u8 {
        match self {
            CommandBarCategory::Action => 0,
            CommandBarCategory::RecentFile => 1,
            CommandBarCategory::Theme => 2,
            CommandBarCategory::Shortcut => 3,
        }
    }
}

/// Typed payload carried by a [`CommandBarEntry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandBarPayload {
    Action(String),
    Theme(ThemePreset),
    Path(String),
}

/// One fuzzy-ranked row in [`CommandBar::results`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandBarEntry {
    /// Stable identifier (command id, theme slug, or file path).
    pub id: String,
    /// Primary title rendered in the row.
    pub title: String,
    /// Secondary subtitle (directory, description, or theme mode).
    pub subtitle: String,
    /// Optional shortcut chord badge (e.g. `"Ctrl+S"`, `"Super+Space"`).
    pub shortcut: Option<String>,
    /// Source category of this entry.
    pub category: CommandBarCategory,
    /// Fuzzy match score (higher ranks first).
    pub score: i32,
    /// Character indices in `title` that matched the query (for highlight spans).
    pub matched_positions: Vec<usize>,
    /// Typed payload emitted when accepted.
    pub payload: CommandBarPayload,
}

/// Outcome returned when interacting with [`CommandBar`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandBarOutcome {
    /// No state change (e.g. key ignored while closed).
    None,
    /// Open state, query, or highlight selection changed.
    Changed,
    /// User accepted an action or shortcut command by id.
    ExecuteAction(String),
    /// User selected a [`ThemePreset`] to apply.
    ApplyTheme(ThemePreset),
    /// User selected a recent or indexed file path to open.
    OpenPath(String),
    /// Overlay was dismissed (`Escape`, `Ctrl+K` while open, `close()`, or empty `Enter`).
    Dismissed,
}

/// Positioned result row inside a [`CommandBarLayout`].
#[derive(Clone, Debug, PartialEq)]
pub struct CommandBarRow {
    pub index: usize,
    pub rect: Rect,
    pub selected: bool,
}

/// Deterministic centered overlay geometry for rendering [`CommandBar`].
#[derive(Clone, Debug, PartialEq)]
pub struct CommandBarLayout {
    pub bounds: Rect,
    pub input_rect: Rect,
    pub rows: Vec<CommandBarRow>,
    pub total_matches: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueryScope {
    All,
    ActionsAndShortcuts,
    ShortcutsOnly,
    ThemesOnly,
    FilesOnly,
}

/// Unified `Cmd/Ctrl+K` command bar uniting [`QuickOpen`], [`ShortcutRegistry`],
/// and [`ThemePreset`] switching.
#[derive(Clone, Debug)]
pub struct CommandBar {
    open: bool,
    query: String,
    quick_open: QuickOpen,
    shortcuts: ShortcutRegistry,
    active_theme: ThemePreset,
    results: Vec<CommandBarEntry>,
    selected: usize,
}

impl Default for CommandBar {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandBar {
    /// Creates an empty [`CommandBar`] with all curated [`ThemePreset::ALL`] entries built in.
    pub fn new() -> Self {
        let mut bar = Self {
            open: false,
            query: String::new(),
            quick_open: QuickOpen::new(),
            shortcuts: ShortcutRegistry::new(),
            active_theme: ThemePreset::Noir,
            results: Vec::new(),
            selected: 0,
        };
        bar.recompute();
        bar
    }

    /// Creates a [`CommandBar`] pre-populated with SexOS / Omarchy default shortcuts
    /// and all curated [`ThemePreset::ALL`] entries.
    pub fn with_sexos_defaults() -> Self {
        let mut bar = Self {
            open: false,
            query: String::new(),
            quick_open: QuickOpen::new(),
            shortcuts: ShortcutRegistry::with_sexos_defaults(),
            active_theme: ThemePreset::Noir,
            results: Vec::new(),
            selected: 0,
        };
        bar.recompute();
        bar
    }

    /// Returns `true` if `key` is the universal `Ctrl+K` (`Cmd+K`) trigger chord.
    pub fn is_trigger_key(key: &Key) -> bool {
        Shortcut::new(KEY_K, true, false).matches(key)
    }

    /// Returns `true` when the overlay is currently visible.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the overlay, clears the query, and refreshes ranked results.
    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.recompute();
    }

    /// Opens the overlay with a pre-filled scope prefix or initial query (e.g. `">"` or `"theme:"`).
    pub fn open_with_query(&mut self, query: &str) {
        self.open = true;
        self.query = String::from(query);
        self.recompute();
    }

    /// Closes the overlay, returning [`CommandBarOutcome::Dismissed`] if it was open.
    pub fn close(&mut self) -> CommandBarOutcome {
        if self.open {
            self.open = false;
            CommandBarOutcome::Dismissed
        } else {
            CommandBarOutcome::None
        }
    }

    /// Toggles the overlay open or closed.
    pub fn toggle(&mut self) -> CommandBarOutcome {
        if self.open {
            self.close()
        } else {
            self.open();
            CommandBarOutcome::Changed
        }
    }

    /// Returns the current search query.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Updates the search query and recomputes fuzzy-ranked results across all sources.
    pub fn set_query(&mut self, query: &str) {
        self.query = String::from(query);
        self.recompute();
    }

    /// Returns the current fuzzy-ranked entries (best match first).
    pub fn results(&self) -> &[CommandBarEntry] {
        &self.results
    }

    /// Returns the currently highlighted row index.
    pub fn selected_index(&self) -> usize {
        self.selected
    }

    /// Returns the currently highlighted [`CommandBarEntry`], if any.
    pub fn selected_entry(&self) -> Option<&CommandBarEntry> {
        self.results.get(self.selected)
    }

    /// Moves the selection highlight by `delta` with wrap-around.
    pub fn move_selection(&mut self, delta: isize) {
        let len = self.results.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let next = (self.selected as isize + delta).rem_euclid(len as isize);
        self.selected = next as usize;
    }

    /// Accepts the currently highlighted entry, closing the bar and returning the typed outcome.
    pub fn accept_selected(&mut self) -> CommandBarOutcome {
        self.accept_index(self.selected)
    }

    /// Accepts the entry at `index` (e.g. pointer click), closing the bar.
    pub fn accept_index(&mut self, index: usize) -> CommandBarOutcome {
        let picked = self.results.get(index).map(|e| e.payload.clone());
        self.open = false;
        match picked {
            Some(CommandBarPayload::Action(id)) => CommandBarOutcome::ExecuteAction(id),
            Some(CommandBarPayload::Theme(preset)) => {
                self.active_theme = preset;
                self.recompute();
                CommandBarOutcome::ApplyTheme(preset)
            }
            Some(CommandBarPayload::Path(path)) => CommandBarOutcome::OpenPath(path),
            None => CommandBarOutcome::Dismissed,
        }
    }

    /// Processes a keyboard event.
    ///
    /// Handles `Ctrl+K` even while closed (to open the bar) and while open (to dismiss).
    pub fn handle_key(&mut self, key: Key) -> CommandBarOutcome {
        if Self::is_trigger_key(&key) {
            return self.toggle();
        }
        if !self.open {
            return CommandBarOutcome::None;
        }
        match key.nav() {
            Some(Nav::Escape) => return self.close(),
            Some(Nav::Enter) => return self.accept_selected(),
            Some(Nav::Up) => {
                self.move_selection(-1);
                return CommandBarOutcome::Changed;
            }
            Some(Nav::Down) => {
                self.move_selection(1);
                return CommandBarOutcome::Changed;
            }
            Some(Nav::Home) => {
                self.selected = 0;
                return CommandBarOutcome::Changed;
            }
            Some(Nav::End) => {
                if !self.results.is_empty() {
                    self.selected = self.results.len() - 1;
                }
                return CommandBarOutcome::Changed;
            }
            Some(Nav::Backspace) => {
                if self.query.pop().is_some() {
                    self.recompute();
                    return CommandBarOutcome::Changed;
                }
                return CommandBarOutcome::None;
            }
            _ => {}
        }
        if let Some(ch) = key.insert() {
            self.query.push(ch);
            self.recompute();
            return CommandBarOutcome::Changed;
        }
        CommandBarOutcome::None
    }

    /// Registers an executable action into the unified bar's [`QuickOpen`] index.
    pub fn add_action(
        &mut self,
        id: impl Into<String>,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        keywords: impl Into<String>,
    ) {
        let id = id.into();
        let item = QuickOpenItem::command(id.clone(), title)
            .with_subtitle(subtitle)
            .with_keywords(keywords);
        let mut items: Vec<QuickOpenItem> = self
            .quick_open
            .items()
            .iter()
            .filter(|existing| !(existing.kind == QuickOpenKind::Command && existing.id == id))
            .cloned()
            .collect();
        items.push(item);
        self.quick_open.set_items(items);
        self.recompute();
    }

    /// Imports palette-visible commands from a Weft [`Commands`] registry and merges
    /// their keybinds into the bar's [`ShortcutRegistry`].
    pub fn register_commands(&mut self, commands: &Commands, category: ShortcutCategory) {
        self.shortcuts.extend_from_commands(commands, category);
        let mut items: Vec<QuickOpenItem> = self.quick_open.items().to_vec();
        for cmd in commands.all() {
            if !cmd.in_palette || !cmd.enabled {
                continue;
            }
            items.retain(|existing| !(existing.kind == QuickOpenKind::Command && existing.id == cmd.id));
            items.push(
                QuickOpenItem::command(cmd.id.as_str(), cmd.label.as_str())
                    .with_keywords(cmd.keywords.as_str()),
            );
        }
        self.quick_open.set_items(items);
        self.recompute();
    }

    /// Adds or promotes a recent file path (deduplicated, newest first).
    pub fn add_recent_file(&mut self, path: impl Into<String>) {
        let path_str = path.into();
        let mut items: Vec<QuickOpenItem> = self
            .quick_open
            .items()
            .iter()
            .filter(|existing| {
                !matches!(existing.kind, QuickOpenKind::Recent | QuickOpenKind::File)
                    || existing.id != path_str
            })
            .cloned()
            .collect();
        let item = QuickOpenItem::file(path_str).with_kind(QuickOpenKind::Recent);
        items.insert(0, item);
        self.quick_open.set_items(items);
        self.recompute();
    }

    /// Adds an indexed file path to the [`QuickOpen`] backing store.
    pub fn add_file(&mut self, path: impl Into<String>) {
        let path_str = path.into();
        if self.quick_open.items().iter().any(|existing| {
            matches!(existing.kind, QuickOpenKind::Recent | QuickOpenKind::File)
                && existing.id == path_str
        }) {
            return;
        }
        self.quick_open.push_item(QuickOpenItem::file(path_str));
        self.recompute();
    }

    /// Replaces the backing [`QuickOpen`] model wholesale.
    pub fn set_quick_open(&mut self, quick_open: QuickOpen) {
        self.quick_open = quick_open;
        self.recompute();
    }

    /// Returns a read-only view of the backing [`QuickOpen`] store.
    pub fn quick_open(&self) -> &QuickOpen {
        &self.quick_open
    }

    /// Replaces the backing [`ShortcutRegistry`] wholesale.
    pub fn set_shortcuts(&mut self, registry: ShortcutRegistry) {
        self.shortcuts = registry;
        self.recompute();
    }

    /// Registers or overrides a single [`ShortcutBinding`].
    pub fn register_shortcut(&mut self, binding: ShortcutBinding) {
        self.shortcuts.register(binding);
        self.recompute();
    }

    /// Returns a read-only view of the backing [`ShortcutRegistry`].
    pub fn shortcuts(&self) -> &ShortcutRegistry {
        &self.shortcuts
    }

    /// Sets the currently active [`ThemePreset`] (highlighted with `"Active"` in the list).
    pub fn set_active_theme(&mut self, preset: ThemePreset) {
        self.active_theme = preset;
        self.recompute();
    }

    /// Returns the currently active [`ThemePreset`].
    pub fn active_theme(&self) -> ThemePreset {
        self.active_theme
    }

    /// Computes deterministic centered modal geometry for rendering inside `viewport`.
    pub fn layout(&self, viewport: Rect, max_visible: usize) -> CommandBarLayout {
        const MAX_W: f32 = 620.0;
        const MARGIN: f32 = 24.0;
        const PAD: f32 = 12.0;
        const INPUT_H: f32 = 40.0;
        const INPUT_GAP: f32 = 8.0;
        const ROW_H: f32 = 36.0;
        const ROW_GAP: f32 = 2.0;

        let visible_count = self.results.len().min(max_visible);
        let list_h = if visible_count == 0 {
            0.0
        } else {
            visible_count as f32 * ROW_H + (visible_count.saturating_sub(1)) as f32 * ROW_GAP
        };
        let total_h = PAD * 2.0 + INPUT_H + if visible_count > 0 { INPUT_GAP + list_h } else { 0.0 };

        let card_w = (viewport.w - MARGIN * 2.0).clamp(240.0, MAX_W).min(viewport.w.max(0.0));
        let card_h = total_h.min((viewport.h - MARGIN * 2.0).max(INPUT_H + PAD * 2.0));
        let card_x = viewport.x + ((viewport.w - card_w) * 0.5).max(0.0);
        // Spotlight-style upper-third placement.
        let card_y = viewport.y + ((viewport.h - card_h) * 0.22).max(MARGIN.min(viewport.h * 0.1));
        let bounds = Rect::new(card_x, card_y, card_w, card_h);

        let inner_x = bounds.x + PAD;
        let inner_w = (bounds.w - PAD * 2.0).max(0.0);
        let input_rect = Rect::new(inner_x, bounds.y + PAD, inner_w, INPUT_H);

        let mut rows = Vec::with_capacity(visible_count);
        let mut y = input_rect.y + input_rect.h + INPUT_GAP;
        for index in 0..visible_count {
            if y + ROW_H > bounds.y + bounds.h {
                break;
            }
            rows.push(CommandBarRow {
                index,
                rect: Rect::new(inner_x, y, inner_w, ROW_H),
                selected: index == self.selected,
            });
            y += ROW_H + ROW_GAP;
        }

        CommandBarLayout {
            bounds,
            input_rect,
            rows,
            total_matches: self.results.len(),
        }
    }

    fn parse_scope(query: &str) -> (QueryScope, &str) {
        let trimmed = query.trim_start();
        if let Some(rest) = trimmed.strip_prefix('>') {
            (QueryScope::ActionsAndShortcuts, rest.trim_start())
        } else if let Some(rest) = trimmed.strip_prefix('?') {
            (QueryScope::ShortcutsOnly, rest.trim_start())
        } else if let Some(rest) = trimmed
            .strip_prefix("theme:")
            .or_else(|| trimmed.strip_prefix("Theme:"))
            .or_else(|| trimmed.strip_prefix("t:"))
        {
            (QueryScope::ThemesOnly, rest.trim_start())
        } else if trimmed.starts_with('/') || trimmed.starts_with('~') {
            (QueryScope::FilesOnly, trimmed)
        } else {
            (QueryScope::All, trimmed)
        }
    }

    fn recompute(&mut self) {
        let (scope, needle) = Self::parse_scope(&self.query);
        let mut scored: Vec<(CommandBarEntry, usize)> = Vec::new();
        let mut order: usize = 0;

        // Track command IDs already represented by QuickOpen actions so we enrich them
        // with their shortcut chord instead of emitting duplicates from ShortcutRegistry.
        let mut action_ids: Vec<&str> = Vec::new();

        // 1. Actions & Recent/Indexed Files from QuickOpen.
        for item in self.quick_open.items() {
            match item.kind {
                QuickOpenKind::Command | QuickOpenKind::Symbol => {
                    if !matches!(scope, QueryScope::All | QueryScope::ActionsAndShortcuts) {
                        continue;
                    }
                    action_ids.push(item.id.as_str());
                    let chord = self
                        .shortcuts
                        .all()
                        .iter()
                        .find(|b| b.command_id.as_deref() == Some(item.id.as_str()))
                        .map(|b| b.chord.clone());

                    let extra = chord.as_deref().unwrap_or("");
                    if let Some((score, matched_positions)) = score_candidate(
                        needle,
                        &item.title,
                        &item.subtitle,
                        &item.id,
                        &item.keywords,
                        extra,
                        CommandBarCategory::Action.label(),
                    ) {
                        scored.push((
                            CommandBarEntry {
                                id: item.id.clone(),
                                title: item.title.clone(),
                                subtitle: item.subtitle.clone(),
                                shortcut: chord,
                                category: CommandBarCategory::Action,
                                score,
                                matched_positions,
                                payload: CommandBarPayload::Action(item.id.clone()),
                            },
                            order,
                        ));
                    }
                    order += 1;
                }
                QuickOpenKind::Recent | QuickOpenKind::File => {
                    if !matches!(scope, QueryScope::All | QueryScope::FilesOnly) {
                        continue;
                    }
                    let recent_bonus = if item.kind == QuickOpenKind::Recent { 4 } else { 0 };
                    if let Some((score, matched_positions)) = score_candidate(
                        needle,
                        &item.title,
                        &item.subtitle,
                        &item.id,
                        &item.keywords,
                        "",
                        CommandBarCategory::RecentFile.label(),
                    ) {
                        scored.push((
                            CommandBarEntry {
                                id: item.id.clone(),
                                title: item.title.clone(),
                                subtitle: item.subtitle.clone(),
                                shortcut: None,
                                category: CommandBarCategory::RecentFile,
                                score: score + recent_bonus,
                                matched_positions,
                                payload: CommandBarPayload::Path(item.id.clone()),
                            },
                            order,
                        ));
                    }
                    order += 1;
                }
            }
        }

        // 2. Curated ThemePresets (Noir, Alabaster, Nord, Tokyo Night, Rose Pine).
        if matches!(scope, QueryScope::All | QueryScope::ThemesOnly) {
            for &preset in ThemePreset::ALL {
                let mode_str = match preset.mode() {
                    Mode::Light => "Light",
                    Mode::Dark => "Dark",
                    Mode::HighContrast => "High Contrast",
                };
                let subtitle = if preset == self.active_theme {
                    format!("Theme · {mode_str} · Active")
                } else {
                    format!("Theme · {mode_str}")
                };
                let title = format!("Theme: {}", preset.label());
                let keywords = format!("theme preset appearance color {} {}", preset.name(), mode_str);

                // Match against both short label ("Nord") and prefixed title ("Theme: Nord")
                // so typing "nord" scores as an exact/prefix hit!
                let label_match = score_candidate(
                    needle,
                    preset.label(),
                    &subtitle,
                    preset.name(),
                    &keywords,
                    "",
                    CommandBarCategory::Theme.label(),
                )
                .map(|(s, pos)| {
                    // Offset matched positions by `"Theme: ".len()` (7 chars) for `title`.
                    let shifted = pos.into_iter().map(|i| i + 7).collect();
                    (s, shifted)
                });
                let full_match = score_candidate(
                    needle,
                    &title,
                    &subtitle,
                    preset.name(),
                    &keywords,
                    "",
                    CommandBarCategory::Theme.label(),
                );
                let best = match (label_match, full_match) {
                    (Some(a), Some(b)) => Some(if a.0 >= b.0 { a } else { b }),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };

                if let Some((score, matched_positions)) = best {
                    scored.push((
                        CommandBarEntry {
                            id: format!("theme.{}", preset.name()),
                            title,
                            subtitle,
                            shortcut: None,
                            category: CommandBarCategory::Theme,
                            score,
                            matched_positions,
                            payload: CommandBarPayload::Theme(preset),
                        },
                        order,
                    ));
                }
                order += 1;
            }
        }

        // 3. Shortcuts from ShortcutRegistry (skipping ones already merged into Actions).
        if matches!(
            scope,
            QueryScope::All | QueryScope::ActionsAndShortcuts | QueryScope::ShortcutsOnly
        ) {
            for binding in self.shortcuts.all() {
                if let Some(ref cid) = binding.command_id {
                    if action_ids.iter().any(|id| *id == cid.as_str()) {
                        continue;
                    }
                }
                let action_id = binding
                    .command_id
                    .clone()
                    .unwrap_or_else(|| binding.label.clone());
                let subtitle = if binding.description.is_empty() {
                    String::from(binding.category.label())
                } else {
                    binding.description.clone()
                };

                if let Some((score, matched_positions)) = score_candidate(
                    needle,
                    &binding.label,
                    &subtitle,
                    &action_id,
                    binding.category.label(),
                    &binding.chord,
                    CommandBarCategory::Shortcut.label(),
                ) {
                    scored.push((
                        CommandBarEntry {
                            id: action_id.clone(),
                            title: binding.label.clone(),
                            subtitle,
                            shortcut: Some(binding.chord.clone()),
                            category: CommandBarCategory::Shortcut,
                            score,
                            matched_positions,
                            payload: CommandBarPayload::Action(action_id),
                        },
                        order,
                    ));
                }
                order += 1;
            }
        }

        scored.sort_by(|(a, a_ord), (b, b_ord)| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.category.tie_order().cmp(&b.category.tie_order()))
                .then_with(|| a_ord.cmp(b_ord))
        });

        self.results = scored.into_iter().map(|(e, _)| e).collect();
        self.selected = 0;
    }
}

/// Computes the best fuzzy score across title, subtitle, id, keywords, shortcut chord,
/// and category label, returning `(score, title_matched_positions)`.
fn score_candidate(
    needle: &str,
    title: &str,
    subtitle: &str,
    id: &str,
    keywords: &str,
    shortcut: &str,
    category_label: &str,
) -> Option<(i32, Vec<usize>)> {
    if needle.is_empty() {
        return Some((0, Vec::new()));
    }

    let exact_bonus = if title.eq_ignore_ascii_case(needle) || id.eq_ignore_ascii_case(needle) {
        80
    } else if title.to_ascii_lowercase().starts_with(&needle.to_ascii_lowercase()) {
        32
    } else {
        0
    };

    let title_m = fuzzy_match_positions(needle, title).map(|(s, pos)| (s + 16 + exact_bonus, pos));
    let id_m = fuzzy_match_positions(needle, id).map(|(s, _)| (s + 4 + exact_bonus / 2, Vec::new()));
    let chord_m = if shortcut.is_empty() {
        None
    } else {
        fuzzy_match_positions(needle, shortcut).map(|(s, _)| (s + 8, Vec::new()))
    };
    let sub_m = if subtitle.is_empty() {
        None
    } else {
        fuzzy_match_positions(needle, subtitle).map(|(s, _)| (s - 4, Vec::new()))
    };
    let kw_m = if keywords.is_empty() {
        None
    } else {
        fuzzy_match_positions(needle, keywords).map(|(s, _)| (s - 6, Vec::new()))
    };
    let cat_m = fuzzy_match_positions(needle, category_label).map(|(s, _)| (s - 10, Vec::new()));

    [title_m, chord_m, id_m, sub_m, kw_m, cat_m]
        .into_iter()
        .flatten()
        .max_by_key(|(s, _)| *s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::code;
    use crate::menu::Command;

    fn sample_bar() -> CommandBar {
        let mut bar = CommandBar::with_sexos_defaults();
        let mut cmds = Commands::default();
        cmds.add(
            Command::new("edit.save", "Save Document")
                .shortcut("Ctrl+S")
                .keywords("write disk file"),
        );
        cmds.add(
            Command::new("view.zen", "Toggle Zen Mode")
                .keywords("focus distraction free"),
        );
        bar.register_commands(&cmds, ShortcutCategory::App);
        bar.add_recent_file("/home/x/Projects/Sex/crates/weft/src/lib.rs");
        bar.add_recent_file("/home/x/Documents/notes.md");
        bar
    }

    #[test]
    fn ctrl_k_opens_and_dismisses_and_escape_dismisses() {
        let mut bar = sample_bar();
        assert!(!bar.is_open());

        // Non-trigger keys are ignored while closed.
        assert_eq!(bar.handle_key(Key::typed('a')), CommandBarOutcome::None);
        assert!(!bar.is_open());

        // Ctrl+K opens the command bar.
        let ctrl_k = Key::ctrl(KEY_K);
        assert!(CommandBar::is_trigger_key(&ctrl_k));
        assert_eq!(bar.handle_key(ctrl_k), CommandBarOutcome::Changed);
        assert!(bar.is_open());
        assert!(!bar.results().is_empty());

        // Escape dismisses.
        assert_eq!(
            bar.handle_key(Key::new(code::ESCAPE)),
            CommandBarOutcome::Dismissed
        );
        assert!(!bar.is_open());

        // Re-open with Ctrl+K and toggle closed with Ctrl+K again.
        assert_eq!(bar.handle_key(ctrl_k), CommandBarOutcome::Changed);
        assert!(bar.is_open());
        assert_eq!(bar.handle_key(ctrl_k), CommandBarOutcome::Dismissed);
        assert!(!bar.is_open());
    }

    #[test]
    fn fuzzy_ranks_across_actions_shortcuts_themes_and_recent_files() {
        let mut bar = sample_bar();
        bar.open();

        // 1. Action enriched with ShortcutRegistry chord (and not duplicated).
        bar.set_query("save doc");
        let top = bar.selected_entry().expect("save match");
        assert_eq!(top.category, CommandBarCategory::Action);
        assert_eq!(top.id, "edit.save");
        assert_eq!(top.shortcut.as_deref(), Some("Ctrl+S"));
        assert!(!top.matched_positions.is_empty());
        assert_eq!(
            bar.results().iter().filter(|e| e.id == "edit.save").count(),
            1,
            "action and shortcut with same command_id must be deduplicated"
        );
        assert_eq!(
            bar.accept_selected(),
            CommandBarOutcome::ExecuteAction(String::from("edit.save"))
        );

        // 2. Theme preset switching returns ApplyTheme(ThemePreset) and updates active theme.
        bar.open();
        bar.set_query("tokyo night");
        let theme_hit = bar.selected_entry().expect("tokyo night theme");
        assert_eq!(theme_hit.category, CommandBarCategory::Theme);
        assert_eq!(
            bar.accept_selected(),
            CommandBarOutcome::ApplyTheme(ThemePreset::TokyoNight)
        );
        assert_eq!(bar.active_theme(), ThemePreset::TokyoNight);
        assert!(!bar.is_open());

        // 3. Recent file opens with OpenPath.
        bar.open();
        bar.set_query("notes.md");
        let file_hit = bar.selected_entry().expect("notes.md recent file");
        assert_eq!(file_hit.category, CommandBarCategory::RecentFile);
        assert_eq!(
            bar.accept_selected(),
            CommandBarOutcome::OpenPath(String::from("/home/x/Documents/notes.md"))
        );

        // 4. Desktop shortcut from ShortcutRegistry executes its command id.
        bar.open();
        bar.set_query("Super+Space");
        let sc_hit = bar.selected_entry().expect("Silk Launcher shortcut");
        assert_eq!(sc_hit.category, CommandBarCategory::Shortcut);
        assert_eq!(sc_hit.shortcut.as_deref(), Some("Super+Space"));
        assert_eq!(
            bar.accept_selected(),
            CommandBarOutcome::ExecuteAction(String::from("silk.launcher"))
        );
    }

    #[test]
    fn scope_prefixes_filter_categories_cleanly() {
        let mut bar = sample_bar();
        bar.open();

        // `theme:` restricts strictly to ThemePreset::ALL.
        bar.set_query("theme:");
        assert_eq!(bar.results().len(), ThemePreset::ALL.len());
        assert!(bar
            .results()
            .iter()
            .all(|e| e.category == CommandBarCategory::Theme));

        // `?` restricts strictly to Shortcuts.
        bar.set_query("?");
        assert!(!bar.results().is_empty());
        assert!(bar
            .results()
            .iter()
            .all(|e| e.category == CommandBarCategory::Shortcut));

        // `>` restricts strictly to Actions + Shortcuts.
        bar.set_query(">");
        assert!(!bar.results().is_empty());
        assert!(bar.results().iter().all(|e| matches!(
            e.category,
            CommandBarCategory::Action | CommandBarCategory::Shortcut
        )));

        // `/` restricts strictly to Recent/Indexed files.
        bar.set_query("/home");
        assert_eq!(bar.results().len(), 2);
        assert!(bar
            .results()
            .iter()
            .all(|e| e.category == CommandBarCategory::RecentFile));
    }

    #[test]
    fn keyboard_typing_navigation_and_enter_execution() {
        let mut bar = sample_bar();
        bar.open();

        for ch in "theme:n".chars() {
            assert_eq!(bar.handle_key(Key::typed(ch)), CommandBarOutcome::Changed);
        }
        assert_eq!(bar.query(), "theme:n");
        // Matches Noir, Nord, Tokyo Night, Rose Pine (contains 'n').
        assert!(bar.results().len() >= 2);

        // Move down then back up wraps cleanly.
        assert_eq!(bar.selected_index(), 0);
        assert_eq!(
            bar.handle_key(Key::new(code::DOWN)),
            CommandBarOutcome::Changed
        );
        assert_eq!(bar.selected_index(), 1);
        assert_eq!(
            bar.handle_key(Key::new(code::UP)),
            CommandBarOutcome::Changed
        );
        assert_eq!(bar.selected_index(), 0);

        // Backspace trims query.
        assert_eq!(
            bar.handle_key(Key::new(code::BACKSPACE)),
            CommandBarOutcome::Changed
        );
        assert_eq!(bar.query(), "theme:");
        assert_eq!(bar.results().len(), ThemePreset::ALL.len());

        // Type "nord" and press Enter -> ApplyTheme(Nord).
        for ch in "nord".chars() {
            assert_eq!(bar.handle_key(Key::typed(ch)), CommandBarOutcome::Changed);
        }
        assert_eq!(
            bar.handle_key(Key::new(code::ENTER)),
            CommandBarOutcome::ApplyTheme(ThemePreset::Nord)
        );
        assert!(!bar.is_open());
    }

    #[test]
    fn layout_is_centered_bounded_and_reflects_selection() {
        let mut bar = sample_bar();
        bar.open();
        bar.set_query("theme:");
        bar.move_selection(2);

        let viewport = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let layout = bar.layout(viewport, 8);
        assert_eq!(layout.total_matches, ThemePreset::ALL.len());
        assert_eq!(layout.rows.len(), ThemePreset::ALL.len());
        assert!(layout.bounds.x >= viewport.x);
        assert!(layout.bounds.x + layout.bounds.w <= viewport.x + viewport.w);
        assert!(layout.bounds.y >= viewport.y);
        assert!(layout.bounds.y + layout.bounds.h <= viewport.y + viewport.h);
        assert!(layout.rows[2].selected);
        assert!(!layout.rows[0].selected);
    }
}
