// SPDX-License-Identifier: GPL-3.0-only
//! Spindle's history store: every command with the folder it ran in, its exit code, how
//! long it took, when it started and which pane session ran it (atuin's model), kept in
//! one text file shared by every pane and window.
//!
//! The file is one record a line, tab separated:
//!
//! ```text
//! started_ms <TAB> duration_ms <TAB> exit <TAB> session <TAB> cwd <TAB> command
//! ```
//!
//! `\t`, `\n`, `\r` and `\\` in the folder and the command are escaped. Lines that do not
//! parse are skipped, so a torn last line after a crash costs one entry, never the file.
//! Records are appended as commands finish; when the file holds more than `max * 5 / 4`
//! records the terminal rewrites it from [`History::encode_all`].
//!
//! On top of the store:
//! - [`History::suggest`]: the fish-style ghost (same folder first, then the newest
//!   success; a command that was not found is never suggested).
//! - [`History::search`]: fuzzy search with atuin's filters ([`Filter`]).
//! - [`History::stats`]: the most used commands and how often they failed.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::shell_ui::{fuzzy_search_history, FuzzyMatch};

/// Exit code a terminal records when the command was not found.
pub const NOT_FOUND: i32 = 127;

/// One command as it ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub command: String,
    /// The folder it ran in, as the terminal shows it (no leading `/` on SexOS).
    pub cwd: String,
    pub exit: i32,
    pub duration_ms: u64,
    /// Civil time in ms since the Unix epoch, or 0 when the clock was not set.
    pub started_ms: u64,
    /// Which pane session ran it: [`Filter::Session`] shows only these.
    pub session: u32,
}

/// Which entries a search looks at (Ctrl+R cycles them, as atuin does).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    Folder,
    Session,
}

impl Filter {
    pub fn next(self) -> Filter {
        match self {
            Filter::All => Filter::Folder,
            Filter::Folder => Filter::Session,
            Filter::Session => Filter::All,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "all",
            Filter::Folder => "this folder",
            Filter::Session => "this pane",
        }
    }
}

/// A search hit: the newest entry of that command, and how often it ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub m: FuzzyMatch,
    /// Index into [`History::entries`] of the newest run.
    pub entry: usize,
    pub runs: usize,
}

/// One line of [`History::stats`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stat {
    pub command: String,
    pub runs: usize,
    pub failed: usize,
}

impl Stat {
    /// Rounded percentage of runs that exited non-zero (`0..=100`).
    pub fn failure_rate_pct(&self) -> u8 {
        if self.runs == 0 {
            0
        } else {
            (((self.failed * 100) + self.runs / 2) / self.runs).min(100) as u8
        }
    }
}

/// One directory ranked by frecency (frequency × recency) for `z <query>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirScore {
    pub path: String,
    pub score: u64,
    pub visits: usize,
    pub last_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub struct History {
    entries: Vec<Entry>,
    max: usize,
    /// Records in the file (entries loaded plus appended), to know when to compact.
    on_disk: usize,
}

impl History {
    pub fn new(max: usize) -> History { History { entries: Vec::new(), max: max.max(1), on_disk: 0 } }

    /// Reads the file's text; keeps the newest `max` records.
    pub fn parse(text: &str, max: usize) -> History {
        let mut h = History::new(max);
        for line in text.split('\n') {
            if let Some(e) = decode(line) {
                h.entries.push(e);
                h.on_disk += 1;
            }
        }
        if h.entries.len() > h.max {
            let drop = h.entries.len() - h.max;
            h.entries.drain(..drop);
        }
        h
    }

    pub fn entries(&self) -> &[Entry] { &self.entries }
    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }

    /// Adds a finished command; returns the record line to append to the file
    /// (newline included). Blank commands and commands starting with a space (as in
    /// bash's `ignorespace`) are not kept: `None`.
    pub fn push(&mut self, e: Entry) -> Option<String> {
        if e.command.trim().is_empty() || e.command.starts_with(' ') { return None; }
        let line = encode(&e);
        self.entries.push(e);
        if self.entries.len() > self.max { self.entries.remove(0); }
        self.on_disk += 1;
        Some(line)
    }

    /// The file has grown past a quarter more than it keeps: rewrite it from
    /// [`History::encode_all`] (then call [`History::compacted`]).
    pub fn wants_compaction(&self) -> bool { self.on_disk > self.max + self.max / 4 }
    pub fn compacted(&mut self) { self.on_disk = self.entries.len(); }

    pub fn encode_all(&self) -> String {
        let mut out = String::new();
        for e in &self.entries { out.push_str(&encode(e)); }
        out
    }

    /// Commands, oldest first, with repeats next to each other dropped: what Up/Down
    /// walks through.
    pub fn commands(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for e in &self.entries {
            if out.last() != Some(&e.command) { out.push(e.command.clone()); }
        }
        out
    }

    /// The rest of the command fish would suggest after `line`, typed in `cwd`:
    /// 1. the newest command that starts with `line` and succeeded in this folder,
    /// 2. else the newest that succeeded anywhere,
    /// 3. else the newest that ran at all (but never one that was not found).
    pub fn suggest(&self, line: &str, cwd: &str) -> Option<&str> {
        if line.is_empty() { return None; }
        let mut any_ok: Option<&Entry> = None;
        let mut any: Option<&Entry> = None;
        for e in self.entries.iter().rev() {
            if e.command.len() <= line.len() || !e.command.starts_with(line) || e.exit == NOT_FOUND { continue; }
            if e.exit == 0 && e.cwd == cwd { return Some(&e.command[line.len()..]); }
            if e.exit == 0 && any_ok.is_none() { any_ok = Some(e); }
            if any.is_none() { any = Some(e); }
        }
        any_ok.or(any).map(|e| &e.command[line.len()..])
    }

    /// Fuzzy search, newest first among equal scores, one hit per distinct command.
    pub fn search(&self, query: &str, filter: Filter, cwd: &str, session: u32, limit: usize) -> Vec<Hit> {
        let picked: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                match filter {
                    Filter::All => true,
                    Filter::Folder => e.cwd == cwd,
                    Filter::Session => e.session == session,
                }
            })
            .collect();
        let texts: Vec<String> = picked.iter().map(|&i| self.entries[i].command.clone()).collect();
        let mut runs: BTreeMap<&str, usize> = BTreeMap::new();
        for t in &texts { *runs.entry(t.as_str()).or_insert(0) += 1; }
        fuzzy_search_history(&texts, query, limit)
            .into_iter()
            .map(|m| {
                let entry = picked[m.hist_index];
                let n = runs.get(m.text.as_str()).copied().unwrap_or(1);
                Hit { m, entry, runs: n }
            })
            .collect()
    }

    /// The `n` most used commands (by their first word), most used first.
    pub fn stats(&self, n: usize) -> Vec<Stat> {
        let mut by: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for e in &self.entries {
            let head = e.command.split_whitespace().next().unwrap_or("");
            let s = by.entry(head).or_insert((0, 0));
            s.0 += 1;
            if e.exit != 0 { s.1 += 1; }
        }
        let mut out: Vec<Stat> = by.into_iter().map(|(c, (runs, failed))| Stat { command: String::from(c), runs, failed }).collect();
        out.sort_by(|a, b| b.runs.cmp(&a.runs).then_with(|| a.command.cmp(&b.command)));
        out.truncate(n);
        out
    }

    /// Total number of recorded commands that exited non-zero.
    pub fn total_failed(&self) -> usize {
        self.entries.iter().filter(|e| e.exit != 0).count()
    }

    /// Rounded overall failure percentage (`0..=100`).
    pub fn failure_rate_pct(&self) -> u8 {
        let total = self.entries.len();
        if total == 0 {
            return 0;
        }
        let failed = self.total_failed();
        (((failed * 100) + total / 2) / total).min(100) as u8
    }

    /// Directories ranked by frecency (frequency × recency) learned from history `cwd`s.
    pub fn frecency_dirs(&self, now_ms: u64) -> Vec<DirScore> {
        let len = self.entries.len().max(1);
        let mut by: BTreeMap<&str, (u64, usize, u64)> = BTreeMap::new();
        for (idx, e) in self.entries.iter().enumerate() {
            let cwd = e.cwd.trim_matches('/');
            if cwd.is_empty() {
                continue;
            }
            let weight: u64 = if now_ms > 0 && e.started_ms > 0 {
                let age = now_ms.saturating_sub(e.started_ms);
                if age < 3_600_000 {
                    400
                } else if age < 86_400_000 {
                    200
                } else if age < 604_800_000 {
                    100
                } else {
                    50
                }
            } else {
                // Fallback when wall clock is unavailable: newer entries carry higher weight.
                100 + ((idx as u64) * 300) / (len as u64)
            };
            let slot = by.entry(cwd).or_insert((0, 0, 0));
            slot.0 = slot.0.saturating_add(weight);
            slot.1 += 1;
            if e.started_ms > slot.2 {
                slot.2 = e.started_ms;
            }
        }
        let mut out: Vec<DirScore> = by
            .into_iter()
            .map(|(p, (score, visits, last_ms))| DirScore {
                path: String::from(p),
                score,
                visits,
                last_ms,
            })
            .collect();
        out.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.last_ms.cmp(&a.last_ms))
                .then_with(|| a.path.cmp(&b.path))
        });
        out
    }

    /// Ranked directory candidates matching `query` terms in order (case-insensitive) for `z`.
    /// Prefers basename matches and ranks `current_cwd` behind other matches.
    pub fn jump_candidates(&self, query: &[&str], current_cwd: &str, now_ms: u64) -> Vec<DirScore> {
        let cur = current_cwd.trim_matches('/');
        let terms: Vec<String> = query
            .iter()
            .map(|q| q.to_lowercase())
            .filter(|q| !q.is_empty())
            .collect();
        let mut scored: Vec<(bool, u64, DirScore)> = Vec::new();
        for d in self.frecency_dirs(now_ms) {
            let lower = d.path.to_lowercase();
            let mut pos = 0usize;
            let mut ok = true;
            for t in &terms {
                if let Some(found) = lower[pos..].find(t.as_str()) {
                    pos += found + t.len();
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                continue;
            }
            let mut bonus = 0u64;
            if let Some(last) = terms.last() {
                let base = lower.rsplit('/').next().unwrap_or(lower.as_str());
                if base == last.as_str() {
                    bonus = 500;
                } else if base.starts_with(last.as_str()) {
                    bonus = 200;
                } else if base.contains(last.as_str()) {
                    bonus = 100;
                }
            }
            let is_cur = d.path == cur;
            let rank = d.score.saturating_add(bonus);
            scored.push((is_cur, rank, d));
        }
        scored.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.last_ms.cmp(&a.2.last_ms))
                .then_with(|| a.2.path.cmp(&b.2.path))
        });
        scored.into_iter().map(|(_, _, d)| d).collect()
    }

    /// Best frecency folder jump target for `z <query...>`.
    pub fn jump(&self, query: &[&str], current_cwd: &str, now_ms: u64) -> Option<String> {
        self.jump_candidates(query, current_cwd, now_ms)
            .into_iter()
            .next()
            .map(|d| d.path)
    }
}

/// Formats `history stats` (top commands + per-command and overall failure rates).
pub fn format_stats(history: &History, top: usize, color: bool) -> String {
    let total = history.len();
    let failed = history.total_failed();
    let rate = history.failure_rate_pct();
    let mut out = if color {
        format!(
            "\x1b[1m{} commands\x1b[0m in history (spindle.history) · {} failed ({}%)\n",
            total, failed, rate
        )
    } else {
        format!(
            "{} commands in history (spindle.history) · {} failed ({}%)\n",
            total, failed, rate
        )
    };
    for s in history.stats(top) {
        let fail = if s.failed > 0 {
            if color {
                format!(
                    "  \x1b[38;2;244;63;94m{} failed ({}%)\x1b[0m",
                    s.failed,
                    s.failure_rate_pct()
                )
            } else {
                format!("  {} failed ({}%)", s.failed, s.failure_rate_pct())
            }
        } else {
            String::new()
        };
        out.push_str(&format!("{:6}  {}{}\n", s.runs, s.command, fail));
    }
    out
}

/// `1.2s`, `3m 04s`, `2h 05m`, or `85ms`.
pub fn human_duration(ms: u64) -> String {
    if ms < 1000 { return format!("{}ms", ms); }
    if ms < 60_000 { return format!("{}.{}s", ms / 1000, (ms % 1000) / 100); }
    let s = ms / 1000;
    if s < 3600 { return format!("{}m {:02}s", s / 60, s % 60); }
    format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
}

/// How long ago, from two civil times in ms: `now`, `5m`, `3h`, `2d`, `6w`. Unknown
/// times (0) give `?`.
pub fn human_age(started_ms: u64, now_ms: u64) -> String {
    if started_ms == 0 || now_ms == 0 { return String::from("?"); }
    let s = now_ms.saturating_sub(started_ms) / 1000;
    match s {
        0..=59 => String::from("now"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        86_400..=1_209_599 => format!("{}d", s / 86_400),
        _ => format!("{}w", s / 604_800),
    }
}

fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' { out.push(c); continue; }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

/// One record line, newline included.
pub fn encode(e: &Entry) -> String {
    let mut out = format!("{}\t{}\t{}\t{}\t", e.started_ms, e.duration_ms, e.exit, e.session);
    escape(&e.cwd, &mut out);
    out.push('\t');
    escape(&e.command, &mut out);
    out.push('\n');
    out
}

fn decode(line: &str) -> Option<Entry> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let mut f = line.splitn(6, '\t');
    let started_ms = f.next()?.parse().ok()?;
    let duration_ms = f.next()?.parse().ok()?;
    let exit = f.next()?.parse().ok()?;
    let session = f.next()?.parse().ok()?;
    let cwd = unescape(f.next()?);
    let command = unescape(f.next()?);
    if command.is_empty() { return None; }
    Some(Entry { command, cwd, exit, duration_ms, started_ms, session })
}

/// The Ctrl+R drawer below the prompt (`(ansi, rows_used)`): a header with the query and
/// the filter, then one hit a line with its exit mark, duration and age on the right.
#[allow(clippy::too_many_arguments)]
pub fn format_search(
    query: &str,
    filter: Filter,
    hits: &[Hit],
    history: &History,
    selected: usize,
    cols: usize,
    max_rows: usize,
    now_ms: u64,
    color: bool,
) -> (String, usize) {
    use crate::width::{str_width, truncate};
    let inner = cols.saturating_sub(4).max(16);
    let list_rows = max_rows.saturating_sub(2).clamp(1, 8);
    let shown = hits.len().min(list_rows);
    let mut out = String::new();
    let header = truncate(&format!("history: {}_  [{}]  {} matches · Ctrl+R filter", query, filter.label(), hits.len()), inner);
    out.push_str("\r\n");
    if color {
        out.push_str(&format!("\x1b[38;2;244;63;94m╭─ \x1b[1;38;2;236;239;244m{}\x1b[0m\x1b[K", header));
    } else {
        out.push_str(&format!("╭─ {}\x1b[K", header));
    }
    if hits.is_empty() {
        out.push_str(if color { "\r\n\x1b[38;2;100;116;139m│  (no history matches)\x1b[0m\x1b[K" } else { "\r\n│  (no history matches)\x1b[K" });
        return (out, 2);
    }
    // Keep the selection in view.
    let first = selected.saturating_sub(shown.saturating_sub(1));
    for (idx, h) in hits.iter().enumerate().skip(first).take(shown) {
        let sel = idx == selected;
        let e = &history.entries()[h.entry];
        let ok = e.exit == 0;
        let meta = if h.runs > 1 {
            format!("{}× {} {}", h.runs, human_duration(e.duration_ms), human_age(e.started_ms, now_ms))
        } else {
            format!("{} {}", human_duration(e.duration_ms), human_age(e.started_ms, now_ms))
        };
        let meta_w = str_width(&meta) + 1;
        let room = inner.saturating_sub(6 + meta_w);
        let text = truncate(&h.m.text, room);
        let pad = room.saturating_sub(str_width(&text));
        out.push_str("\r\n");
        if !color {
            out.push_str(&format!("│ {} {} {}{} {}\x1b[K", if sel { ">" } else { " " }, if ok { " " } else { "!" }, text, " ".repeat(pad), meta));
            continue;
        }
        let base = if sel { "\x1b[48;2;36;40;59m\x1b[38;2;236;239;244m" } else { "\x1b[38;2;203;213;225m" };
        out.push_str(if sel { "\x1b[38;2;244;63;94m│ \x1b[48;2;36;40;59m▶" } else { "\x1b[38;2;100;116;139m│  " });
        out.push_str(if ok { "\x1b[38;2;16;185;129m ● " } else { "\x1b[38;2;244;63;94m ● " });
        for (ci, ch) in text.chars().enumerate() {
            if h.m.match_positions.contains(&ci) {
                out.push_str("\x1b[1;38;2;34;211;238m");
                out.push(ch);
                out.push_str("\x1b[22m");
            } else {
                out.push_str(base);
                out.push(ch);
            }
        }
        out.push_str(base);
        out.push_str(&" ".repeat(pad));
        out.push_str(&format!(" \x1b[38;2;100;116;139m{}\x1b[0m\x1b[K", meta));
    }
    (out, shown + 1)
}
