// SPDX-License-Identifier: GPL-3.0-only
//! Debounced incremental file-change watcher and `rustc`/`clippy` diagnostic
//! parser for Spindle's build bridge.
//!
//! Designed for `#![no_std]` + `alloc` targets with pure integer arithmetic
//! (soft-float safe):
//! - `BuildWatch`: normalizes paths, filters ignored directories/temp files
//!   (`target/`, `.git/`, `.swp`, `.tmp`, `~`, etc.), and coalesces rapid file
//!   change bursts into a single debounced `RebuildTrigger`.
//! - `parse_rustc_diagnostics`: parses both human-readable multi-line and
//!   `--message-format=short` `rustc`/`clippy` diagnostics into structured
//!   `Diagnostic` records with `Severity`, error/lint code (e.g. `E0308`,
//!   `clippy::needless_return`), `file:line:col` jump locations, and summary
//!   messages.

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Default debounce window in milliseconds for coalescing file-change bursts.
pub const DEFAULT_DEBOUNCE_MS: u64 = 150;

/// Kind of filesystem mutation observed by `BuildWatch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Created,
    Modified,
    Deleted,
    Renamed,
}

/// Coalesced rebuild trigger emitted once the debounce window elapses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebuildTrigger {
    /// Monotonic 1-based trigger sequence number.
    pub sequence: u64,
    /// Timestamp when the trigger was emitted.
    pub triggered_at_ms: u64,
    /// Timestamp of the earliest event in the coalesced burst.
    pub first_event_ms: u64,
    /// Timestamp of the latest event in the coalesced burst.
    pub last_event_ms: u64,
    /// Total raw (non-ignored) events coalesced into this trigger.
    pub coalesced_events: usize,
    /// Deduplicated, sorted list of `(normalized_path, change_kind)`.
    pub changed_files: Vec<(String, ChangeKind)>,
}

/// Debounced incremental file-change watcher with configurable ignore rules.
#[derive(Clone, Debug)]
pub struct BuildWatch {
    debounce_ms: u64,
    ignored_dirs: Vec<String>,
    ignored_suffixes: Vec<String>,
    ignored_exact_names: Vec<String>,
    pending: BTreeMap<String, ChangeKind>,
    first_event_ms: Option<u64>,
    last_event_ms: Option<u64>,
    coalesced_events: usize,
    trigger_count: u64,
}

impl BuildWatch {
    /// Creates a new `BuildWatch` with default ignore rules for `target/`,
    /// `.git/`, and common editor/compiler temporary files.
    pub fn new(debounce_ms: u64) -> Self {
        Self {
            debounce_ms,
            ignored_dirs: alloc::vec![
                String::from("target"),
                String::from(".git"),
                String::from(".hg"),
                String::from(".svn"),
                String::from("node_modules"),
            ],
            ignored_suffixes: alloc::vec![
                String::from(".swp"),
                String::from(".swo"),
                String::from(".swx"),
                String::from(".tmp"),
                String::from(".temp"),
                String::from(".bak"),
                String::from(".orig"),
                String::from("~"),
            ],
            ignored_exact_names: alloc::vec![
                String::from(".DS_Store"),
                String::from("4913"),
            ],
            pending: BTreeMap::new(),
            first_event_ms: None,
            last_event_ms: None,
            coalesced_events: 0,
            trigger_count: 0,
        }
    }

    /// Creates a `BuildWatch` using `DEFAULT_DEBOUNCE_MS`.
    pub fn with_defaults() -> Self {
        Self::new(DEFAULT_DEBOUNCE_MS)
    }

    /// Returns the configured debounce duration in milliseconds.
    pub fn debounce_ms(&self) -> u64 {
        self.debounce_ms
    }

    /// Updates the debounce duration in milliseconds.
    pub fn set_debounce_ms(&mut self, debounce_ms: u64) {
        self.debounce_ms = debounce_ms;
    }

    /// Adds a directory segment to the ignore list (e.g. `"dist"` or `"build/"`).
    pub fn add_ignore_dir(&mut self, dir: &str) {
        let trimmed = dir.trim_matches(|c| c == '/' || c == '\\');
        if !trimmed.is_empty() && !self.ignored_dirs.iter().any(|d| d == trimmed) {
            self.ignored_dirs.push(String::from(trimmed));
        }
    }

    /// Adds a filename suffix to the ignore list (e.g. `".lock"`).
    pub fn add_ignore_suffix(&mut self, suffix: &str) {
        if !suffix.is_empty() && !self.ignored_suffixes.iter().any(|s| s == suffix) {
            self.ignored_suffixes.push(String::from(suffix));
        }
    }

    /// Returns `true` if `path` matches any directory, temp-file, or exact-name
    /// ignore rule.
    pub fn is_ignored(&self, path: &str) -> bool {
        let norm = normalize_path(path);
        if norm.is_empty() {
            return true;
        }

        let mut filename = "";
        for seg in norm.split('/') {
            if seg.is_empty() {
                continue;
            }
            filename = seg;
            if self.ignored_dirs.iter().any(|d| d == seg) {
                return true;
            }
        }

        if filename.is_empty() {
            return true;
        }

        if self.ignored_exact_names.iter().any(|n| n == filename) {
            return true;
        }

        // Emacs autosave `#file#` and lock `.#file` temp files.
        if (filename.starts_with('#') && filename.ends_with('#') && filename.len() >= 2)
            || filename.starts_with(".#")
        {
            return true;
        }

        for suffix in &self.ignored_suffixes {
            if filename.ends_with(suffix.as_str()) {
                return true;
            }
        }

        false
    }

    /// Records a filesystem change event. Returns `false` if the path was
    /// ignored, or `true` if it was accepted into the pending debounce batch.
    pub fn record_change(&mut self, path: &str, kind: ChangeKind, timestamp_ms: u64) -> bool {
        if self.is_ignored(path) {
            return false;
        }
        let norm = normalize_path(path);
        self.pending
            .entry(norm)
            .and_modify(|prev| {
                *prev = merge_change_kind(*prev, kind);
            })
            .or_insert(kind);

        if self.first_event_ms.is_none() {
            self.first_event_ms = Some(timestamp_ms);
        }
        self.last_event_ms = Some(match self.last_event_ms {
            Some(prev) => prev.max(timestamp_ms),
            None => timestamp_ms,
        });
        self.coalesced_events = self.coalesced_events.saturating_add(1);
        true
    }

    /// Returns `true` if at least one non-ignored change is pending.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Returns the number of unique pending paths awaiting debounce expiry.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Returns how many rebuild triggers have been emitted so far.
    pub fn trigger_count(&self) -> u64 {
        self.trigger_count
    }

    /// Checks whether the debounce window has elapsed as of `now_ms`.
    ///
    /// If pending changes exist and `now_ms - last_event_ms >= debounce_ms`,
    /// drains the pending batch and returns a coalesced `RebuildTrigger`.
    pub fn poll_trigger(&mut self, now_ms: u64) -> Option<RebuildTrigger> {
        let last_ms = self.last_event_ms?;
        if self.pending.is_empty() {
            return None;
        }
        if now_ms.saturating_sub(last_ms) < self.debounce_ms {
            return None;
        }
        self.flush_now(now_ms)
    }

    /// Immediately flushes any pending changes into a `RebuildTrigger`.
    pub fn flush_now(&mut self, now_ms: u64) -> Option<RebuildTrigger> {
        if self.pending.is_empty() {
            return None;
        }
        let first_ms = self.first_event_ms.take().unwrap_or(now_ms);
        let last_ms = self.last_event_ms.take().unwrap_or(now_ms);
        let coalesced_events = self.coalesced_events;
        self.coalesced_events = 0;

        let changed_files: Vec<(String, ChangeKind)> =
            core::mem::take(&mut self.pending).into_iter().collect();

        self.trigger_count = self.trigger_count.saturating_add(1);
        Some(RebuildTrigger {
            sequence: self.trigger_count,
            triggered_at_ms: now_ms,
            first_event_ms: first_ms,
            last_event_ms: last_ms,
            coalesced_events,
            changed_files,
        })
    }
}

fn merge_change_kind(prev: ChangeKind, next: ChangeKind) -> ChangeKind {
    match (prev, next) {
        (ChangeKind::Created, ChangeKind::Modified) => ChangeKind::Created,
        (_, other) => other,
    }
}

/// Normalizes a workspace path: converts `\` to `/`, strips leading `./` and
/// `/`, and collapses duplicate slashes.
pub fn normalize_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut prev_slash = false;
    for ch in path.chars() {
        let c = if ch == '\\' { '/' } else { ch };
        if c == '/' {
            if !prev_slash && !out.is_empty() {
                out.push('/');
            }
            prev_slash = true;
        } else {
            out.push(c);
            prev_slash = false;
        }
    }
    while out.starts_with("./") {
        out.drain(..2);
    }
    while out.ends_with('/') {
        out.pop();
    }
    out
}

// ── rustc / clippy diagnostic parser ─────────────────────────────────────────

/// Severity level of a compiler or linter diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Note,
    Help,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Note => "note",
            Severity::Help => "help",
        }
    }
}

/// Source jump location (`file:line:col`, 1-based).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JumpLocation {
    pub file: String,
    pub line: u32,
    pub col: u32,
}

impl JumpLocation {
    /// Formats as `file:line:col` for Spindle jump-to-source links.
    pub fn format_jump(&self) -> String {
        format!("{}:{}:{}", self.file, self.line, self.col)
    }
}

/// Structured diagnostic extracted from `rustc` or `cargo clippy` output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: Option<String>,
    pub message: String,
    pub location: Option<JumpLocation>,
    pub notes: Vec<String>,
}

impl Diagnostic {
    /// Formats a compact single-line summary suitable for Spindle's scrollback.
    pub fn format_compact(&self) -> String {
        let loc = match &self.location {
            Some(l) => format!("{} ", l.format_jump()),
            None => String::new(),
        };
        match &self.code {
            Some(c) => format!("{}{}[{}]: {}", loc, self.severity.label(), c, self.message),
            None => format!("{}{}: {}", loc, self.severity.label(), self.message),
        }
    }
}

/// Aggregate diagnostic counts across a parsed compiler run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiagnosticSummary {
    pub errors: usize,
    pub warnings: usize,
    pub notes: usize,
    pub helps: usize,
}

/// Summarizes diagnostic counts by severity.
pub fn summarize_diagnostics(diags: &[Diagnostic]) -> DiagnosticSummary {
    let mut sum = DiagnosticSummary::default();
    for d in diags {
        match d.severity {
            Severity::Error => sum.errors += 1,
            Severity::Warning => sum.warnings += 1,
            Severity::Note => sum.notes += 1,
            Severity::Help => sum.helps += 1,
        }
    }
    sum
}

/// Parses `rustc` and `clippy` diagnostic output (both human-readable multi-line
/// format and `--message-format=short` single-line format) into structured
/// `Diagnostic` entries.
pub fn parse_rustc_diagnostics(output: &str) -> Vec<Diagnostic> {
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut current: Option<Diagnostic> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');

        // 1. Check for `--message-format=short` line:
        //    `path/to/file.rs:42:13: error[E0308]: mismatched types`
        if let Some(short_diag) = parse_short_diagnostic_line(line) {
            if let Some(prev) = current.take() {
                diagnostics.push(prev);
            }
            diagnostics.push(short_diag);
            continue;
        }

        // 2. Check for top-level diagnostic header at column 0:
        //    `error[E0308]: mismatched types`
        //    `warning: unused variable: `x``
        //    `note: ...`
        //    `help: ...`
        if !line.starts_with(' ') && !line.starts_with('\t') {
            if let Some((sev, code, msg)) = parse_severity_header(line) {
                if let Some(prev) = current.take() {
                    diagnostics.push(prev);
                }
                if !is_cargo_summary_footer(sev, &msg) {
                    current = Some(Diagnostic {
                        severity: sev,
                        code,
                        message: msg,
                        location: None,
                        notes: Vec::new(),
                    });
                }
                continue;
            }
        }

        // 3. Inside an active multi-line diagnostic, attach location and notes.
        if let Some(ref mut diag) = current {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("-->") {
                if diag.location.is_none() {
                    if let Some(loc) = parse_jump_location(rest.trim()) {
                        diag.location = Some(loc);
                    }
                }
            } else if let Some(note_text) = strip_indented_note(trimmed) {
                // Extract lint code (e.g. `clippy::needless_return` or `unused_variables`)
                // from `#[warn(...)]` / `#[deny(...)]` notes when no error code was given.
                if diag.code.is_none() {
                    if let Some(lint) = extract_lint_code(note_text) {
                        diag.code = Some(lint);
                    }
                }
                diag.notes.push(String::from(note_text));
            }
        }
    }

    if let Some(prev) = current.take() {
        diagnostics.push(prev);
    }

    diagnostics
}

fn parse_short_diagnostic_line(line: &str) -> Option<Diagnostic> {
    if line.starts_with(' ') || line.starts_with('\t') {
        return None;
    }
    // Format: `<file>:<line>:<col>: <severity>[<code>]: <message>`
    let marker_idx = line.find(": ")?;
    let loc_part = &line[..marker_idx];
    let rest = &line[marker_idx + 2..];
    let location = parse_jump_location(loc_part)?;
    let (severity, code, message) = parse_severity_header(rest)?;
    Some(Diagnostic {
        severity,
        code,
        message,
        location: Some(location),
        notes: Vec::new(),
    })
}

fn parse_severity_header(line: &str) -> Option<(Severity, Option<String>, String)> {
    let (severity, rest) = if let Some(r) = line.strip_prefix("error") {
        (Severity::Error, r)
    } else if let Some(r) = line.strip_prefix("warning") {
        (Severity::Warning, r)
    } else if let Some(r) = line.strip_prefix("note") {
        (Severity::Note, r)
    } else if let Some(r) = line.strip_prefix("help") {
        (Severity::Help, r)
    } else {
        return None;
    };

    if let Some(after_bracket) = rest.strip_prefix('[') {
        let close = after_bracket.find(']')?;
        let code = &after_bracket[..close];
        let after_code = &after_bracket[close + 1..];
        let msg = after_code.strip_prefix(": ")?.trim();
        if code.is_empty() {
            return None;
        }
        Some((severity, Some(String::from(code)), String::from(msg)))
    } else if let Some(msg) = rest.strip_prefix(": ") {
        Some((severity, None, String::from(msg.trim())))
    } else {
        None
    }
}

fn is_cargo_summary_footer(severity: Severity, msg: &str) -> bool {
    match severity {
        Severity::Error => {
            msg.starts_with("aborting due to ") || msg.starts_with("could not compile ")
        }
        Severity::Warning => {
            msg.contains(" generated ") && (msg.ends_with(" warning") || msg.ends_with(" warnings"))
        }
        _ => false,
    }
}

fn parse_jump_location(spec: &str) -> Option<JumpLocation> {
    // Parse from the right so Windows paths (`C:\foo\bar.rs:10:4`) or paths with
    // colons still split cleanly on the last two `:`.
    let last_colon = spec.rfind(':')?;
    let col_str = &spec[last_colon + 1..];
    let col = parse_u32_decimal(col_str)?;

    let before_col = &spec[..last_colon];
    let prev_colon = before_col.rfind(':')?;
    let line_str = &before_col[prev_colon + 1..];
    let line = parse_u32_decimal(line_str)?;

    let file = before_col[..prev_colon].trim();
    if file.is_empty() {
        return None;
    }

    Some(JumpLocation {
        file: String::from(file),
        line,
        col,
    })
}

fn parse_u32_decimal(s: &str) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut val: u32 = 0;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    Some(val)
}

fn strip_indented_note(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix("= ")?;
    if let Some(n) = rest.strip_prefix("note: ") {
        Some(n.trim())
    } else if let Some(h) = rest.strip_prefix("help: ") {
        Some(h.trim())
    } else {
        None
    }
}

fn extract_lint_code(note: &str) -> Option<String> {
    // Matches `#[warn(clippy::needless_return)]`, `#[deny(dead_code)]`, etc.
    for prefix in ["#[warn(", "#[deny(", "#[forbid("] {
        if let Some(idx) = note.find(prefix) {
            let start = idx + prefix.len();
            let rest = &note[start..];
            if let Some(end) = rest.find(')') {
                let lint = rest[..end].trim();
                if !lint.is_empty() {
                    return Some(String::from(lint));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watcher_ignore_rules_filter_target_git_and_temp_files() {
        let mut watch = BuildWatch::new(100);

        // Default ignored directories
        assert!(watch.is_ignored("target/debug/spindle"));
        assert!(watch.is_ignored("./target/x86_64-sex/release/deps/libfoo.rlib"));
        assert!(watch.is_ignored(".git/HEAD"));
        assert!(watch.is_ignored("apps/spindle/.git/index"));
        assert!(watch.is_ignored("web/node_modules/pkg/index.js"));

        // Default ignored temp/editor files
        assert!(watch.is_ignored("apps/spindle/src/main.rs.swp"));
        assert!(watch.is_ignored("apps/spindle/src/main.rs.tmp"));
        assert!(watch.is_ignored("apps/spindle/src/main.rs~"));
        assert!(watch.is_ignored("apps/spindle/src/#main.rs#"));
        assert!(watch.is_ignored("apps/spindle/src/.#main.rs"));
        assert!(watch.is_ignored("apps/spindle/.DS_Store"));

        // Valid source files are not ignored
        assert!(!watch.is_ignored("apps/spindle/src/main.rs"));
        assert!(!watch.is_ignored("./apps/spindle/Cargo.toml"));
        assert!(!watch.is_ignored("apps\\spindle\\src\\build_watch.rs"));

        // Custom ignore rules
        watch.add_ignore_dir("generated/");
        watch.add_ignore_suffix(".gen.rs");
        assert!(watch.is_ignored("apps/spindle/generated/bindings.rs"));
        assert!(watch.is_ignored("apps/spindle/src/schema.gen.rs"));

        // Ignored changes do not enqueue pending events
        assert!(!watch.record_change("target/debug/spindle", ChangeKind::Modified, 10));
        assert!(!watch.record_change(".git/COMMIT_EDITMSG", ChangeKind::Modified, 20));
        assert!(!watch.has_pending());
    }

    #[test]
    fn watcher_debounce_coalesces_burst_into_single_rebuild_trigger() {
        let mut watch = BuildWatch::new(150);

        // Rapid burst of edits across 3 timestamps, including duplicate path & ignored temp file.
        assert!(watch.record_change("./apps/spindle/src/main.rs", ChangeKind::Modified, 1000));
        assert!(!watch.record_change("apps/spindle/src/main.rs.swp", ChangeKind::Created, 1010));
        assert!(watch.record_change("apps/spindle/src/lib.rs", ChangeKind::Created, 1050));
        assert!(watch.record_change("apps/spindle/src/lib.rs", ChangeKind::Modified, 1090));
        assert!(watch.record_change("apps/spindle/src/main.rs", ChangeKind::Modified, 1120));

        assert_eq!(watch.pending_count(), 2);

        // Still inside debounce window (1120 + 150 = 1270)
        assert!(watch.poll_trigger(1200).is_none());
        assert!(watch.poll_trigger(1269).is_none());

        // Exactly at debounce deadline -> single coalesced trigger
        let trig = watch.poll_trigger(1270).expect("trigger should fire at 1270ms");
        assert_eq!(trig.sequence, 1);
        assert_eq!(trig.triggered_at_ms, 1270);
        assert_eq!(trig.first_event_ms, 1000);
        assert_eq!(trig.last_event_ms, 1120);
        assert_eq!(trig.coalesced_events, 4);
        assert_eq!(
            trig.changed_files,
            alloc::vec![
                (String::from("apps/spindle/src/lib.rs"), ChangeKind::Created),
                (String::from("apps/spindle/src/main.rs"), ChangeKind::Modified),
            ]
        );

        // Subsequent poll without new events yields None
        assert!(!watch.has_pending());
        assert!(watch.poll_trigger(2000).is_none());
        assert_eq!(watch.trigger_count(), 1);
    }

    #[test]
    fn parse_rustc_and_clippy_multiline_diagnostics() {
        let sample = "\
error[E0308]: mismatched types
  --> apps/spindle/src/build_watch.rs:42:13
   |
42 |     let x: u32 = \"hello\";
   |            ---   ^^^^^^^ expected `u32`, found `&str`
   |
   = note: expected type `u32`
   = help: try parsing the string

warning: unneeded `return` statement
  --> apps/spindle/src/workspace_tasks.rs:88:9
   |
88 |         return true;
   |         ^^^^^^^^^^^^
   |
   = note: `#[warn(clippy::needless_return)]` on by default
   = help: remove `return`

note: required by a bound in `check_dag`
  --> apps/spindle/src/workspace_tasks.rs:12:4

warning: `spindle` (bin \"spindle\") generated 1 warning
error: could not compile `spindle` (bin \"spindle\") due to 1 previous error
";

        let diags = parse_rustc_diagnostics(sample);
        assert_eq!(diags.len(), 3);

        // 1. E0308 error
        assert_eq!(diags[0].severity, Severity::Error);
        assert_eq!(diags[0].code.as_deref(), Some("E0308"));
        assert_eq!(diags[0].message, "mismatched types");
        assert_eq!(
            diags[0].location,
            Some(JumpLocation {
                file: String::from("apps/spindle/src/build_watch.rs"),
                line: 42,
                col: 13,
            })
        );
        assert_eq!(diags[0].notes.len(), 2);
        assert_eq!(
            diags[0].format_compact(),
            "apps/spindle/src/build_watch.rs:42:13 error[E0308]: mismatched types"
        );

        // 2. Clippy warning with extracted lint code
        assert_eq!(diags[1].severity, Severity::Warning);
        assert_eq!(diags[1].code.as_deref(), Some("clippy::needless_return"));
        assert_eq!(diags[1].message, "unneeded `return` statement");
        assert_eq!(
            diags[1].location,
            Some(JumpLocation {
                file: String::from("apps/spindle/src/workspace_tasks.rs"),
                line: 88,
                col: 9,
            })
        );

        // 3. Standalone note
        assert_eq!(diags[2].severity, Severity::Note);
        assert_eq!(diags[2].code, None);
        assert_eq!(diags[2].message, "required by a bound in `check_dag`");
        assert_eq!(
            diags[2].location.as_ref().map(|l| l.format_jump()),
            Some(String::from("apps/spindle/src/workspace_tasks.rs:12:4"))
        );

        let summary = summarize_diagnostics(&diags);
        assert_eq!(
            summary,
            DiagnosticSummary {
                errors: 1,
                warnings: 1,
                notes: 1,
                helps: 0,
            }
        );
    }

    #[test]
    fn parse_rustc_short_format_diagnostics() {
        let sample = "\
src/main.rs:15:5: error[E0425]: cannot find value `foo` in this scope
src/lib.rs:3:1: warning[clippy::let_unit_value]: this let-binding has unit value
src/lib.rs:9:2: note: see issue #12345
";
        let diags = parse_rustc_diagnostics(sample);
        assert_eq!(diags.len(), 3);
        assert_eq!(diags[0].severity, Severity::Error);
        assert_eq!(diags[0].code.as_deref(), Some("E0425"));
        assert_eq!(
            diags[0].location.as_ref().map(|l| l.format_jump()),
            Some(String::from("src/main.rs:15:5"))
        );
        assert_eq!(diags[1].severity, Severity::Warning);
        assert_eq!(diags[1].code.as_deref(), Some("clippy::let_unit_value"));
        assert_eq!(diags[2].severity, Severity::Note);
        assert_eq!(diags[2].message, "see issue #12345");
    }

    #[test]
    fn watcher_handles_sequential_bursts_and_forced_flush() {
        let mut watch = BuildWatch::new(50);
        assert!(watch.record_change("src/a.rs", ChangeKind::Modified, 100));
        let t1 = watch.flush_now(110).expect("forced flush emits immediately");
        assert_eq!(t1.sequence, 1);
        assert_eq!(t1.changed_files.len(), 1);

        watch.set_debounce_ms(0);
        assert!(watch.record_change("src/b.rs", ChangeKind::Deleted, 200));
        let t2 = watch.poll_trigger(200).expect("0ms debounce fires immediately");
        assert_eq!(t2.sequence, 2);
        assert_eq!(
            t2.changed_files,
            alloc::vec![(String::from("src/b.rs"), ChangeKind::Deleted)]
        );
    }
}
