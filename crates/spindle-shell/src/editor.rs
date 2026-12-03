// SPDX-License-Identifier: GPL-3.0-only
//! Interactive line-editor primitives for Spindle (no_std + alloc, host-tested):
//! - S5: Fish-style space-expanding abbreviations (`expand_abbr_at_cursor`).
//! - S7: Readline kill ring (`KillRing`: Ctrl+K / Ctrl+U / Ctrl+W / Ctrl+Y / Alt+Y),
//!   line undo/redo (`UndoStack`: Ctrl+Z / Ctrl+_), and character transpose (`Ctrl+T`).
//! - S8/S10: Live syntax-error preview before Enter (`check_syntax`, `format_syntax_preview`).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::Span;
use crate::width::truncate;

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
