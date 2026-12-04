// SPDX-License-Identifier: GPL-3.0-only
//! Interactive line-editor primitives for Spindle (no_std + alloc, host-tested):
//! - S5: Fish-style space-expanding abbreviations (`expand_abbr_at_cursor`).
//! - S7: Readline kill ring (`KillRing`: Ctrl+K / Ctrl+U / Ctrl+W / Ctrl+Y / Alt+Y),
//!   line undo/redo (`UndoStack`: Ctrl+Z / Ctrl+_), and character transpose (`Ctrl+T`).
//! - S8: Live syntax-error preview before Enter (`check_syntax`, `format_syntax_preview`).
//! - S9: Modal Vi editing (`EditMode`, `ViState`, `ViEditor`).
//! - S10: Multi-line editing (`needs_continuation`, `insert_newline`, `cursor_row_col`).
//! - S11: Right-aligned duration/exit prompt & transient prompt (`format_duration`,
//!   `format_right_prompt`, `format_transient_prompt`).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::Span;
use crate::width::{str_width, truncate};

const KILL_RING_MAX: usize = 32;
const UNDO_MAX: usize = 64;

/// Expands a fish-style abbreviation immediately before `cursor` when that token sits in
/// command-head position (start of line, or after `|`, `;`, `(`, or newline, and not
/// inside quotes or a `#` comment).
///
/// Returns `Some((expanded_line, new_cursor))` if an abbreviation matched.
pub fn expand_abbr_at_cursor(
    line: &str,
    cursor: usize,
    abbrs: &BTreeMap<String, String>,
) -> Option<(String, usize)> {
    if abbrs.is_empty() || cursor == 0 || cursor > line.len() || !line.is_char_boundary(cursor) {
        return None;
    }
    let prefix = &line[..cursor];
    // Scan prefix to track quote/comment state and locate the start of the command-head word.
    let mut in_quote: Option<char> = None;
    let mut esc = false;
    let mut head = true;
    let mut word_start: Option<usize> = None;

    for (idx, ch) in prefix.char_indices() {
        if let Some(q) = in_quote {
            if esc {
                esc = false;
            } else if ch == '\\' && q == '"' {
                esc = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        if ch == '#' && word_start.is_none() {
            // Rest of line is a comment.
            return None;
        }
        if matches!(ch, '"' | '\'' | '`') {
            in_quote = Some(ch);
            head = false;
            word_start = None;
            continue;
        }
        if ch.is_whitespace() {
            if word_start.is_some() {
                head = false;
                word_start = None;
            }
            if ch == '\n' {
                head = true;
            }
            continue;
        }
        if matches!(ch, '|' | ';' | '(') {
            head = true;
            word_start = None;
            continue;
        }
        if matches!(ch, ')' | '&' | '<' | '>' | '=') {
            head = false;
            word_start = None;
            continue;
        }
        if head && word_start.is_none() {
            word_start = Some(idx);
        }
    }

    if in_quote.is_some() {
        return None;
    }
    let start = word_start?;
    let word = &prefix[start..cursor];
    if word.is_empty() || word.starts_with('^') {
        return None;
    }
    let replacement = abbrs.get(word)?;
    let mut out = String::with_capacity(line.len() - word.len() + replacement.len());
    out.push_str(&line[..start]);
    out.push_str(replacement);
    let new_cursor = out.len();
    out.push_str(&line[cursor..]);
    Some((out, new_cursor))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct YankState {
    start: usize,
    end: usize,
    ring_index: usize,
}

/// Readline kill ring (`Ctrl+K`, `Ctrl+U`, `Ctrl+W`, `Ctrl+Y`, `Alt+Y`).
#[derive(Clone, Debug, Default)]
pub struct KillRing {
    entries: Vec<String>,
    yank_state: Option<YankState>,
}

impl KillRing {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            yank_state: None,
        }
    }

    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Records killed text. When `append` is true (consecutive forward kills such as
    /// repeated `Ctrl+K`), appends to the newest ring entry instead of creating a new one.
    pub fn push(&mut self, text: &str, append: bool) {
        self.yank_state = None;
        if text.is_empty() {
            return;
        }
        if append {
            if let Some(last) = self.entries.last_mut() {
                last.push_str(text);
                return;
            }
        }
        if self.entries.len() >= KILL_RING_MAX {
            self.entries.remove(0);
        }
        self.entries.push(String::from(text));
    }

    /// Records backward-killed text (`Ctrl+W`, `Ctrl+U`). When `prepend` is true
    /// (consecutive backward kills), prepends to the newest ring entry.
    pub fn push_prepend(&mut self, text: &str, prepend: bool) {
        self.yank_state = None;
        if text.is_empty() {
            return;
        }
        if prepend {
            if let Some(last) = self.entries.last_mut() {
                let mut combined = String::with_capacity(text.len() + last.len());
                combined.push_str(text);
                combined.push_str(last);
                *last = combined;
                return;
            }
        }
        if self.entries.len() >= KILL_RING_MAX {
            self.entries.remove(0);
        }
        self.entries.push(String::from(text));
    }

    /// `Ctrl+Y`: inserts the most recent kill at `*cursor`.
    pub fn yank(&mut self, line: &mut String, cursor: &mut usize) -> bool {
        let Some(text) = self.entries.last() else {
            return false;
        };
        let pos = (*cursor).min(line.len());
        if !line.is_char_boundary(pos) {
            return false;
        }
        line.insert_str(pos, text);
        let end = pos + text.len();
        *cursor = end;
        self.yank_state = Some(YankState {
            start: pos,
            end,
            ring_index: self.entries.len() - 1,
        });
        true
    }

    /// `Alt+Y`: cycles through older kill-ring entries when immediately after `yank` or
    /// `yank_pop`, replacing the just-yanked range.
    pub fn yank_pop(&mut self, line: &mut String, cursor: &mut usize) -> bool {
        let Some(state) = self.yank_state else {
            return false;
        };
        if self.entries.len() < 2
            || *cursor != state.end
            || state.start > state.end
            || state.end > line.len()
            || !line.is_char_boundary(state.start)
            || !line.is_char_boundary(state.end)
        {
            self.yank_state = None;
            return false;
        }
        let next_idx = if state.ring_index == 0 {
            self.entries.len() - 1
        } else {
            state.ring_index - 1
        };
        let replacement = &self.entries[next_idx];
        line.replace_range(state.start..state.end, replacement);
        let new_end = state.start + replacement.len();
        *cursor = new_end;
        self.yank_state = Some(YankState {
            start: state.start,
            end: new_end,
            ring_index: next_idx,
        });
        true
    }

    /// Ends an active yank-pop sequence (call on any non-yank edit or cursor move).
    pub fn break_yank(&mut self) {
        self.yank_state = None;
    }
}

/// Bounded undo/redo stack for the current command line (`Ctrl+Z` / `Ctrl+_`).
#[derive(Clone, Debug, Default)]
pub struct UndoStack {
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
}

impl UndoStack {
    pub fn new() -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    /// Saves a snapshot before an edit mutates the line. Deduplicates identical top states.
    pub fn record(&mut self, line: &str, cursor: usize) {
        if let Some((last_line, last_cur)) = self.undo.last() {
            if last_line == line && *last_cur == cursor {
                return;
            }
        }
        if self.undo.len() >= UNDO_MAX {
            self.undo.remove(0);
        }
        self.undo.push((String::from(line), cursor));
        self.redo.clear();
    }

    /// Restores the previous line snapshot, pushing the current state onto the redo stack.
    pub fn undo(&mut self, current_line: &str, current_cursor: usize) -> Option<(String, usize)> {
        let prev = self.undo.pop()?;
        if self.redo.len() >= UNDO_MAX {
            self.redo.remove(0);
        }
        self.redo.push((String::from(current_line), current_cursor));
        Some(prev)
    }

    /// Re-applies an undone snapshot.
    pub fn redo(&mut self, current_line: &str, current_cursor: usize) -> Option<(String, usize)> {
        let next = self.redo.pop()?;
        if self.undo.len() >= UNDO_MAX {
            self.undo.remove(0);
        }
        self.undo.push((String::from(current_line), current_cursor));
        Some(next)
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
}

/// Readline `Ctrl+T` (`transpose-chars`): swaps the character before the cursor with the
/// character at the cursor (or the last two characters when at end-of-line).
pub fn transpose_chars(line: &mut String, cursor: &mut usize) -> bool {
    let pos = (*cursor).min(line.len());
    if pos == 0 || !line.is_char_boundary(pos) {
        return false;
    }
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    if chars.len() < 2 {
        return false;
    }
    let cur_idx = chars
        .iter()
        .position(|(byte_i, _)| *byte_i == pos)
        .unwrap_or(chars.len());
    let (a_idx, b_idx) = if cur_idx == chars.len() {
        (chars.len() - 2, chars.len() - 1)
    } else if cur_idx == 0 {
        return false;
    } else {
        (cur_idx - 1, cur_idx)
    };
    let (a_start, a_ch) = chars[a_idx];
    let (_, b_ch) = chars[b_idx];
    let b_end = chars[b_idx].0 + b_ch.len_utf8();
    let mut swapped = String::with_capacity(a_ch.len_utf8() + b_ch.len_utf8());
    swapped.push(b_ch);
    swapped.push(a_ch);
    line.replace_range(a_start..b_end, &swapped);
    *cursor = b_end;
    true
}

/// Inline syntax diagnostic shown before Enter (S8/S10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxDiagnostic {
    pub message: String,
    pub span: Option<Span>,
    /// `true` for constructs that are simply unfinished (unclosed quote/bracket, trailing `|`).
    pub incomplete: bool,
}

/// Checks `line` for syntax errors before Enter using `spindle_shell::parser`.
/// Returns `None` when the line is blank or parses cleanly.
pub fn check_syntax(line: &str) -> Option<SyntaxDiagnostic> {
    if line.trim().is_empty() {
        return None;
    }
    match crate::parser::parse(line) {
        Ok(_) => None,
        Err(e) => {
            let msg_lower = e.message.to_lowercase();
            let incomplete = msg_lower.contains("not closed")
                || msg_lower.contains("unclosed")
                || msg_lower.contains("unterminated")
                || msg_lower.contains("expected a command after `|`")
                || msg_lower.contains("expected `)`")
                || msg_lower.contains("expected `]`")
                || msg_lower.contains("expected `}`")
                || line.trim_end().ends_with('|');
            Some(SyntaxDiagnostic {
                message: e.message,
                span: e.span,
                incomplete,
            })
        }
    }
}

/// Renders a compact 1-line inline syntax diagnostic below the prompt (`(ansi, rows_used)`).
pub fn format_syntax_preview(
    diag: &SyntaxDiagnostic,
    _line: &str,
    cols: usize,
    color: bool,
) -> (String, usize) {
    let inner = cols.saturating_sub(4).max(16);
    let label = if diag.incomplete { "incomplete" } else { "syntax" };
    let msg = truncate(&format!("{}: {}", label, diag.message), inner);
    if !color {
        return (format!("\r\n  ! {}\x1b[K", msg), 1);
    }
    let accent = if diag.incomplete {
        "\x1b[38;2;245;158;11m"
    } else {
        "\x1b[38;2;244;63;94m"
    };
    (format!("\r\n{}  ↳ {}\x1b[0m\x1b[K", accent, msg), 1)
}

// ============================================================================
// S9: Modal Vi editing (`EditMode`, `ViState`, `ViEditor`)
// ============================================================================

/// Line-editor keybinding mode (configured via `set edit-mode = vi|emacs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditMode {
    #[default]
    Emacs,
    Vi,
}

impl EditMode {
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "emacs" => Some(Self::Emacs),
            "vi" | "vim" => Some(Self::Vi),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Emacs => "emacs",
            Self::Vi => "vi",
        }
    }
}

/// Active sub-mode when `EditMode::Vi` is enabled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViState {
    #[default]
    Insert,
    Normal,
}

impl ViState {
    /// Short prompt badge shown when `EditMode::Vi` is active.
    pub fn badge(self) -> &'static str {
        match self {
            Self::Insert => "[I]",
            Self::Normal => "[N]",
        }
    }
}

/// Outcome returned by [`ViEditor`] so the terminal knows how to react.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViAction {
    /// Key was consumed; no visual change needed (e.g. pending `d` or `c` operator).
    None,
    /// Line, cursor, or Vi state changed; redraw the prompt.
    Redraw,
    /// `k` in Normal mode: recall previous history entry.
    HistoryPrev,
    /// `j` in Normal mode: recall next history entry.
    HistoryNext,
    /// Enter in Normal mode: execute the line.
    Submit,
    /// In Insert mode: let normal editing handle the key.
    PassThrough,
}

/// Stateful Vi line-editing controller (S9).
#[derive(Clone, Debug, Default)]
pub struct ViEditor {
    pub mode: EditMode,
    pub state: ViState,
    pending_op: Option<char>,
}

impl ViEditor {
    pub fn new(mode: EditMode) -> Self {
        Self {
            mode,
            state: ViState::Insert,
            pending_op: None,
        }
    }

    /// Resets back to Insert mode at the start of a new prompt.
    pub fn reset_for_prompt(&mut self) {
        self.state = ViState::Insert;
        self.pending_op = None;
    }

    /// Switches editing mode (resets to Insert state).
    pub fn set_mode(&mut self, mode: EditMode) {
        self.mode = mode;
        self.reset_for_prompt();
    }

    /// Handles `Escape`. In `EditMode::Vi`:
    /// - From `Insert`: enters `Normal` and clamps cursor back one char if `cursor > 0`.
    /// - From `Normal`: clears any pending operator (`d`/`c`).
    pub fn handle_escape(&mut self, line: &str, cursor: &mut usize) -> ViAction {
        if self.mode != EditMode::Vi {
            return ViAction::PassThrough;
        }
        self.pending_op = None;
        if self.state == ViState::Insert {
            self.state = ViState::Normal;
            if *cursor > 0 {
                *cursor = prev_char(line, *cursor);
            }
            ViAction::Redraw
        } else {
            ViAction::None
        }
    }

    /// Handles `Enter`. In Normal mode, submits the line and resets state to Insert.
    pub fn handle_enter(&mut self) -> ViAction {
        if self.mode == EditMode::Vi && self.state == ViState::Normal {
            self.pending_op = None;
            self.state = ViState::Insert;
            ViAction::Submit
        } else {
            ViAction::PassThrough
        }
    }

    /// Handles a printable character key in Vi mode.
    /// In `EditMode::Emacs` or `ViState::Insert`, returns `ViAction::PassThrough`.
    pub fn handle_char(
        &mut self,
        ch: char,
        line: &mut String,
        cursor: &mut usize,
        kill_ring: &mut KillRing,
        undo: &mut UndoStack,
    ) -> ViAction {
        if self.mode != EditMode::Vi || self.state != ViState::Normal {
            return ViAction::PassThrough;
        }
        *cursor = (*cursor).min(line.len());
        if !line.is_char_boundary(*cursor) {
            *cursor = prev_char(line, *cursor);
        }

        // Handle pending two-key operators: `dd`, `dw`, `cw`.
        if let Some(op) = self.pending_op.take() {
            match (op, ch) {
                ('d', 'd') => {
                    if !line.is_empty() {
                        undo.record(line, *cursor);
                        kill_ring.push(line, false);
                        line.clear();
                        *cursor = 0;
                    }
                    return ViAction::Redraw;
                }
                ('d', 'w') => {
                    let end = vi_next_word_start(line, *cursor);
                    if end > *cursor {
                        undo.record(line, *cursor);
                        let killed: String = line.drain(*cursor..end).collect();
                        kill_ring.push(&killed, false);
                        clamp_normal_cursor(line, cursor);
                    }
                    return ViAction::Redraw;
                }
                ('c', 'w') => {
                    let end = vi_change_word_end(line, *cursor);
                    undo.record(line, *cursor);
                    if end > *cursor {
                        let killed: String = line.drain(*cursor..end).collect();
                        kill_ring.push(&killed, false);
                    }
                    self.state = ViState::Insert;
                    return ViAction::Redraw;
                }
                _ => {
                    // Unknown second key cancels operator.
                    return ViAction::None;
                }
            }
        }

        match ch {
            // Mode transitions into Insert.
            'i' => {
                self.state = ViState::Insert;
                ViAction::Redraw
            }
            'a' => {
                if *cursor < line.len() {
                    *cursor = next_char(line, *cursor);
                }
                self.state = ViState::Insert;
                ViAction::Redraw
            }
            'I' => {
                *cursor = line
                    .char_indices()
                    .find(|(_, c)| !c.is_whitespace())
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                self.state = ViState::Insert;
                ViAction::Redraw
            }
            'A' => {
                *cursor = line.len();
                self.state = ViState::Insert;
                ViAction::Redraw
            }

            // Basic motions.
            'h' => {
                *cursor = prev_char(line, *cursor);
                ViAction::Redraw
            }
            'l' => {
                let last = last_char_start(line);
                if *cursor < last {
                    *cursor = next_char(line, *cursor);
                }
                ViAction::Redraw
            }
            'k' => ViAction::HistoryPrev,
            'j' => ViAction::HistoryNext,
            '0' => {
                *cursor = 0;
                ViAction::Redraw
            }
            '$' => {
                *cursor = last_char_start(line);
                ViAction::Redraw
            }

            // Word motions.
            'w' => {
                let next = vi_next_word_start(line, *cursor);
                let last = last_char_start(line);
                *cursor = next.min(last);
                ViAction::Redraw
            }
            'b' => {
                *cursor = vi_prev_word_start(line, *cursor);
                ViAction::Redraw
            }
            'e' => {
                *cursor = vi_word_end(line, *cursor);
                ViAction::Redraw
            }

            // Single-key edits.
            'x' => {
                if *cursor < line.len() {
                    undo.record(line, *cursor);
                    let end = next_char(line, *cursor);
                    let killed: String = line.drain(*cursor..end).collect();
                    kill_ring.push(&killed, false);
                    clamp_normal_cursor(line, cursor);
                }
                ViAction::Redraw
            }
            'D' => {
                if *cursor < line.len() {
                    undo.record(line, *cursor);
                    let killed: String = line.drain(*cursor..).collect();
                    kill_ring.push(&killed, false);
                    clamp_normal_cursor(line, cursor);
                }
                ViAction::Redraw
            }
            'C' => {
                undo.record(line, *cursor);
                if *cursor < line.len() {
                    let killed: String = line.drain(*cursor..).collect();
                    kill_ring.push(&killed, false);
                }
                self.state = ViState::Insert;
                ViAction::Redraw
            }

            // Pending two-key operators.
            'd' | 'c' => {
                self.pending_op = Some(ch);
                ViAction::None
            }

            // Undo (`u`).
            'u' => {
                if let Some((prev_line, prev_cur)) = undo.undo(line, *cursor) {
                    *line = prev_line;
                    *cursor = prev_cur;
                    clamp_normal_cursor(line, cursor);
                }
                ViAction::Redraw
            }

            // Paste after cursor (`p`).
            'p' => {
                if let Some(text) = kill_ring.entries().last().cloned() {
                    undo.record(line, *cursor);
                    let insert_at = if *cursor < line.len() {
                        next_char(line, *cursor)
                    } else {
                        line.len()
                    };
                    line.insert_str(insert_at, &text);
                    let end = insert_at + text.len();
                    *cursor = prev_char(line, end);
                }
                ViAction::Redraw
            }

            _ => ViAction::None,
        }
    }
}

fn prev_char(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    if i == 0 {
        return 0;
    }
    i -= 1;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let ch = s[idx..].chars().next().unwrap();
    idx + ch.len_utf8()
}

fn last_char_start(s: &str) -> usize {
    s.char_indices().next_back().map(|(i, _)| i).unwrap_or(0)
}

fn clamp_normal_cursor(line: &str, cursor: &mut usize) {
    if line.is_empty() {
        *cursor = 0;
    } else {
        let last = last_char_start(line);
        if *cursor > last {
            *cursor = last;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Punct,
}

fn char_class(c: char) -> CharClass {
    if c.is_whitespace() {
        CharClass::Space
    } else if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

/// Vi `w`: byte offset of the start of the next word (or `line.len()`).
fn vi_next_word_start(line: &str, cursor: usize) -> usize {
    if cursor >= line.len() {
        return line.len();
    }
    let mut it = line[cursor..].char_indices();
    let Some((_, first)) = it.next() else {
        return line.len();
    };
    let start_cls = char_class(first);
    let mut skipping_same = start_cls != CharClass::Space;
    for (rel, c) in it {
        let cls = char_class(c);
        if skipping_same {
            if cls != start_cls {
                if cls != CharClass::Space {
                    return cursor + rel;
                }
                skipping_same = false;
            }
        } else if cls != CharClass::Space {
            return cursor + rel;
        }
    }
    line.len()
}

/// Vi `cw`: deletes up to the end of the current word (preserving trailing spaces, like Vim).
fn vi_change_word_end(line: &str, cursor: usize) -> usize {
    if cursor >= line.len() {
        return line.len();
    }
    let mut it = line[cursor..].char_indices();
    let Some((_, first)) = it.next() else {
        return line.len();
    };
    let start_cls = char_class(first);
    if start_cls == CharClass::Space {
        return vi_next_word_start(line, cursor);
    }
    for (rel, c) in it {
        if char_class(c) != start_cls {
            return cursor + rel;
        }
    }
    line.len()
}

/// Vi `b`: byte offset of the start of the previous word.
fn vi_prev_word_start(line: &str, cursor: usize) -> usize {
    if cursor == 0 {
        return 0;
    }
    let prefix = &line[..cursor.min(line.len())];
    let chars: Vec<(usize, char)> = prefix.char_indices().collect();
    if chars.is_empty() {
        return 0;
    }
    let mut i = chars.len() - 1;
    // Skip whitespace immediately before cursor.
    while i > 0 && char_class(chars[i].1) == CharClass::Space {
        i -= 1;
    }
    let target_cls = char_class(chars[i].1);
    while i > 0 && char_class(chars[i - 1].1) == target_cls {
        i -= 1;
    }
    chars[i].0
}

/// Vi `e`: byte offset of the last character of the current or next word.
fn vi_word_end(line: &str, cursor: usize) -> usize {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    if chars.is_empty() {
        return 0;
    }
    let cur_idx = chars
        .iter()
        .position(|(b, _)| *b >= cursor)
        .unwrap_or(chars.len() - 1);
    let mut i = (cur_idx + 1).min(chars.len() - 1);
    while i < chars.len() - 1 && char_class(chars[i].1) == CharClass::Space {
        i += 1;
    }
    let target_cls = char_class(chars[i].1);
    while i + 1 < chars.len() && char_class(chars[i + 1].1) == target_cls {
        i += 1;
    }
    chars[i].0
}

// ============================================================================
// S10: Multi-line editing (`needs_continuation`, `insert_newline`, `cursor_row_col`)
// ============================================================================

/// Continuation prefix rendered at the start of line 2+ in a multi-line buffer.
pub const CONTINUATION_PROMPT: &str = "   .. ";

/// Inserts a literal newline at `*cursor` (used by `Alt+Enter` and auto-continuation).
pub fn insert_newline(line: &mut String, cursor: &mut usize) {
    let pos = (*cursor).min(line.len());
    if line.is_char_boundary(pos) {
        line.insert(pos, '\n');
        *cursor = pos + 1;
    }
}

/// Returns `true` when `line` has unclosed quotes (`"`, `'`, `` ` ``), unbalanced
/// brackets (`(`, `[`, `{`), or a trailing pipe `|` / backslash `\`, indicating that
/// pressing `Enter` should insert a continuation newline rather than execute.
pub fn needs_continuation(line: &str) -> bool {
    if line.trim().is_empty() {
        return false;
    }
    let mut in_quote: Option<char> = None;
    let mut esc = false;
    let mut parens: i32 = 0;
    let mut brackets: i32 = 0;
    let mut braces: i32 = 0;
    let mut last_sig: Option<char> = None;
    let mut in_comment = false;

    for ch in line.chars() {
        if in_comment {
            if ch == '\n' {
                in_comment = false;
            }
            continue;
        }
        if let Some(q) = in_quote {
            if esc {
                esc = false;
            } else if ch == '\\' && q == '"' {
                esc = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        if ch == '#' {
            in_comment = true;
            continue;
        }
        if matches!(ch, '"' | '\'' | '`') {
            in_quote = Some(ch);
            last_sig = Some(ch);
            continue;
        }
        match ch {
            '(' => {
                parens += 1;
                last_sig = Some(ch);
            }
            ')' => {
                parens = (parens - 1).max(0);
                last_sig = Some(ch);
            }
            '[' => {
                brackets += 1;
                last_sig = Some(ch);
            }
            ']' => {
                brackets = (brackets - 1).max(0);
                last_sig = Some(ch);
            }
            '{' => {
                braces += 1;
                last_sig = Some(ch);
            }
            '}' => {
                braces = (braces - 1).max(0);
                last_sig = Some(ch);
            }
            c if c.is_whitespace() => {}
            c => {
                last_sig = Some(c);
            }
        }
    }

    in_quote.is_some()
        || parens > 0
        || brackets > 0
        || braces > 0
        || matches!(last_sig, Some('|' | '\\'))
}

/// Computes the visual `(row_offset, col)` of `cursor` within a (possibly multi-line)
/// buffer rendered with `prompt_width` on line 0 and `cont_width` on subsequent lines.
pub fn cursor_row_col(
    line: &str,
    cursor: usize,
    prompt_width: usize,
    cont_width: usize,
    cols: usize,
) -> (usize, usize) {
    let cols = cols.max(1);
    let prefix = &line[..cursor.min(line.len())];
    let mut row = 0usize;
    let mut segs = prefix.split('\n').peekable();
    let mut seg_idx = 0usize;
    while let Some(seg) = segs.next() {
        let lead = if seg_idx == 0 { prompt_width } else { cont_width };
        let w = lead + str_width(seg);
        if segs.peek().is_some() {
            // Finished this logical line; advance by wrapped rows.
            row += (w / cols) + 1;
        } else {
            return (row + w / cols, w % cols);
        }
        seg_idx += 1;
    }
    (0, prompt_width % cols)
}

// ============================================================================
// S11: Right-aligned duration/exit prompt & transient prompt
// ============================================================================

/// Formats an execution duration in milliseconds for the right-aligned prompt
/// (`142ms`, `3.2s`, `1m05s`).
pub fn format_duration(ms: u64) -> String {
    if ms < 1_000 {
        format!("{}ms", ms)
    } else if ms < 60_000 {
        let secs = ms / 1_000;
        let tenths = (ms % 1_000) / 100;
        format!("{}.{}s", secs, tenths)
    } else {
        let mins = ms / 60_000;
        let secs = (ms % 60_000) / 1_000;
        format!("{}m{:02}s", mins, secs)
    }
}

/// Formats a right-aligned prompt segment containing the execution duration and exit
/// status badge, padded with leading spaces so it lands flush with column `cols`.
/// Returns an empty string if there is not enough room after `left_width`.
pub fn format_right_prompt(
    duration_ms: Option<u64>,
    exit_code: i32,
    cols: usize,
    left_width: usize,
    color: bool,
) -> String {
    let dur_plain = duration_ms.map(format_duration);
    let badge_plain = if exit_code == 0 {
        String::from("✓")
    } else {
        format!("✗ {}", exit_code)
    };
    let plain = match &dur_plain {
        Some(d) => format!("{} {}", d, badge_plain),
        None => badge_plain.clone(),
    };
    let right_w = str_width(&plain);
    if left_width + 2 + right_w > cols {
        return String::new();
    }
    let pad = cols - left_width - right_w;
    let styled = if color {
        let badge_ansi = if exit_code == 0 {
            String::from("\x1b[1;38;2;16;185;129m✓\x1b[0m")
        } else {
            format!("\x1b[1;38;2;244;63;94m✗ {}\x1b[0m", exit_code)
        };
        match dur_plain {
            Some(d) => format!("\x1b[38;2;245;158;11m{}\x1b[0m {}", d, badge_ansi),
            None => badge_ansi,
        }
    } else {
        plain
    };
    format!("{}{}", " ".repeat(pad), styled)
}

/// Collapses a submitted prompt into a compact transient `> <command>` line (S11).
pub fn format_transient_prompt(command: &str, color: bool) -> String {
    if color {
        format!("\x1b[1;38;2;16;185;129m>\x1b[0m {}", command)
    } else {
        format!("> {}", command)
    }
}
