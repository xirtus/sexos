// SPDX-License-Identifier: GPL-3.0-only
//! Self-Hosting `Jot` IDE Live Workspace Controller (`#![no_std]` + `alloc`).
//!
//! Integrates multi-tab buffer management, LSP diagnostics (Error/Warning/Hint
//! squiggles and jump-to-next-error), prefix-filtered autocomplete popup,
//! goto-definition navigation with jump history, DAP breakpoint/step/watch
//! drawer state, and Git-Blame / Gutter Diff (`Added`/`Modified`/`Deleted`
//! line bars + inline blame tooltip) into one deterministic IDE controller.

#![forbid(unsafe_code)]
#![allow(dead_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Maximum navigation history entries retained for goto-definition back-jumps.
pub const MAX_JUMP_HISTORY: usize = 64;

/// Maximum autocomplete items rendered in a single snapshot.
pub const MAX_AUTOCOMPLETE_VISIBLE: usize = 32;

// ---------------------------------------------------------------------------
// LSP Diagnostics & Autocomplete Types
// ---------------------------------------------------------------------------

/// Severity level for an LSP diagnostic squiggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticSeverity {
    /// Fatal compile or semantic error (red squiggle).
    Error,
    /// Non-fatal compiler or lint warning (amber squiggle).
    Warning,
    /// Style or refactor hint (muted squiggle).
    Hint,
}

/// Single LSP diagnostic attached to a workspace file and line span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspDiagnostic {
    /// Workspace-relative file path (e.g. `apps/jot/src/main.rs`).
    pub path: String,
    /// 1-based line number.
    pub line: u32,
    /// 1-based inclusive start column.
    pub col_start: u32,
    /// 1-based exclusive end column.
    pub col_end: u32,
    /// Diagnostic severity (`Error`, `Warning`, `Hint`).
    pub severity: DiagnosticSeverity,
    /// Optional diagnostic code (e.g. `"E0308"`).
    pub code: Option<String>,
    /// Human-readable diagnostic message.
    pub message: String,
    /// Diagnostic source identifier (e.g. `"rustc"`, `"jot-lsp"`).
    pub source: String,
}

impl LspDiagnostic {
    /// Construct a new [`LspDiagnostic`] with normalized 1-based coordinates.
    pub fn new(
        path: impl Into<String>,
        line: u32,
        col_start: u32,
        col_end: u32,
        severity: DiagnosticSeverity,
        message: impl Into<String>,
    ) -> Self {
        let norm_line = line.max(1);
        let norm_start = col_start.max(1);
        let norm_end = col_end.max(norm_start);
        Self {
            path: path.into(),
            line: norm_line,
            col_start: norm_start,
            col_end: norm_end,
            severity,
            code: None,
            message: message.into(),
            source: String::from("jot-lsp"),
        }
    }

    /// Attach an optional diagnostic code.
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    /// Attach a custom diagnostic source label.
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }
}

/// Kind of symbol offered in the autocomplete popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    Function,
    Struct,
    Enum,
    Variable,
    Keyword,
    Module,
    Field,
    Method,
    Constant,
    Snippet,
}

/// Single candidate entry in the prefix-filtered autocomplete popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    /// Display label shown in the popup list.
    pub label: String,
    /// Text inserted into the buffer when accepted.
    pub insert_text: String,
    /// Secondary signature or type detail.
    pub detail: String,
    /// Semantic completion kind.
    pub kind: CompletionKind,
    /// Lower values sort earlier when prefix match quality ties.
    pub sort_priority: u16,
}

impl CompletionItem {
    /// Create a new [`CompletionItem`] whose `insert_text` defaults to `label`.
    pub fn new(
        label: impl Into<String>,
        detail: impl Into<String>,
        kind: CompletionKind,
    ) -> Self {
        let label_str = label.into();
        Self {
            insert_text: label_str.clone(),
            label: label_str,
            detail: detail.into(),
            kind,
            sort_priority: 100,
        }
    }

    /// Override the inserted text separately from the display label.
    pub fn with_insert_text(mut self, insert_text: impl Into<String>) -> Self {
        self.insert_text = insert_text.into();
        self
    }

    /// Override the sort priority (lower sorts first).
    pub fn with_priority(mut self, sort_priority: u16) -> Self {
        self.sort_priority = sort_priority;
        self
    }
}

/// Symbol definition location used by goto-definition navigation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolLocation {
    /// Target file path.
    pub path: String,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number.
    pub col: u32,
    /// Resolved symbol name.
    pub symbol: String,
}

/// Saved cursor location in the goto-definition jump stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JumpPoint {
    /// File path jumped from.
    pub path: String,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number.
    pub col: u32,
}

// ---------------------------------------------------------------------------
// DAP Drawer Types
// ---------------------------------------------------------------------------

/// Execution state of the integrated Debug Adapter Protocol (DAP) session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DapRunState {
    Disconnected,
    Running,
    Paused,
    Terminated,
}

impl DapRunState {
    /// Canonical SexOS status label for the DAP run state.
    pub fn label(self) -> &'static str {
        match self {
            Self::Disconnected => "Idle",
            Self::Running => "Running",
            Self::Paused => "Paused",
            Self::Terminated => "Terminated",
        }
    }
}

/// Last stepping command issued while paused in the debugger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DapStepKind {
    StepOver,
    StepInto,
    StepOut,
}

/// Line breakpoint tracked by the IDE workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DapBreakpoint {
    /// File path containing the breakpoint.
    pub path: String,
    /// 1-based line number.
    pub line: u32,
    /// Whether the breakpoint is active.
    pub enabled: bool,
    /// Optional conditional expression.
    pub condition: Option<String>,
    /// Number of times this breakpoint has been hit.
    pub hit_count: u32,
}

/// Watch expression row inside the DAP drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchVariable {
    /// Evaluated expression string (e.g. `frame.rip`).
    pub expression: String,
    /// Latest formatted value.
    pub value: String,
    /// Static or dynamic type label.
    pub type_name: String,
    /// True if the value changed on the most recent update.
    pub changed: bool,
}

/// Compact call-stack frame displayed in the DAP drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallStackFrame {
    /// Frame identifier (0 = top-of-stack).
    pub id: u32,
    /// Function or symbol name.
    pub name: String,
    /// Source file path.
    pub path: String,
    /// 1-based line number.
    pub line: u32,
}

// ---------------------------------------------------------------------------
// Git-Blame & Gutter Diff Types
// ---------------------------------------------------------------------------

/// Git working-tree diff classification for a gutter bar marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GutterDiffKind {
    /// Newly added line not present in the Git HEAD baseline.
    Added,
    /// Existing line whose content differs from Git HEAD.
    Modified,
    /// One or more baseline lines deleted immediately at/after this line.
    Deleted,
}

/// Combined gutter marker for a single 1-based editor line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GutterMarker {
    /// 1-based line number in the active buffer.
    pub line: u32,
    /// Optional Git diff bar kind (`Added`, `Modified`, `Deleted`).
    pub diff_kind: Option<GutterDiffKind>,
    /// Whether a DAP breakpoint is set on this line.
    pub has_breakpoint: bool,
    /// Whether the DAP execution pointer is currently paused on this line.
    pub is_exec_line: bool,
    /// Highest-priority LSP diagnostic severity present on this line, if any.
    pub diagnostic_severity: Option<DiagnosticSeverity>,
}

/// Per-line Git blame metadata attached to a buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameLineInfo {
    /// 1-based line number.
    pub line: u32,
    /// Short commit hash (e.g. `"a1b2c3d4"`).
    pub commit_short: String,
    /// Commit author name.
    pub author: String,
    /// Human-readable commit date/timestamp (e.g. `"2026-12-03"`).
    pub date: String,
    /// First-line commit summary.
    pub summary: String,
}

/// Rendered inline blame tooltip for the hovered or active line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameTooltip {
    /// 1-based line number the tooltip applies to.
    pub line: u32,
    /// Short commit hash.
    pub commit_short: String,
    /// Commit author name.
    pub author: String,
    /// Commit date string.
    pub date: String,
    /// Commit summary text.
    pub summary: String,
    /// Pre-formatted single-line inline tooltip text.
    pub formatted: String,
}

// ---------------------------------------------------------------------------
// Workspace Buffer & Internal Sub-States
// ---------------------------------------------------------------------------

/// Single open document tab inside [`JotWorkspaceUi`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabBuffer {
    /// Workspace-relative file path.
    pub path: String,
    /// Current buffer lines (always at least 1 line).
    pub lines: Vec<String>,
    /// Last-saved snapshot lines used for dirty tracking.
    pub saved_lines: Vec<String>,
    /// Git HEAD baseline lines used for gutter diff computation.
    pub git_head_lines: Vec<String>,
    /// 1-based cursor line.
    pub cursor_line: u32,
    /// 1-based cursor column.
    pub cursor_col: u32,
    /// True when `lines != saved_lines`.
    pub dirty: bool,
    /// Per-line Git blame annotations keyed by 1-based line number.
    pub blame_lines: BTreeMap<u32, BlameLineInfo>,
}

impl TabBuffer {
    fn new(path: String, content: &str, git_head_content: Option<&str>) -> Self {
        let lines = split_lines(content);
        let git_head_lines = match git_head_content {
            Some(head) => split_lines(head),
            None => lines.clone(),
        };
        let saved_lines = lines.clone();
        Self {
            path,
            lines,
            saved_lines,
            git_head_lines,
            cursor_line: 1,
            cursor_col: 1,
            dirty: false,
            blame_lines: BTreeMap::new(),
        }
    }

    /// Short display title (file basename).
    pub fn title(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// Reconstruct the full buffer text joined by `\n`.
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    /// Clamp cursor coordinates to valid 1-based buffer bounds.
    fn clamp_cursor(&mut self) {
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        let max_line = self.lines.len() as u32;
        self.cursor_line = self.cursor_line.clamp(1, max_line);
        let line_len = self.lines[(self.cursor_line - 1) as usize].chars().count() as u32;
        self.cursor_col = self.cursor_col.clamp(1, line_len + 1);
    }

    /// Refresh dirty flag by comparing current buffer lines to `saved_lines`.
    fn recompute_dirty(&mut self) {
        self.dirty = self.lines != self.saved_lines;
    }

    /// Replace a 1-based line's content and update dirty state.
    fn replace_line(&mut self, line: u32, new_text: String) {
        let idx = line.saturating_sub(1) as usize;
        while self.lines.len() <= idx {
            self.lines.push(String::new());
        }
        self.lines[idx] = new_text;
        self.cursor_line = (idx + 1) as u32;
        self.cursor_col = (self.lines[idx].chars().count() as u32) + 1;
        self.recompute_dirty();
    }

    /// Insert text at the current cursor position (supports embedded `\n`).
    fn insert_at_cursor(&mut self, text: &str) {
        self.clamp_cursor();
        let line_idx = (self.cursor_line - 1) as usize;
        let col_idx = (self.cursor_col - 1) as usize;
        let current = &self.lines[line_idx];
        let byte_idx = char_to_byte_idx(current, col_idx);
        let prefix = current[..byte_idx].to_string();
        let suffix = current[byte_idx..].to_string();

        let inserted = split_lines(text);
        if inserted.len() == 1 {
            let mut combined = prefix;
            combined.push_str(&inserted[0]);
            let new_col = (combined.chars().count() as u32) + 1;
            combined.push_str(&suffix);
            self.lines[line_idx] = combined;
            self.cursor_col = new_col;
        } else {
            let first = format!("{}{}", prefix, inserted[0]);
            let last_part = &inserted[inserted.len() - 1];
            let new_col = (last_part.chars().count() as u32) + 1;
            let last = format!("{}{}", last_part, suffix);

            self.lines[line_idx] = first;
            let mut insert_pos = line_idx + 1;
            for mid in &inserted[1..inserted.len() - 1] {
                self.lines.insert(insert_pos, mid.clone());
                insert_pos += 1;
            }
            self.lines.insert(insert_pos, last);
            self.cursor_line = (insert_pos + 1) as u32;
            self.cursor_col = new_col;
        }
        self.recompute_dirty();
    }

    /// Replace `prefix_chars` immediately before the cursor with `replacement`.
    fn replace_prefix_at_cursor(&mut self, prefix_chars: usize, replacement: &str) {
        self.clamp_cursor();
        let line_idx = (self.cursor_line - 1) as usize;
        let col_idx = (self.cursor_col - 1) as usize;
        let start_col = col_idx.saturating_sub(prefix_chars);
        let current = &self.lines[line_idx];
        let start_byte = char_to_byte_idx(current, start_col);
        let end_byte = char_to_byte_idx(current, col_idx);

        let mut updated = String::with_capacity(current.len() + replacement.len());
        updated.push_str(&current[..start_byte]);
        updated.push_str(replacement);
        let new_col = (updated.chars().count() as u32) + 1;
        updated.push_str(&current[end_byte..]);

        self.lines[line_idx] = updated;
        self.cursor_col = new_col;
        self.recompute_dirty();
    }

    /// Extract the identifier word currently under or immediately before the cursor.
    fn word_at_cursor(&self) -> Option<String> {
        let line_idx = self.cursor_line.saturating_sub(1) as usize;
        let line = self.lines.get(line_idx)?;
        let chars: Vec<char> = line.chars().collect();
        if chars.is_empty() {
            return None;
        }
        let mut pos = (self.cursor_col.saturating_sub(1) as usize).min(chars.len());
        if pos == chars.len() || !is_ident_char(chars[pos]) {
            if pos > 0 && is_ident_char(chars[pos - 1]) {
                pos -= 1;
            } else {
                return None;
            }
        }
        let mut start = pos;
        while start > 0 && is_ident_char(chars[start - 1]) {
            start -= 1;
        }
        let mut end = pos + 1;
        while end < chars.len() && is_ident_char(chars[end]) {
            end += 1;
        }
        let word: String = chars[start..end].iter().collect();
        if word.is_empty() { None } else { Some(word) }
    }
}

/// Internal autocomplete popup state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct AutocompleteState {
    visible: bool,
    prefix: String,
    candidates: Vec<CompletionItem>,
    filtered: Vec<CompletionItem>,
    selected_index: usize,
}

impl AutocompleteState {
    fn open(&mut self, prefix: String, candidates: Vec<CompletionItem>) {
        self.visible = true;
        self.prefix = prefix;
        self.candidates = candidates;
        self.refilter();
    }

    fn set_prefix(&mut self, prefix: String) {
        self.prefix = prefix;
        if self.visible {
            self.refilter();
        }
    }

    fn refilter(&mut self) {
        let needle_lower = to_ascii_lower(&self.prefix);
        let mut scored: Vec<(u8, u16, &CompletionItem)> = Vec::new();
        for item in &self.candidates {
            if self.prefix.is_empty() {
                scored.push((0, item.sort_priority, item));
            } else if item.label.starts_with(&self.prefix) {
                scored.push((0, item.sort_priority, item));
            } else if to_ascii_lower(&item.label).starts_with(&needle_lower) {
                scored.push((1, item.sort_priority, item));
            }
        }
        scored.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.label.cmp(&b.2.label))
        });
        self.filtered = scored
            .into_iter()
            .take(MAX_AUTOCOMPLETE_VISIBLE)
            .map(|(_, _, item)| item.clone())
            .collect();
        if self.filtered.is_empty() {
            self.selected_index = 0;
        } else if self.selected_index >= self.filtered.len() {
            self.selected_index = self.filtered.len() - 1;
        }
    }

    fn select_next(&mut self) {
        if !self.filtered.is_empty() {
            self.selected_index = (self.selected_index + 1) % self.filtered.len();
        }
    }

    fn select_prev(&mut self) {
        if !self.filtered.is_empty() {
            self.selected_index = if self.selected_index == 0 {
                self.filtered.len() - 1
            } else {
                self.selected_index - 1
            };
        }
    }

    fn take_selected(&mut self) -> Option<(String, CompletionItem)> {
        if !self.visible {
            return None;
        }
        let item = self.filtered.get(self.selected_index)?.clone();
        let prefix = self.prefix.clone();
        self.dismiss();
        Some((prefix, item))
    }

    fn dismiss(&mut self) {
        self.visible = false;
        self.prefix.clear();
        self.filtered.clear();
        self.selected_index = 0;
    }
}

/// Internal DAP drawer state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct DapDrawerState {
    open: bool,
    run_state: DapRunState,
    paused_path: Option<String>,
    paused_line: Option<u32>,
    step_count: u64,
    last_step: Option<DapStepKind>,
    breakpoints: Vec<DapBreakpoint>,
    watches: Vec<WatchVariable>,
    call_stack: Vec<CallStackFrame>,
}

impl Default for DapDrawerState {
    fn default() -> Self {
        Self {
            open: false,
            run_state: DapRunState::Disconnected,
            paused_path: None,
            paused_line: None,
            step_count: 0,
            last_step: None,
            breakpoints: Vec::new(),
            watches: Vec::new(),
            call_stack: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// IdeAction & IdeOutcome
// ---------------------------------------------------------------------------

/// Deterministic user or backend action dispatched into [`JotWorkspaceUi`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdeAction {
    /// Open a tab (or activate it if already open).
    OpenTab {
        path: String,
        content: String,
        git_head_content: Option<String>,
    },
    /// Activate an already-open tab by path.
    SelectTab { path: String },
    /// Close an open tab by path.
    CloseTab { path: String },
    /// Move the active tab cursor to a 1-based `(line, col)`.
    MoveCursor { line: u32, col: u32 },
    /// Insert text at the active tab's cursor position.
    InsertText { text: String },
    /// Replace a 1-based line in the active tab.
    ReplaceLine { line: u32, text: String },
    /// Replace the entire content of the active tab.
    SetActiveContent { content: String },
    /// Mark the active tab as saved (clears dirty bit, preserves Git HEAD diff).
    SaveActiveTab,
    /// Update the Git HEAD baseline for a specific tab path.
    SetGitHead { path: String, content: String },
    /// Replace all LSP diagnostics for a given file path.
    PublishDiagnostics {
        path: String,
        diagnostics: Vec<LspDiagnostic>,
    },
    /// Jump cursor to the next `Error` diagnostic (wrapping deterministically).
    JumpToNextError,
    /// Open the autocomplete popup with a prefix and candidate list.
    OpenAutocomplete {
        prefix: String,
        items: Vec<CompletionItem>,
    },
    /// Update the prefix filter while autocomplete is open.
    FilterAutocomplete { prefix: String },
    /// Move autocomplete selection down (wraps around).
    AutocompleteNext,
    /// Move autocomplete selection up (wraps around).
    AutocompletePrev,
    /// Accept the currently selected autocomplete item into the active buffer.
    AcceptAutocomplete,
    /// Dismiss the autocomplete popup without modifying the buffer.
    DismissAutocomplete,
    /// Register a symbol definition location for goto-definition navigation.
    RegisterDefinition { location: SymbolLocation },
    /// Navigate to the registered definition of `symbol` (or word at cursor if `None`).
    GotoDefinition { symbol: Option<String> },
    /// Return to the previous location on the goto-definition jump stack.
    NavigateBack,
    /// Toggle the DAP debugger drawer visibility.
    ToggleDapDrawer,
    /// Toggle a breakpoint at `(path, line)`.
    ToggleBreakpoint { path: String, line: u32 },
    /// Start a DAP session (transitions to `Running` and opens the drawer).
    DapStart,
    /// Pause DAP execution at `(path, line)` with an optional call stack.
    DapPause {
        path: String,
        line: u32,
        call_stack: Vec<CallStackFrame>,
    },
    /// Resume DAP execution from `Paused` to `Running`.
    DapContinue,
    /// Step over the current line while `Paused`.
    DapStepOver,
    /// Step into a call target while `Paused` (optional target `(path, line)`).
    DapStepInto { target: Option<(String, u32)> },
    /// Step out to the caller frame while `Paused`.
    DapStepOut,
    /// Terminate the active DAP session.
    DapStop,
    /// Add a watch expression to the DAP drawer.
    AddWatch { expression: String },
    /// Update an existing watch expression's evaluated value.
    UpdateWatch {
        expression: String,
        value: String,
        type_name: String,
    },
    /// Remove a watch expression from the DAP drawer.
    RemoveWatch { expression: String },
    /// Attach per-line Git blame metadata to a tab.
    SetBlameInfo {
        path: String,
        entries: Vec<BlameLineInfo>,
    },
    /// Show or move the inline Git blame tooltip to a specific 1-based line (`None` hides it).
    HoverBlameLine { line: Option<u32> },
}

/// Structured result returned by [`JotWorkspaceUi::dispatch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdeOutcome {
    /// Action applied without a specialized payload.
    Applied,
    /// Action was a no-op (e.g., no matching tab, no errors, or invalid state).
    NoOp,
    /// Cursor jumped to an LSP diagnostic error.
    JumpedToDiagnostic(LspDiagnostic),
    /// Autocomplete item was accepted and inserted.
    AcceptedCompletion(CompletionItem),
    /// Goto-definition navigated to a symbol location.
    NavigatedToDefinition(SymbolLocation),
    /// Navigated back to a prior jump point.
    NavigatedBack(JumpPoint),
    /// Breakpoint toggled; boolean indicates whether the breakpoint is now present.
    BreakpointToggled { path: String, line: u32, active: bool },
}

// ---------------------------------------------------------------------------
// IdeSnapshot View-Model
// ---------------------------------------------------------------------------

/// Compact per-tab header summary inside [`IdeSnapshot`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabSnapshot {
    /// Full workspace-relative path.
    pub path: String,
    /// Basename display title.
    pub title: String,
    /// True when the tab has unsaved edits.
    pub dirty: bool,
    /// True when this tab is currently focused.
    pub active: bool,
    /// Count of `Error` diagnostics in this tab.
    pub error_count: usize,
    /// Count of `Warning` diagnostics in this tab.
    pub warning_count: usize,
    /// Count of `Hint` diagnostics in this tab.
    pub hint_count: usize,
}

/// Complete, immutable UI view-model emitted by [`JotWorkspaceUi::snapshot`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdeSnapshot {
    /// Monotonic state revision incremented on each mutating dispatch.
    pub revision: u64,
    /// Tab strip headers in deterministic open order.
    pub tabs: Vec<TabSnapshot>,
    /// Currently active tab path, if any.
    pub active_tab_path: Option<String>,
    /// 1-based cursor line in the active tab (0 if no tab is open).
    pub cursor_line: u32,
    /// 1-based cursor column in the active tab (0 if no tab is open).
    pub cursor_col: u32,
    /// Total lines in the active tab (0 if no tab is open).
    pub line_count: usize,
    /// Diagnostics belonging to the active tab, sorted by `(line, col_start, severity)`.
    pub active_diagnostics: Vec<LspDiagnostic>,
    /// Workspace-wide `Error` diagnostic count.
    pub total_errors: usize,
    /// Workspace-wide `Warning` diagnostic count.
    pub total_warnings: usize,
    /// Workspace-wide `Hint` diagnostic count.
    pub total_hints: usize,
    /// Whether the autocomplete popup is currently visible.
    pub autocomplete_visible: bool,
    /// Current autocomplete filter prefix.
    pub autocomplete_prefix: String,
    /// Filtered autocomplete candidates in deterministic rank order.
    pub autocomplete_items: Vec<CompletionItem>,
    /// Highlighted candidate index inside `autocomplete_items`.
    pub autocomplete_selected: usize,
    /// Whether the DAP debugger drawer is expanded.
    pub dap_drawer_open: bool,
    /// Current DAP execution state.
    pub dap_state: DapRunState,
    /// Active DAP paused `(path, line)` if paused.
    pub dap_paused_location: Option<(String, u32)>,
    /// Total stepping actions executed in the current DAP session.
    pub dap_step_count: u64,
    /// Most recent stepping command kind, if any.
    pub dap_last_step: Option<DapStepKind>,
    /// Sorted 1-based breakpoint line numbers in the active tab.
    pub active_breakpoints: Vec<u32>,
    /// Active DAP watch variables.
    pub watches: Vec<WatchVariable>,
    /// Active DAP call stack frames.
    pub call_stack: Vec<CallStackFrame>,
    /// Sorted per-line gutter markers for the active tab (diff bars, breakpoints, diagnostics).
    pub gutter_markers: Vec<GutterMarker>,
    /// Active inline Git blame tooltip, if visible and available for the hovered line.
    pub blame_tooltip: Option<BlameTooltip>,
    /// Canonical SexOS Jot status bar line.
    pub status_line: String,
}

// ---------------------------------------------------------------------------
// JotWorkspaceUi Controller
// ---------------------------------------------------------------------------

/// Self-hosting `Jot` IDE live workspace controller.
///
/// All state mutations flow through [`JotWorkspaceUi::dispatch`], guaranteeing
/// deterministic transitions and reproducible [`IdeSnapshot`] view-models.
#[derive(Clone, Debug, Default)]
pub struct JotWorkspaceUi {
    tabs: Vec<TabBuffer>,
    active_tab: Option<usize>,
    diagnostics: BTreeMap<String, Vec<LspDiagnostic>>,
    definitions: BTreeMap<String, SymbolLocation>,
    jump_history: Vec<JumpPoint>,
    autocomplete: AutocompleteState,
    dap: DapDrawerState,
    hovered_blame_line: Option<u32>,
    revision: u64,
}

impl JotWorkspaceUi {
    /// Create an empty [`JotWorkspaceUi`] workspace controller.
    pub fn new() -> Self {
        Self::default()
    }

    /// Current monotonic state revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Borrow the currently active [`TabBuffer`], if any.
    pub fn active_tab(&self) -> Option<&TabBuffer> {
        self.active_tab.and_then(|idx| self.tabs.get(idx))
    }

    /// Borrow a [`TabBuffer`] by workspace path.
    pub fn tab(&self, path: &str) -> Option<&TabBuffer> {
        self.tabs.iter().find(|t| t.path == path)
    }

    /// Number of currently open tabs.
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    /// Current DAP run state.
    pub fn dap_state(&self) -> DapRunState {
        self.dap.run_state
    }

    /// Number of stored jump-history entries.
    pub fn jump_history_len(&self) -> usize {
        self.jump_history.len()
    }

    /// Count `(errors, warnings, hints)` across the entire workspace.
    pub fn workspace_diagnostic_counts(&self) -> (usize, usize, usize) {
        let mut errors = 0;
        let mut warnings = 0;
        let mut hints = 0;
        for list in self.diagnostics.values() {
            for diag in list {
                match diag.severity {
                    DiagnosticSeverity::Error => errors += 1,
                    DiagnosticSeverity::Warning => warnings += 1,
                    DiagnosticSeverity::Hint => hints += 1,
                }
            }
        }
        (errors, warnings, hints)
    }

    /// Count `(errors, warnings, hints)` for a single file path.
    pub fn file_diagnostic_counts(&self, path: &str) -> (usize, usize, usize) {
        let mut errors = 0;
        let mut warnings = 0;
        let mut hints = 0;
        if let Some(list) = self.diagnostics.get(path) {
            for diag in list {
                match diag.severity {
                    DiagnosticSeverity::Error => errors += 1,
                    DiagnosticSeverity::Warning => warnings += 1,
                    DiagnosticSeverity::Hint => hints += 1,
                }
            }
        }
        (errors, warnings, hints)
    }

    /// Dispatch an [`IdeAction`] and return its structured [`IdeOutcome`].
    pub fn dispatch(&mut self, action: IdeAction) -> IdeOutcome {
        let outcome = match action {
            IdeAction::OpenTab {
                path,
                content,
                git_head_content,
            } => {
                if let Some(idx) = self.find_tab_index(&path) {
                    self.active_tab = Some(idx);
                } else {
                    let tab = TabBuffer::new(path, &content, git_head_content.as_deref());
                    self.tabs.push(tab);
                    self.active_tab = Some(self.tabs.len() - 1);
                }
                self.hovered_blame_line = None;
                IdeOutcome::Applied
            }

            IdeAction::SelectTab { path } => {
                if let Some(idx) = self.find_tab_index(&path) {
                    self.active_tab = Some(idx);
                    self.autocomplete.dismiss();
                    self.hovered_blame_line = None;
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::CloseTab { path } => {
                if let Some(idx) = self.find_tab_index(&path) {
                    self.tabs.remove(idx);
                    self.autocomplete.dismiss();
                    self.hovered_blame_line = None;
                    self.active_tab = if self.tabs.is_empty() {
                        None
                    } else if let Some(cur) = self.active_tab {
                        if cur == idx {
                            Some(idx.min(self.tabs.len() - 1))
                        } else if cur > idx {
                            Some(cur - 1)
                        } else {
                            Some(cur)
                        }
                    } else {
                        Some(0)
                    };
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::MoveCursor { line, col } => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.cursor_line = line.max(1);
                    tab.cursor_col = col.max(1);
                    tab.clamp_cursor();
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::InsertText { text } => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.insert_at_cursor(&text);
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::ReplaceLine { line, text } => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.replace_line(line.max(1), text);
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::SetActiveContent { content } => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.lines = split_lines(&content);
                    tab.clamp_cursor();
                    tab.recompute_dirty();
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::SaveActiveTab => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.saved_lines = tab.lines.clone();
                    tab.dirty = false;
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::SetGitHead { path, content } => {
                if let Some(idx) = self.find_tab_index(&path) {
                    self.tabs[idx].git_head_lines = split_lines(&content);
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::PublishDiagnostics { path, mut diagnostics } => {
                diagnostics.sort_by(|a, b| {
                    a.line
                        .cmp(&b.line)
                        .then_with(|| a.col_start.cmp(&b.col_start))
                        .then_with(|| a.severity.cmp(&b.severity))
                        .then_with(|| a.message.cmp(&b.message))
                });
                if diagnostics.is_empty() {
                    self.diagnostics.remove(&path);
                } else {
                    self.diagnostics.insert(path, diagnostics);
                }
                IdeOutcome::Applied
            }

            IdeAction::JumpToNextError => self.jump_to_next_error(),

            IdeAction::OpenAutocomplete { prefix, items } => {
                self.autocomplete.open(prefix, items);
                IdeOutcome::Applied
            }

            IdeAction::FilterAutocomplete { prefix } => {
                if self.autocomplete.visible {
                    self.autocomplete.set_prefix(prefix);
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::AutocompleteNext => {
                if self.autocomplete.visible && !self.autocomplete.filtered.is_empty() {
                    self.autocomplete.select_next();
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::AutocompletePrev => {
                if self.autocomplete.visible && !self.autocomplete.filtered.is_empty() {
                    self.autocomplete.select_prev();
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::AcceptAutocomplete => {
                if let Some((prefix, item)) = self.autocomplete.take_selected() {
                    if let Some(tab) = self.active_tab_mut() {
                        tab.replace_prefix_at_cursor(prefix.chars().count(), &item.insert_text);
                    }
                    IdeOutcome::AcceptedCompletion(item)
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::DismissAutocomplete => {
                if self.autocomplete.visible {
                    self.autocomplete.dismiss();
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::RegisterDefinition { location } => {
                self.definitions.insert(location.symbol.clone(), location);
                IdeOutcome::Applied
            }

            IdeAction::GotoDefinition { symbol } => self.goto_definition(symbol),

            IdeAction::NavigateBack => self.navigate_back(),

            IdeAction::ToggleDapDrawer => {
                self.dap.open = !self.dap.open;
                IdeOutcome::Applied
            }

            IdeAction::ToggleBreakpoint { path, line } => {
                let norm_line = line.max(1);
                if let Some(pos) = self
                    .dap
                    .breakpoints
                    .iter()
                    .position(|bp| bp.path == path && bp.line == norm_line)
                {
                    self.dap.breakpoints.remove(pos);
                    IdeOutcome::BreakpointToggled {
                        path,
                        line: norm_line,
                        active: false,
                    }
                } else {
                    self.dap.breakpoints.push(DapBreakpoint {
                        path: path.clone(),
                        line: norm_line,
                        enabled: true,
                        condition: None,
                        hit_count: 0,
                    });
                    self.dap
                        .breakpoints
                        .sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
                    IdeOutcome::BreakpointToggled {
                        path,
                        line: norm_line,
                        active: true,
                    }
                }
            }

            IdeAction::DapStart => {
                self.dap.open = true;
                self.dap.run_state = DapRunState::Running;
                self.dap.paused_path = None;
                self.dap.paused_line = None;
                self.dap.step_count = 0;
                self.dap.last_step = None;
                self.dap.call_stack.clear();
                IdeOutcome::Applied
            }

            IdeAction::DapPause {
                path,
                line,
                call_stack,
            } => {
                let norm_line = line.max(1);
                self.dap.open = true;
                self.dap.run_state = DapRunState::Paused;
                self.dap.paused_path = Some(path.clone());
                self.dap.paused_line = Some(norm_line);
                self.dap.call_stack = call_stack;
                if let Some(bp) = self
                    .dap
                    .breakpoints
                    .iter_mut()
                    .find(|bp| bp.path == path && bp.line == norm_line && bp.enabled)
                {
                    bp.hit_count = bp.hit_count.saturating_add(1);
                }
                self.focus_location(&path, norm_line, 1);
                IdeOutcome::Applied
            }

            IdeAction::DapContinue => {
                if self.dap.run_state == DapRunState::Paused {
                    self.dap.run_state = DapRunState::Running;
                    self.dap.paused_path = None;
                    self.dap.paused_line = None;
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::DapStepOver => {
                if self.dap.run_state == DapRunState::Paused {
                    self.dap.step_count = self.dap.step_count.saturating_add(1);
                    self.dap.last_step = Some(DapStepKind::StepOver);
                    if let (Some(path), Some(line)) =
                        (self.dap.paused_path.clone(), self.dap.paused_line)
                    {
                        let next_line = line.saturating_add(1);
                        self.dap.paused_line = Some(next_line);
                        if let Some(top) = self.dap.call_stack.first_mut() {
                            top.line = next_line;
                        }
                        self.focus_location(&path, next_line, 1);
                    }
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::DapStepInto { target } => {
                if self.dap.run_state == DapRunState::Paused {
                    self.dap.step_count = self.dap.step_count.saturating_add(1);
                    self.dap.last_step = Some(DapStepKind::StepInto);
                    if let Some((target_path, target_line)) = target {
                        let norm_line = target_line.max(1);
                        self.dap.paused_path = Some(target_path.clone());
                        self.dap.paused_line = Some(norm_line);
                        let next_id = self.dap.call_stack.len() as u32;
                        self.dap.call_stack.insert(
                            0,
                            CallStackFrame {
                                id: next_id,
                                name: String::from("<stepped-in>"),
                                path: target_path.clone(),
                                line: norm_line,
                            },
                        );
                        self.focus_location(&target_path, norm_line, 1);
                    } else if let (Some(path), Some(line)) =
                        (self.dap.paused_path.clone(), self.dap.paused_line)
                    {
                        let next_line = line.saturating_add(1);
                        self.dap.paused_line = Some(next_line);
                        self.focus_location(&path, next_line, 1);
                    }
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::DapStepOut => {
                if self.dap.run_state == DapRunState::Paused {
                    self.dap.step_count = self.dap.step_count.saturating_add(1);
                    self.dap.last_step = Some(DapStepKind::StepOut);
                    if self.dap.call_stack.len() > 1 {
                        self.dap.call_stack.remove(0);
                        let caller = self.dap.call_stack[0].clone();
                        self.dap.paused_path = Some(caller.path.clone());
                        self.dap.paused_line = Some(caller.line);
                        self.focus_location(&caller.path, caller.line, 1);
                    }
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::DapStop => {
                self.dap.run_state = DapRunState::Terminated;
                self.dap.paused_path = None;
                self.dap.paused_line = None;
                self.dap.call_stack.clear();
                IdeOutcome::Applied
            }

            IdeAction::AddWatch { expression } => {
                if self.dap.watches.iter().any(|w| w.expression == expression) {
                    IdeOutcome::NoOp
                } else {
                    self.dap.watches.push(WatchVariable {
                        expression,
                        value: String::from("<not evaluated>"),
                        type_name: String::new(),
                        changed: false,
                    });
                    IdeOutcome::Applied
                }
            }

            IdeAction::UpdateWatch {
                expression,
                value,
                type_name,
            } => {
                if let Some(watch) = self
                    .dap
                    .watches
                    .iter_mut()
                    .find(|w| w.expression == expression)
                {
                    watch.changed = watch.value != value;
                    watch.value = value;
                    watch.type_name = type_name;
                    IdeOutcome::Applied
                } else {
                    self.dap.watches.push(WatchVariable {
                        expression,
                        value,
                        type_name,
                        changed: true,
                    });
                    IdeOutcome::Applied
                }
            }

            IdeAction::RemoveWatch { expression } => {
                if let Some(pos) = self
                    .dap
                    .watches
                    .iter()
                    .position(|w| w.expression == expression)
                {
                    self.dap.watches.remove(pos);
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::SetBlameInfo { path, entries } => {
                if let Some(idx) = self.find_tab_index(&path) {
                    let map = &mut self.tabs[idx].blame_lines;
                    map.clear();
                    for entry in entries {
                        let norm_line = entry.line.max(1);
                        map.insert(
                            norm_line,
                            BlameLineInfo {
                                line: norm_line,
                                ..entry
                            },
                        );
                    }
                    IdeOutcome::Applied
                } else {
                    IdeOutcome::NoOp
                }
            }

            IdeAction::HoverBlameLine { line } => {
                self.hovered_blame_line = line.map(|l| l.max(1));
                IdeOutcome::Applied
            }
        };

        if outcome != IdeOutcome::NoOp {
            self.revision = self.revision.saturating_add(1);
        }
        outcome
    }

    /// Generate a complete, deterministic [`IdeSnapshot`] view-model of the workspace.
    pub fn snapshot(&self) -> IdeSnapshot {
        let (total_errors, total_warnings, total_hints) = self.workspace_diagnostic_counts();
        let active_idx = self.active_tab;

        let tabs: Vec<TabSnapshot> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(idx, tab)| {
                let (error_count, warning_count, hint_count) =
                    self.file_diagnostic_counts(&tab.path);
                TabSnapshot {
                    path: tab.path.clone(),
                    title: tab.title().to_string(),
                    dirty: tab.dirty,
                    active: Some(idx) == active_idx,
                    error_count,
                    warning_count,
                    hint_count,
                }
            })
            .collect();

        let (
            active_tab_path,
            cursor_line,
            cursor_col,
            line_count,
            active_diagnostics,
            active_breakpoints,
            gutter_markers,
            blame_tooltip,
            status_line,
        ) = if let Some(tab) = self.active_tab() {
            let active_diags = self
                .diagnostics
                .get(&tab.path)
                .cloned()
                .unwrap_or_default();
            let mut active_bps: Vec<u32> = self
                .dap
                .breakpoints
                .iter()
                .filter(|bp| bp.path == tab.path && bp.enabled)
                .map(|bp| bp.line)
                .collect();
            active_bps.sort_unstable();
            active_bps.dedup();

            let exec_line = match (&self.dap.paused_path, self.dap.paused_line) {
                (Some(p), Some(l)) if p == &tab.path && self.dap.run_state == DapRunState::Paused => {
                    Some(l)
                }
                _ => None,
            };

            let gutter_markers = compute_combined_gutter_markers(
                &tab.git_head_lines,
                &tab.lines,
                &active_bps,
                exec_line,
                &active_diags,
            );

            let blame_tooltip = self.hovered_blame_line.and_then(|line| {
                tab.blame_lines.get(&line).map(|info| BlameTooltip {
                    line: info.line,
                    commit_short: info.commit_short.clone(),
                    author: info.author.clone(),
                    date: info.date.clone(),
                    summary: info.summary.clone(),
                    formatted: format!(
                        "{} · {} · {} — {}",
                        info.commit_short, info.author, info.date, info.summary
                    ),
                })
            });

            let dirty_mark = if tab.dirty { "*" } else { "" };
            let status_line = format!(
                "Jot · {}{} · Ln {}, Col {} · E:{} W:{} H:{} · DAP: {}",
                tab.title(),
                dirty_mark,
                tab.cursor_line,
                tab.cursor_col,
                total_errors,
                total_warnings,
                total_hints,
                self.dap.run_state.label()
            );

            (
                Some(tab.path.clone()),
                tab.cursor_line,
                tab.cursor_col,
                tab.lines.len(),
                active_diags,
                active_bps,
                gutter_markers,
                blame_tooltip,
                status_line,
            )
        } else {
            let status_line = format!(
                "Jot · No Buffer · E:{} W:{} H:{} · DAP: {}",
                total_errors,
                total_warnings,
                total_hints,
                self.dap.run_state.label()
            );
            (
                None,
                0,
                0,
                0,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                None,
                status_line,
            )
        };

        let dap_paused_location = match (&self.dap.paused_path, self.dap.paused_line) {
            (Some(p), Some(l)) if self.dap.run_state == DapRunState::Paused => {
                Some((p.clone(), l))
            }
            _ => None,
        };

        IdeSnapshot {
            revision: self.revision,
            tabs,
            active_tab_path,
            cursor_line,
            cursor_col,
            line_count,
            active_diagnostics,
            total_errors,
            total_warnings,
            total_hints,
            autocomplete_visible: self.autocomplete.visible,
            autocomplete_prefix: self.autocomplete.prefix.clone(),
            autocomplete_items: self.autocomplete.filtered.clone(),
            autocomplete_selected: self.autocomplete.selected_index,
            dap_drawer_open: self.dap.open,
            dap_state: self.dap.run_state,
            dap_paused_location,
            dap_step_count: self.dap.step_count,
            dap_last_step: self.dap.last_step,
            active_breakpoints,
            watches: self.dap.watches.clone(),
            call_stack: self.dap.call_stack.clone(),
            gutter_markers,
            blame_tooltip,
            status_line,
        }
    }

    // -----------------------------------------------------------------------
    // Internal Helpers
    // -----------------------------------------------------------------------

    fn find_tab_index(&self, path: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.path == path)
    }

    fn active_tab_mut(&mut self) -> Option<&mut TabBuffer> {
        let idx = self.active_tab?;
        self.tabs.get_mut(idx)
    }

    fn focus_location(&mut self, path: &str, line: u32, col: u32) {
        if let Some(idx) = self.find_tab_index(path) {
            self.active_tab = Some(idx);
            let tab = &mut self.tabs[idx];
            tab.cursor_line = line.max(1);
            tab.cursor_col = col.max(1);
            tab.clamp_cursor();
        }
    }

    fn jump_to_next_error(&mut self) -> IdeOutcome {
        // Prefer errors in the active tab first; fall back to any workspace error.
        if let Some(tab) = self.active_tab() {
            let active_path = tab.path.clone();
            let cur_pos = (tab.cursor_line, tab.cursor_col);
            if let Some(list) = self.diagnostics.get(&active_path) {
                let errors: Vec<&LspDiagnostic> = list
                    .iter()
                    .filter(|d| d.severity == DiagnosticSeverity::Error)
                    .collect();
                if !errors.is_empty() {
                    let target = errors
                        .iter()
                        .copied()
                        .find(|d| (d.line, d.col_start) > cur_pos)
                        .unwrap_or(errors[0])
                        .clone();
                    self.focus_location(&target.path, target.line, target.col_start);
                    return IdeOutcome::JumpedToDiagnostic(target);
                }
            }
        }

        // Fall back to the first error in any open or diagnostic-tracked file.
        for list in self.diagnostics.values() {
            if let Some(first_err) = list
                .iter()
                .find(|d| d.severity == DiagnosticSeverity::Error)
                .cloned()
            {
                if self.find_tab_index(&first_err.path).is_some() {
                    self.focus_location(&first_err.path, first_err.line, first_err.col_start);
                }
                return IdeOutcome::JumpedToDiagnostic(first_err);
            }
        }

        IdeOutcome::NoOp
    }

    fn goto_definition(&mut self, explicit_symbol: Option<String>) -> IdeOutcome {
        let symbol = match explicit_symbol {
            Some(s) if !s.is_empty() => s,
            _ => match self.active_tab().and_then(TabBuffer::word_at_cursor) {
                Some(word) => word,
                None => return IdeOutcome::NoOp,
            },
        };

        let location = match self.definitions.get(&symbol).cloned() {
            Some(loc) => loc,
            None => return IdeOutcome::NoOp,
        };

        if let Some(cur) = self.active_tab() {
            let point = JumpPoint {
                path: cur.path.clone(),
                line: cur.cursor_line,
                col: cur.cursor_col,
            };
            if self.jump_history.len() >= MAX_JUMP_HISTORY {
                self.jump_history.remove(0);
            }
            self.jump_history.push(point);
        }

        if self.find_tab_index(&location.path).is_none() {
            let mut blank = TabBuffer::new(location.path.clone(), "", None);
            while blank.lines.len() < location.line as usize {
                blank.lines.push(String::new());
            }
            self.tabs.push(blank);
        }
        self.focus_location(&location.path, location.line, location.col);
        IdeOutcome::NavigatedToDefinition(location)
    }

    fn navigate_back(&mut self) -> IdeOutcome {
        let point = match self.jump_history.pop() {
            Some(p) => p,
            None => return IdeOutcome::NoOp,
        };
        self.focus_location(&point.path, point.line, point.col);
        IdeOutcome::NavigatedBack(point)
    }
}

// ---------------------------------------------------------------------------
// Deterministic Gutter Diff & Marker Computation
// ---------------------------------------------------------------------------

/// Compute Git gutter diff markers comparing `baseline` (Git HEAD) to `current` lines.
///
/// Produces deterministic `Added`, `Modified`, and `Deleted` markers keyed by
/// 1-based line number in `current`.
pub fn compute_git_diff_markers(
    baseline: &[String],
    current: &[String],
) -> BTreeMap<u32, GutterDiffKind> {
    let mut markers = BTreeMap::new();
    let n = baseline.len();
    let m = current.len();

    if n == 0 && m == 0 {
        return markers;
    }

    // Standard LCS dynamic programming table for deterministic line alignment.
    // For very large files (> 2048 lines), fall back to line-by-line comparison
    // to keep O(N) memory bounded inside no_std allocators.
    if n <= 2048 && m <= 2048 {
        let cols = m + 1;
        let mut dp = alloc::vec![0u32; (n + 1) * cols];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i * cols + j] = if baseline[i] == current[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }

        let mut i = 0;
        let mut j = 0;
        while i < n || j < m {
            if i < n && j < m && baseline[i] == current[j] {
                i += 1;
                j += 1;
            } else {
                // Collect contiguous changed hunk in baseline [i..i_end) and current [j..j_end).
                let i_start = i;
                let j_start = j;
                while i < n || j < m {
                    if i < n && j < m && baseline[i] == current[j] {
                        break;
                    }
                    if i < n && (j == m || dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)]) {
                        i += 1;
                    } else if j < m {
                        j += 1;
                    }
                }
                let del_count = i - i_start;
                let add_count = j - j_start;
                if del_count > 0 && add_count > 0 {
                    let mod_count = del_count.min(add_count);
                    for offset in 0..mod_count {
                        markers.insert((j_start + offset + 1) as u32, GutterDiffKind::Modified);
                    }
                    for offset in mod_count..add_count {
                        markers.insert((j_start + offset + 1) as u32, GutterDiffKind::Added);
                    }
                } else if add_count > 0 {
                    for offset in 0..add_count {
                        markers.insert((j_start + offset + 1) as u32, GutterDiffKind::Added);
                    }
                } else if del_count > 0 {
                    let anchor_line = if j_start > 0 { j_start as u32 } else { 1 };
                    markers.entry(anchor_line).or_insert(GutterDiffKind::Deleted);
                }
            }
        }
    } else {
        let shared = n.min(m);
        for idx in 0..shared {
            if baseline[idx] != current[idx] {
                markers.insert((idx + 1) as u32, GutterDiffKind::Modified);
            }
        }
        for idx in shared..m {
            markers.insert((idx + 1) as u32, GutterDiffKind::Added);
        }
        if n > m {
            let anchor = (m.max(1)) as u32;
            markers.entry(anchor).or_insert(GutterDiffKind::Deleted);
        }
    }

    markers
}

/// Merge Git diff bars, DAP breakpoints, paused execution line, and LSP diagnostics
/// into sorted per-line [`GutterMarker`] records.
fn compute_combined_gutter_markers(
    git_head_lines: &[String],
    current_lines: &[String],
    breakpoints: &[u32],
    exec_line: Option<u32>,
    diagnostics: &[LspDiagnostic],
) -> Vec<GutterMarker> {
    let diff_map = compute_git_diff_markers(git_head_lines, current_lines);
    let mut combined: BTreeMap<u32, GutterMarker> = BTreeMap::new();

    for (line, diff_kind) in diff_map {
        combined.insert(
            line,
            GutterMarker {
                line,
                diff_kind: Some(diff_kind),
                has_breakpoint: false,
                is_exec_line: false,
                diagnostic_severity: None,
            },
        );
    }

    for &bp_line in breakpoints {
        combined
            .entry(bp_line)
            .and_modify(|m| m.has_breakpoint = true)
            .or_insert(GutterMarker {
                line: bp_line,
                diff_kind: None,
                has_breakpoint: true,
                is_exec_line: false,
                diagnostic_severity: None,
            });
    }

    if let Some(line) = exec_line {
        combined
            .entry(line)
            .and_modify(|m| m.is_exec_line = true)
            .or_insert(GutterMarker {
                line,
                diff_kind: None,
                has_breakpoint: false,
                is_exec_line: true,
                diagnostic_severity: None,
            });
    }

    for diag in diagnostics {
        combined
            .entry(diag.line)
            .and_modify(|m| {
                m.diagnostic_severity = Some(match m.diagnostic_severity {
                    Some(prev) => prev.min(diag.severity),
                    None => diag.severity,
                });
            })
            .or_insert(GutterMarker {
                line: diag.line,
                diff_kind: None,
                has_breakpoint: false,
                is_exec_line: false,
                diagnostic_severity: Some(diag.severity),
            });
    }

    combined.into_values().collect()
}

// ---------------------------------------------------------------------------
// Text Utilities (`no_std`-compatible)
// ---------------------------------------------------------------------------

fn split_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return alloc::vec![String::new()];
    }
    text.split('\n').map(|s| s.trim_end_matches('\r').to_string()).collect()
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(byte_idx, _)| byte_idx)
        .unwrap_or(s.len())
}

fn is_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn to_ascii_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        out.push(ch.to_ascii_lowercase());
    }
    out
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn test_multi_tab_open_edit_and_dirty_tracking() {
        let mut ui = JotWorkspaceUi::new();

        assert_eq!(
            ui.dispatch(IdeAction::OpenTab {
                path: String::from("apps/jot/src/main.rs"),
                content: String::from("fn main() {\n    run();\n}"),
                git_head_content: None,
            }),
            IdeOutcome::Applied
        );
        assert_eq!(
            ui.dispatch(IdeAction::OpenTab {
                path: String::from("apps/jot/src/noir.rs"),
                content: String::from("pub const FG: u32 = 0xFFFFFF;"),
                git_head_content: None,
            }),
            IdeOutcome::Applied
        );

        assert_eq!(ui.tab_count(), 2);
        assert_eq!(ui.active_tab().unwrap().path, "apps/jot/src/noir.rs");
        assert!(!ui.active_tab().unwrap().dirty);

        // Edit active tab and verify dirty bit transitions.
        ui.dispatch(IdeAction::MoveCursor { line: 1, col: 30 });
        ui.dispatch(IdeAction::InsertText {
            text: String::from(" // white"),
        });
        assert!(ui.active_tab().unwrap().dirty);
        assert_eq!(
            ui.active_tab().unwrap().text(),
            "pub const FG: u32 = 0xFFFFFF; // white"
        );

        // Save clears dirty bit.
        ui.dispatch(IdeAction::SaveActiveTab);
        assert!(!ui.active_tab().unwrap().dirty);

        // Switch back to main.rs and close noir.rs.
        ui.dispatch(IdeAction::SelectTab {
            path: String::from("apps/jot/src/main.rs"),
        });
        assert_eq!(ui.active_tab().unwrap().path, "apps/jot/src/main.rs");
        ui.dispatch(IdeAction::CloseTab {
            path: String::from("apps/jot/src/noir.rs"),
        });
        assert_eq!(ui.tab_count(), 1);
        assert_eq!(ui.active_tab().unwrap().path, "apps/jot/src/main.rs");
    }

    #[test]
    fn test_lsp_diagnostic_counts_and_jump_to_next_error() {
        let mut ui = JotWorkspaceUi::new();
        ui.dispatch(IdeAction::OpenTab {
            path: String::from("src/lib.rs"),
            content: String::from("line1\nline2\nline3\nline4\nline5"),
            git_head_content: None,
        });

        let d_warn = LspDiagnostic::new(
            "src/lib.rs",
            1,
            1,
            5,
            DiagnosticSeverity::Warning,
            "unused variable",
        );
        let d_err1 = LspDiagnostic::new(
            "src/lib.rs",
            2,
            3,
            8,
            DiagnosticSeverity::Error,
            "mismatched types",
        )
        .with_code("E0308");
        let d_hint = LspDiagnostic::new(
            "src/lib.rs",
            3,
            1,
            4,
            DiagnosticSeverity::Hint,
            "consider borrowing",
        );
        let d_err2 = LspDiagnostic::new(
            "src/lib.rs",
            5,
            2,
            6,
            DiagnosticSeverity::Error,
            "cannot find value",
        )
        .with_code("E0425");

        ui.dispatch(IdeAction::PublishDiagnostics {
            path: String::from("src/lib.rs"),
            diagnostics: vec![d_err2.clone(), d_hint, d_warn, d_err1.clone()],
        });

        assert_eq!(ui.workspace_diagnostic_counts(), (2, 1, 1));
        assert_eq!(ui.file_diagnostic_counts("src/lib.rs"), (2, 1, 1));

        // Cursor starts at (1, 1); first jump lands on d_err1 (line 2, col 3).
        assert_eq!(
            ui.dispatch(IdeAction::JumpToNextError),
            IdeOutcome::JumpedToDiagnostic(d_err1.clone())
        );
        assert_eq!(ui.active_tab().unwrap().cursor_line, 2);
        assert_eq!(ui.active_tab().unwrap().cursor_col, 3);

        // Second jump lands on d_err2 (line 5, col 2).
        assert_eq!(
            ui.dispatch(IdeAction::JumpToNextError),
            IdeOutcome::JumpedToDiagnostic(d_err2)
        );
        assert_eq!(ui.active_tab().unwrap().cursor_line, 5);
        assert_eq!(ui.active_tab().unwrap().cursor_col, 2);

        // Third jump wraps back around to d_err1.
        assert_eq!(
            ui.dispatch(IdeAction::JumpToNextError),
            IdeOutcome::JumpedToDiagnostic(d_err1)
        );
        assert_eq!(ui.active_tab().unwrap().cursor_line, 2);
    }

    #[test]
    fn test_autocomplete_prefix_filter_navigation_and_accept() {
        let mut ui = JotWorkspaceUi::new();
        ui.dispatch(IdeAction::OpenTab {
            path: String::from("src/app.rs"),
            content: String::from("let x = sp"),
            git_head_content: None,
        });
        ui.dispatch(IdeAction::MoveCursor { line: 1, col: 11 });

        let items = vec![
            CompletionItem::new("spawn_task", "fn spawn_task()", CompletionKind::Function)
                .with_insert_text("spawn_task()"),
            CompletionItem::new("SpindleReport", "struct SpindleReport", CompletionKind::Struct),
            CompletionItem::new("split_lines", "fn split_lines()", CompletionKind::Function)
                .with_priority(10),
            CompletionItem::new("render_frame", "fn render_frame()", CompletionKind::Function),
        ];

        ui.dispatch(IdeAction::OpenAutocomplete {
            prefix: String::from("sp"),
            items,
        });

        let snap = ui.snapshot();
        assert!(snap.autocomplete_visible);
        // Exact-case prefix ("split_lines" priority 10, "spawn_task" priority 100),
        // then case-insensitive prefix ("SpindleReport"); "render_frame" filtered out.
        let labels: Vec<&str> = snap
            .autocomplete_items
            .iter()
            .map(|c| c.label.as_str())
            .collect();
        assert_eq!(labels, vec!["split_lines", "spawn_task", "SpindleReport"]);
        assert_eq!(snap.autocomplete_selected, 0);

        // Move selection to "spawn_task" and accept it.
        ui.dispatch(IdeAction::AutocompleteNext);
        let outcome = ui.dispatch(IdeAction::AcceptAutocomplete);
        match outcome {
            IdeOutcome::AcceptedCompletion(item) => assert_eq!(item.label, "spawn_task"),
            other => panic!("expected AcceptedCompletion, got {:?}", other),
        }

        assert_eq!(ui.active_tab().unwrap().text(), "let x = spawn_task()");
        assert!(ui.active_tab().unwrap().dirty);
        assert!(!ui.snapshot().autocomplete_visible);
    }

    #[test]
    fn test_goto_definition_and_navigate_back() {
        let mut ui = JotWorkspaceUi::new();
        ui.dispatch(IdeAction::OpenTab {
            path: String::from("src/main.rs"),
            content: String::from("fn main() {\n    compute_hash();\n}"),
            git_head_content: None,
        });
        ui.dispatch(IdeAction::OpenTab {
            path: String::from("src/hash.rs"),
            content: String::from("// hash module\npub fn compute_hash() -> u64 { 42 }"),
            git_head_content: None,
        });
        ui.dispatch(IdeAction::SelectTab {
            path: String::from("src/main.rs"),
        });
        ui.dispatch(IdeAction::MoveCursor { line: 2, col: 7 });

        let def_loc = SymbolLocation {
            path: String::from("src/hash.rs"),
            line: 2,
            col: 8,
            symbol: String::from("compute_hash"),
        };
        ui.dispatch(IdeAction::RegisterDefinition {
            location: def_loc.clone(),
        });

        // Resolve symbol automatically from word under cursor.
        assert_eq!(
            ui.dispatch(IdeAction::GotoDefinition { symbol: None }),
            IdeOutcome::NavigatedToDefinition(def_loc)
        );
        assert_eq!(ui.active_tab().unwrap().path, "src/hash.rs");
        assert_eq!(ui.active_tab().unwrap().cursor_line, 2);
        assert_eq!(ui.active_tab().unwrap().cursor_col, 8);
        assert_eq!(ui.jump_history_len(), 1);

        // Navigate back returns to original tab & cursor.
        assert_eq!(
            ui.dispatch(IdeAction::NavigateBack),
            IdeOutcome::NavigatedBack(JumpPoint {
                path: String::from("src/main.rs"),
                line: 2,
                col: 7,
            })
        );
        assert_eq!(ui.active_tab().unwrap().path, "src/main.rs");
        assert_eq!(ui.active_tab().unwrap().cursor_line, 2);
        assert_eq!(ui.active_tab().unwrap().cursor_col, 7);
    }

    #[test]
    fn test_dap_breakpoint_toggle_and_step_state() {
        let mut ui = JotWorkspaceUi::new();
        ui.dispatch(IdeAction::OpenTab {
            path: String::from("src/kernel.rs"),
            content: String::from("a\nb\nc\nd\ne"),
            git_head_content: None,
        });

        // Toggle breakpoint on line 2 (on), then line 4 (on), then line 4 (off).
        assert_eq!(
            ui.dispatch(IdeAction::ToggleBreakpoint {
                path: String::from("src/kernel.rs"),
                line: 2,
            }),
            IdeOutcome::BreakpointToggled {
                path: String::from("src/kernel.rs"),
                line: 2,
                active: true,
            }
        );
        ui.dispatch(IdeAction::ToggleBreakpoint {
            path: String::from("src/kernel.rs"),
            line: 4,
        });
        assert_eq!(
            ui.dispatch(IdeAction::ToggleBreakpoint {
                path: String::from("src/kernel.rs"),
                line: 4,
            }),
            IdeOutcome::BreakpointToggled {
                path: String::from("src/kernel.rs"),
                line: 4,
                active: false,
            }
        );

        // Start DAP, hit breakpoint at line 2, step over to line 3, add/update watch.
        ui.dispatch(IdeAction::DapStart);
        assert_eq!(ui.dap_state(), DapRunState::Running);

        ui.dispatch(IdeAction::DapPause {
            path: String::from("src/kernel.rs"),
            line: 2,
            call_stack: vec![CallStackFrame {
                id: 0,
                name: String::from("boot_entry"),
                path: String::from("src/kernel.rs"),
                line: 2,
            }],
        });
        assert_eq!(ui.dap_state(), DapRunState::Paused);
        assert_eq!(ui.active_tab().unwrap().cursor_line, 2);

        ui.dispatch(IdeAction::DapStepOver);
        ui.dispatch(IdeAction::AddWatch {
            expression: String::from("frame.rip"),
        });
        ui.dispatch(IdeAction::UpdateWatch {
            expression: String::from("frame.rip"),
            value: String::from("0xffffffff80102030"),
            type_name: String::from("u64"),
        });

        let snap = ui.snapshot();
        assert!(snap.dap_drawer_open);
        assert_eq!(snap.dap_state, DapRunState::Paused);
        assert_eq!(
            snap.dap_paused_location,
            Some((String::from("src/kernel.rs"), 3))
        );
        assert_eq!(snap.dap_step_count, 1);
        assert_eq!(snap.dap_last_step, Some(DapStepKind::StepOver));
        assert_eq!(snap.active_breakpoints, vec![2]);
        assert_eq!(snap.watches.len(), 1);
        assert_eq!(snap.watches[0].value, "0xffffffff80102030");
        assert!(snap.watches[0].changed);
    }

    #[test]
    fn test_git_gutter_diff_markers_added_modified_deleted() {
        let mut ui = JotWorkspaceUi::new();
        let head = "alpha\nbeta\ngamma\ndelta\nepsilon";
        // Modify line 2 ("beta" -> "BETA"), delete "delta", add "zeta" at end.
        let working = "alpha\nBETA\ngamma\nepsilon\nzeta";

        ui.dispatch(IdeAction::OpenTab {
            path: String::from("src/diff.rs"),
            content: String::from(working),
            git_head_content: Some(String::from(head)),
        });

        let snap = ui.snapshot();
        let diff_pairs: Vec<(u32, GutterDiffKind)> = snap
            .gutter_markers
            .iter()
            .filter_map(|m| m.diff_kind.map(|k| (m.line, k)))
            .collect();

        assert_eq!(
            diff_pairs,
            vec![
                (2, GutterDiffKind::Modified),
                (3, GutterDiffKind::Deleted),
                (5, GutterDiffKind::Added),
            ]
        );
    }

    #[test]
    fn test_inline_git_blame_tooltip() {
        let mut ui = JotWorkspaceUi::new();
        ui.dispatch(IdeAction::OpenTab {
            path: String::from("src/blame.rs"),
            content: String::from("fn a() {}\nfn b() {}"),
            git_head_content: None,
        });

        ui.dispatch(IdeAction::SetBlameInfo {
            path: String::from("src/blame.rs"),
            entries: vec![BlameLineInfo {
                line: 2,
                commit_short: String::from("9f8e7d6c"),
                author: String::from("Ada"),
                date: String::from("2026-12-03"),
                summary: String::from("Wire Jot LSP diagnostics"),
            }],
        });

        // No tooltip when not hovering.
        assert!(ui.snapshot().blame_tooltip.is_none());

        // Hover line 2 displays formatted inline blame tooltip.
        ui.dispatch(IdeAction::HoverBlameLine { line: Some(2) });
        let tip = ui.snapshot().blame_tooltip.expect("expected blame tooltip");
        assert_eq!(tip.line, 2);
        assert_eq!(tip.commit_short, "9f8e7d6c");
        assert_eq!(
            tip.formatted,
            "9f8e7d6c · Ada · 2026-12-03 — Wire Jot LSP diagnostics"
        );

        // Clearing hover hides the tooltip.
        ui.dispatch(IdeAction::HoverBlameLine { line: None });
        assert!(ui.snapshot().blame_tooltip.is_none());
    }

    #[test]
    fn test_ide_snapshot_view_model_combines_all_subsystems() {
        let mut ui = JotWorkspaceUi::new();
        ui.dispatch(IdeAction::OpenTab {
            path: String::from("apps/jot/src/editor.rs"),
            content: String::from("fn draw() {\n    paint();\n}"),
            git_head_content: Some(String::from("fn draw() {\n    old_paint();\n}")),
        });
        ui.dispatch(IdeAction::ReplaceLine {
            line: 2,
            text: String::from("    paint_frame();"),
        });
        ui.dispatch(IdeAction::PublishDiagnostics {
            path: String::from("apps/jot/src/editor.rs"),
            diagnostics: vec![LspDiagnostic::new(
                "apps/jot/src/editor.rs",
                2,
                5,
                16,
                DiagnosticSeverity::Error,
                "unresolved function `paint_frame`",
            )],
        });
        ui.dispatch(IdeAction::ToggleBreakpoint {
            path: String::from("apps/jot/src/editor.rs"),
            line: 2,
        });
        ui.dispatch(IdeAction::DapStart);
        ui.dispatch(IdeAction::DapPause {
            path: String::from("apps/jot/src/editor.rs"),
            line: 2,
            call_stack: vec![],
        });

        let snap = ui.snapshot();
        assert!(snap.revision > 0);
        assert_eq!(snap.tabs.len(), 1);
        assert_eq!(snap.tabs[0].title, "editor.rs");
        assert!(snap.tabs[0].dirty);
        assert!(snap.tabs[0].active);
        assert_eq!(snap.tabs[0].error_count, 1);
        assert_eq!(snap.total_errors, 1);
        assert_eq!(snap.active_tab_path.as_deref(), Some("apps/jot/src/editor.rs"));

        // Line 2 combines Git Modified bar + breakpoint + exec line + Error severity.
        let line2 = snap
            .gutter_markers
            .iter()
            .find(|m| m.line == 2)
            .expect("line 2 gutter marker");
        assert_eq!(line2.diff_kind, Some(GutterDiffKind::Modified));
        assert!(line2.has_breakpoint);
        assert!(line2.is_exec_line);
        assert_eq!(line2.diagnostic_severity, Some(DiagnosticSeverity::Error));
        assert!(snap.status_line.contains("Jot · editor.rs*"));
        assert!(snap.status_line.contains("E:1 W:0 H:0"));
        assert!(snap.status_line.contains("DAP: Paused"));
    }

    #[test]
    fn test_dap_step_into_and_step_out_call_stack() {
        let mut ui = JotWorkspaceUi::new();
        ui.dispatch(IdeAction::OpenTab {
            path: String::from("src/a.rs"),
            content: String::from("fn caller() {\n    callee();\n}"),
            git_head_content: None,
        });
        ui.dispatch(IdeAction::OpenTab {
            path: String::from("src/b.rs"),
            content: String::from("fn callee() {\n    work();\n}"),
            git_head_content: None,
        });

        ui.dispatch(IdeAction::DapStart);
        ui.dispatch(IdeAction::DapPause {
            path: String::from("src/a.rs"),
            line: 2,
            call_stack: vec![CallStackFrame {
                id: 0,
                name: String::from("caller"),
                path: String::from("src/a.rs"),
                line: 2,
            }],
        });

        ui.dispatch(IdeAction::DapStepInto {
            target: Some((String::from("src/b.rs"), 2)),
        });
        let snap_in = ui.snapshot();
        assert_eq!(snap_in.active_tab_path.as_deref(), Some("src/b.rs"));
        assert_eq!(snap_in.call_stack.len(), 2);
        assert_eq!(snap_in.dap_last_step, Some(DapStepKind::StepInto));

        ui.dispatch(IdeAction::DapStepOut);
        let snap_out = ui.snapshot();
        assert_eq!(snap_out.active_tab_path.as_deref(), Some("src/a.rs"));
        assert_eq!(snap_out.call_stack.len(), 1);
        assert_eq!(snap_out.dap_last_step, Some(DapStepKind::StepOut));
        assert_eq!(snap_out.dap_step_count, 2);

        ui.dispatch(IdeAction::DapStop);
        assert_eq!(ui.dap_state(), DapRunState::Terminated);
    }

    #[test]
    fn test_autocomplete_refilter_and_dismiss() {
        let mut ui = JotWorkspaceUi::new();
        ui.dispatch(IdeAction::OpenTab {
            path: String::from("src/filter.rs"),
            content: String::from("jo"),
            git_head_content: None,
        });
        ui.dispatch(IdeAction::OpenAutocomplete {
            prefix: String::from("j"),
            items: vec![
                CompletionItem::new("jot_open", "fn", CompletionKind::Function),
                CompletionItem::new("jot_save", "fn", CompletionKind::Function),
                CompletionItem::new("jump_next", "fn", CompletionKind::Function),
            ],
        });
        assert_eq!(ui.snapshot().autocomplete_items.len(), 3);

        ui.dispatch(IdeAction::FilterAutocomplete {
            prefix: String::from("jot_s"),
        });
        let snap = ui.snapshot();
        assert_eq!(snap.autocomplete_items.len(), 1);
        assert_eq!(snap.autocomplete_items[0].label, "jot_save");

        ui.dispatch(IdeAction::DismissAutocomplete);
        assert!(!ui.snapshot().autocomplete_visible);
        assert_eq!(ui.dispatch(IdeAction::AcceptAutocomplete), IdeOutcome::NoOp);
    }
}
