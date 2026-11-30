// SPDX-License-Identifier: GPL-3.0-only
//! Line-editor pieces a terminal's command line uses, kept here so they are host-tested:
//!
//! - [`KillRing`]: Ctrl+K / Ctrl+U / Ctrl+Backspace / Alt+D kill into it (consecutive kills join),
//!   Ctrl+Y yanks, Alt+Y swaps the yank for the one before (readline, zsh, fish).
//! - [`Undo`]: Ctrl+Z / Ctrl+_ undo, Ctrl+Shift+Z redo; typing a word is one step.
//! - [`expand_abbr`]: fish abbreviations (`gs` becomes `git status` when Space or Enter
//!   follows a command word).
//! - [`unfinished`]: why a line cannot run yet (an open quote or bracket, a trailing `|`).
//! - [`transpose`]: Alt+T swaps the two characters at the cursor.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

/// What was killed, newest first.
#[derive(Clone, Debug, Default)]
pub struct KillRing {
    items: VecDeque<String>,
    /// The last edit was a kill: the next kill joins it.
    joining: bool,
    /// Where the last yank put its text in the line, and which item it was.
    yanked: Option<(usize, usize, usize)>,
}

const RING: usize = 16;

impl KillRing {
    pub fn new() -> KillRing { KillRing::default() }

    /// Keeps `text`. `before` is true when it was cut from before the cursor (Ctrl+U,
    /// Ctrl+Backspace), so a joined kill goes in front.
    pub fn kill(&mut self, text: &str, before: bool) {
        self.yanked = None;
        if text.is_empty() { return; }
        if self.joining {
            if let Some(top) = self.items.front_mut() {
                if before { top.insert_str(0, text); } else { top.push_str(text); }
                return;
            }
        }
        self.items.push_front(String::from(text));
        self.items.truncate(RING);
        self.joining = true;
    }

    /// Any edit that is not a kill or a yank ends joining and yank-pop.
    pub fn other_edit(&mut self) {
        self.joining = false;
        self.yanked = None;
    }

    /// Ctrl+Y: inserts the newest kill at `at`; returns the new cursor.
    pub fn yank(&mut self, line: &mut String, at: usize) -> Option<usize> {
        let text = self.items.front()?.clone();
        line.insert_str(at, &text);
        self.joining = false;
        self.yanked = Some((at, at + text.len(), 0));
        Some(at + text.len())
    }

    /// Alt+Y right after a yank: replaces it with the kill before; returns the new cursor.
    pub fn yank_pop(&mut self, line: &mut String) -> Option<usize> {
        let (start, end, i) = self.yanked?;
        if self.items.len() < 2 || end > line.len() { return None; }
        let next = (i + 1) % self.items.len();
        let text = self.items[next].clone();
        line.replace_range(start..end, &text);
        self.yanked = Some((start, start + text.len(), next));
        Some(start + text.len())
    }

    pub fn len(&self) -> usize { self.items.len() }
    pub fn is_empty(&self) -> bool { self.items.is_empty() }
}

/// What kind of edit came before, so typing a word is one undo step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    /// A character that is not a space.
    Type,
    /// Anything else: a space, a delete, a kill, a yank, a completion, history.
    Other,
}

/// Undo and redo for one command line.
#[derive(Clone, Debug, Default)]
pub struct Undo {
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
    last: Option<EditKind>,
}

const UNDO_MAX: usize = 200;

impl Undo {
    pub fn new() -> Undo { Undo::default() }

    /// Call before changing the line, with the line as it is now.
    pub fn before(&mut self, line: &str, at: usize, kind: EditKind) {
        self.redo.clear();
        if kind == EditKind::Type && self.last == Some(EditKind::Type) { return; }
        if self.undo.last().is_some_and(|(l, _)| l == line) { self.last = Some(kind); return; }
        self.undo.push((String::from(line), at));
        if self.undo.len() > UNDO_MAX { self.undo.remove(0); }
        self.last = Some(kind);
    }

    /// The cursor moved without an edit: the next typed character starts a new step.
    pub fn moved(&mut self) { self.last = None; }

    pub fn undo(&mut self, line: &mut String, at: &mut usize) -> bool {
        let Some((l, a)) = self.undo.pop() else { return false };
        self.redo.push((core::mem::replace(line, l), *at));
        *at = a.min(line.len());
        self.last = None;
        true
    }

    pub fn redo(&mut self, line: &mut String, at: &mut usize) -> bool {
        let Some((l, a)) = self.redo.pop() else { return false };
        self.undo.push((core::mem::replace(line, l), *at));
        *at = a.min(line.len());
        self.last = None;
        true
    }

    /// A new prompt: nothing to undo.
    pub fn clear(&mut self) { *self = Undo::default(); }
}

/// The word just before `at` when it is in command position (the first word of the line
/// or after `|`, `;`, `&&`, `(`), as a byte range.
fn command_word(line: &str, at: usize) -> Option<(usize, usize)> {
    let at = at.min(line.len());
    let before = &line[..at];
    let start = before.rfind(|c: char| c.is_whitespace() || matches!(c, '|' | ';' | '(' | '&')).map(|i| i + 1).unwrap_or(0);
    if start == at { return None; }
    let head = before[..start].trim_end();
    let head = head.strip_suffix(|c: char| matches!(c, '|' | ';' | '(' | '&')).map(|_| "").unwrap_or(head);
    if !head.is_empty() { return None; }
    // Inside quotes nothing expands.
    if before[..start].chars().filter(|&c| c == '"').count() % 2 == 1 || before[..start].chars().filter(|&c| c == '\'').count() % 2 == 1 {
        return None;
    }
    Some((start, at))
}

/// fish abbreviations: when the word before `at` is a command word named in `abbrs`,
/// the line with it expanded and the new cursor.
pub fn expand_abbr(line: &str, at: usize, abbrs: &[(String, String)]) -> Option<(String, usize)> {
    let (s, e) = command_word(line, at)?;
    let word = &line[s..e];
    let (_, exp) = abbrs.iter().find(|(k, _)| k == word)?;
    let mut out = String::from(&line[..s]);
    out.push_str(exp);
    let cursor = out.len();
    out.push_str(&line[e..]);
    Some((out, cursor))
}

/// Why `line` cannot run yet, or `None` when it can.
pub fn unfinished(line: &str) -> Option<&'static str> {
    let mut stack: Vec<char> = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut comment = false;
    for c in line.chars() {
        if comment { if c == '\n' { comment = false; } continue; }
        if let Some(q) = quote {
            if q == '"' && escaped { escaped = false; continue; }
            if q == '"' && c == '\\' { escaped = true; continue; }
            if c == q { quote = None; }
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            '#' => comment = true,
            '(' | '[' | '{' => stack.push(c),
            ')' | ']' | '}' => {
                let want = match c { ')' => '(', ']' => '[', _ => '{' };
                if stack.pop() != Some(want) { return None; } // a stray closer: the parser explains it
            }
            _ => {}
        }
    }
    if let Some(q) = quote {
        return Some(match q { '"' => "an open \" quote", '\'' => "an open ' quote", _ => "an open ` quote" });
    }
    if let Some(&b) = stack.last() {
        return Some(match b { '(' => "an open ( bracket", '[' => "an open [ list", _ => "an open { record" });
    }
    let t = line.trim_end();
    if t.ends_with('|') && !t.ends_with("||") { return Some("a | with nothing after it"); }
    None
}

/// Ctrl+T: swaps the characters before and at the cursor (at the end: the last two);
/// returns the new cursor.
pub fn transpose(line: &mut String, at: usize) -> Option<usize> {
    let at = at.min(line.len());
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    if chars.len() < 2 { return None; }
    let i = chars.iter().position(|&(b, _)| b >= at).unwrap_or(chars.len());
    let i = if i == chars.len() { i - 1 } else { i };
    if i == 0 { return None; }
    let (a, ca) = chars[i - 1];
    let (_, cb) = chars[i];
    let end = a + ca.len_utf8() + cb.len_utf8();
    let mut swapped = String::new();
    swapped.push(cb);
    swapped.push(ca);
    line.replace_range(a..end, &swapped);
    Some(end)
}
