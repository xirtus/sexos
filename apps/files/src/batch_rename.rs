// SPDX-License-Identifier: GPL-3.0-only
//! Loom Batch Rename Engine: template & pattern batch file renamer.
//!
//! Provides:
//! - Composable [`RenameRule`] pipeline (`FindReplace`, `PrefixSuffix`,
//!   `NumberSequence`, `CaseTransform`, `RegexLite`)
//! - Live dry-run preview ([`RenamePlan`]) with collision & name validation
//! - Cycle-safe two-phase execution schedule ([`RenameSchedule`]) using
//!   collision-free temporary names to break swap cycles without overwriting
//! - Atomic execution and undo journal ([`RenameUndoLog`])
//!
//! Pure `no_std` + `alloc` module; host-tested via `rustc --edition 2021 --test`.

#![cfg_attr(not(test), allow(dead_code))]

#[cfg(test)]
extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Maximum filename length in bytes permitted by the validator.
pub const MAX_FILENAME_BYTES: usize = 255;

/// Case transformation mode for [`RenameRule::CaseTransform`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaseMode {
    Lower,
    Upper,
    Title,
    Snake,
    Kebab,
}

/// Which part of a filename [`RenameRule::CaseTransform`] applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaseTarget {
    Stem,
    Extension,
    FullName,
}

/// A single transformation rule in a batch rename pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameRule {
    /// Replace literal occurrences of `find` with `replace`.
    FindReplace {
        find: String,
        replace: String,
        case_sensitive: bool,
        replace_all: bool,
        include_ext: bool,
    },
    /// Add a prefix before the stem and/or a suffix after the stem (or full name).
    PrefixSuffix {
        prefix: String,
        suffix: String,
        include_ext: bool,
    },
    /// Render a template with sequential numbering (`{n}`, `{name}`, `{stem}`, `{ext}`, `{full}`).
    ///
    /// If the template does not contain `{ext}` or an explicit `.`, the original
    /// extension (if any) is preserved automatically.
    NumberSequence {
        template: String,
        start: u64,
        step: u64,
        pad_width: usize,
    },
    /// Transform ASCII case of the stem, extension, or full name.
    CaseTransform {
        mode: CaseMode,
        target: CaseTarget,
    },
    /// Lightweight `no_std` regex find/replace supporting `.`, `*`, `+`, `?`,
    /// `^`, `$`, `[...]`, `[^...]`, `\d`, `\w`, `\s`, `(...)`, and `$0`..`$9`.
    RegexLite {
        pattern: String,
        replacement: String,
        include_ext: bool,
    },
}

/// Reason a generated filename is invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidNameReason {
    Empty,
    ContainsPathSeparator,
    ContainsNul,
    DotOrDotDot,
    TooLong,
}

/// Validation or collision problem discovered during dry-run preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameCollision {
    /// Two or more source files map to the exact same target filename.
    DuplicateTarget {
        target: String,
        source_indices: Vec<usize>,
    },
    /// A source file maps to a sibling name that already exists in the folder
    /// and is not itself being renamed away in this batch.
    OverwritesExisting {
        source_index: usize,
        target: String,
    },
    /// A generated target filename violates filesystem naming rules.
    InvalidName {
        source_index: usize,
        target: String,
        reason: InvalidNameReason,
    },
}

/// Error returned when planning or scheduling a batch rename.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameError {
    InvalidRegex { position: usize, message: &'static str },
    HasCollisions { count: usize },
    NoTempNameAvailable,
}

/// One row in a dry-run [`RenamePlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameEntry {
    pub source: String,
    pub target: String,
    pub changed: bool,
    pub valid: bool,
}

/// Dry-run batch rename plan with live preview and collision diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenamePlan {
    pub entries: Vec<RenameEntry>,
    pub collisions: Vec<RenameCollision>,
    existing_siblings: BTreeSet<String>,
}

/// A single atomic rename step in a [`RenameSchedule`] or [`RenameUndoLog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameOp {
    pub from: String,
    pub to: String,
    /// `true` when `to` is an intermediate temporary name used to break a cycle.
    pub is_temp: bool,
}

/// Cycle-safe two-phase execution schedule.
///
/// Phase 1 (`phase1_temp`) stages cycle-breaking files to temporary names;
/// Phase 2 (`phase2_final`) moves all remaining files and staged temps to their
/// final destinations in topological order. `ops()` yields the complete ordered
/// sequence guaranteeing zero overwrites at every step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameSchedule {
    pub phase1_temp: Vec<RenameOp>,
    pub phase2_final: Vec<RenameOp>,
}

impl RenameSchedule {
    /// Total number of individual rename operations.
    pub fn len(&self) -> usize {
        self.phase1_temp.len() + self.phase2_final.len()
    }

    pub fn is_empty(&self) -> bool {
        self.phase1_temp.is_empty() && self.phase2_final.is_empty()
    }

    /// Number of temporary staging moves required to break swap cycles.
    pub fn temp_move_count(&self) -> usize {
        self.phase1_temp.len()
    }

    /// All operations in safe execution order (phase 1 followed by phase 2).
    pub fn ops(&self) -> Vec<RenameOp> {
        let mut out = Vec::with_capacity(self.len());
        out.extend(self.phase1_temp.iter().cloned());
        out.extend(self.phase2_final.iter().cloned());
        out
    }
}

/// Atomic undo journal recording executed rename operations for a batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameUndoLog {
    pub batch_id: u64,
    pub directory: String,
    pub committed_ops: Vec<RenameOp>,
    pub completed: bool,
}

impl RenameUndoLog {
    pub fn new(batch_id: u64, directory: impl Into<String>) -> Self {
        Self {
            batch_id,
            directory: directory.into(),
            committed_ops: Vec::new(),
            completed: false,
        }
    }

    pub fn record_op(&mut self, op: RenameOp) {
        self.committed_ops.push(op);
    }

    pub fn mark_completed(&mut self) {
        self.completed = true;
    }

    pub fn len(&self) -> usize {
        self.committed_ops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.committed_ops.is_empty()
    }

    /// Returns the exact inverse operations in reverse order.
    ///
    /// Because the forward sequence never overwrote an existing path, reversing
    /// every `(from -> to)` to `(to -> from)` in reverse order is also guaranteed
    /// collision-free and restores all original filenames and contents.
    pub fn rollback_ops(&self) -> Vec<RenameOp> {
        self.committed_ops
            .iter()
            .rev()
            .map(|op| RenameOp {
                from: op.to.clone(),
                to: op.from.clone(),
                is_temp: op.is_temp,
            })
            .collect()
    }

    /// Execute a [`RenameSchedule`] atomically using `rename_fn(from, to)`.
    ///
    /// If any operation returns `Err(e)`, all previously committed operations are
    /// immediately rolled back in reverse order so the directory returns to its
    /// initial state, and `Err((e, partial_log))` is returned.
    pub fn execute_with<F, E>(
        schedule: &RenameSchedule,
        batch_id: u64,
        directory: impl Into<String>,
        mut rename_fn: F,
    ) -> Result<Self, (E, Self)>
    where
        F: FnMut(&str, &str) -> Result<(), E>,
    {
        let mut log = Self::new(batch_id, directory);
        for op in schedule.ops() {
            match rename_fn(&op.from, &op.to) {
                Ok(()) => log.record_op(op),
                Err(err) => {
                    for rev in log.rollback_ops() {
                        let _ = rename_fn(&rev.from, &rev.to);
                    }
                    return Err((err, log));
                }
            }
        }
        log.mark_completed();
        Ok(log)
    }

    /// Undo a completed batch atomically using `rename_fn(from, to)`.
    ///
    /// If any undo step fails mid-way, already-undone steps are re-applied in
    /// reverse so the folder stays consistent.
    pub fn undo_with<F, E>(&self, mut rename_fn: F) -> Result<(), E>
    where
        F: FnMut(&str, &str) -> Result<(), E>,
    {
        let rev_ops = self.rollback_ops();
        let mut done = 0usize;
        for op in &rev_ops {
            match rename_fn(&op.from, &op.to) {
                Ok(()) => done += 1,
                Err(err) => {
                    for redo in rev_ops[..done].iter().rev() {
                        let _ = rename_fn(&redo.to, &redo.from);
                    }
                    return Err(err);
                }
            }
        }
        Ok(())
    }
}

/// Split a filename into `(stem, ext)` where `ext` does NOT include the leading dot.
///
/// Dotfiles like `.gitignore` without a second dot have `(stem=".gitignore", ext="")`.
pub fn split_stem_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(idx) if idx > 0 => (&name[..idx], &name[idx + 1..]),
        _ => (name, ""),
    }
}

/// Rejoin `(stem, ext)` into a filename.
pub fn join_stem_ext(stem: &str, ext: &str) -> String {
    if ext.is_empty() {
        String::from(stem)
    } else {
        format!("{}.{}", stem, ext)
    }
}

fn validate_filename(name: &str) -> Option<InvalidNameReason> {
    if name.is_empty() {
        return Some(InvalidNameReason::Empty);
    }
    if name == "." || name == ".." {
        return Some(InvalidNameReason::DotOrDotDot);
    }
    if name.as_bytes().contains(&b'/') || name.as_bytes().contains(&b'\\') {
        return Some(InvalidNameReason::ContainsPathSeparator);
    }
    if name.as_bytes().contains(&0) {
        return Some(InvalidNameReason::ContainsNul);
    }
    if name.len() > MAX_FILENAME_BYTES {
        return Some(InvalidNameReason::TooLong);
    }
    None
}

fn apply_find_replace(
    input: &str,
    find: &str,
    replace: &str,
    case_sensitive: bool,
    replace_all: bool,
) -> String {
    if find.is_empty() {
        return String::from(input);
    }
    if case_sensitive {
        if replace_all {
            return input.replace(find, replace);
        }
        return input.replacen(find, replace, 1);
    }

    // ASCII case-insensitive search preserving original unmatched bytes.
    let hay = input.as_bytes();
    let needle = find.as_bytes();
    if needle.len() > hay.len() {
        return String::from(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut replaced = false;
    while i < hay.len() {
        if (!replaced || replace_all)
            && i + needle.len() <= hay.len()
            && hay[i..i + needle.len()].eq_ignore_ascii_case(needle)
        {
            out.push_str(replace);
            i += needle.len();
            replaced = true;
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn apply_case(input: &str, mode: CaseMode) -> String {
    match mode {
        CaseMode::Lower => input.to_ascii_lowercase(),
        CaseMode::Upper => input.to_ascii_uppercase(),
        CaseMode::Title => {
            let mut out = String::with_capacity(input.len());
            let mut new_word = true;
            for ch in input.chars() {
                if ch.is_ascii_alphanumeric() {
                    if new_word {
                        out.push(ch.to_ascii_uppercase());
                        new_word = false;
                    } else {
                        out.push(ch.to_ascii_lowercase());
                    }
                } else {
                    out.push(ch);
                    new_word = true;
                }
            }
            out
        }
        CaseMode::Snake | CaseMode::Kebab => {
            let sep = if mode == CaseMode::Snake { '_' } else { '-' };
            let mut out = String::with_capacity(input.len() + 4);
            let mut prev_sep = true;
            let mut prev_lower_or_digit = false;
            for ch in input.chars() {
                if ch == ' ' || ch == '_' || ch == '-' || ch == '.' {
                    if !prev_sep && !out.is_empty() {
                        out.push(sep);
                        prev_sep = true;
                    }
                    prev_lower_or_digit = false;
                } else if ch.is_ascii_uppercase() {
                    if prev_lower_or_digit && !prev_sep {
                        out.push(sep);
                    }
                    out.push(ch.to_ascii_lowercase());
                    prev_sep = false;
                    prev_lower_or_digit = false;
                } else {
                    out.push(ch.to_ascii_lowercase());
                    prev_sep = false;
                    prev_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
                }
            }
            while out.ends_with(sep) {
                out.pop();
            }
            out
        }
    }
}

fn format_number_padded(value: u64, pad_width: usize) -> String {
    let raw = format!("{}", value);
    if raw.len() >= pad_width {
        raw
    } else {
        let mut out = String::with_capacity(pad_width);
        for _ in 0..(pad_width - raw.len()) {
            out.push('0');
        }
        out.push_str(&raw);
        out
    }
}

fn apply_number_sequence(
    current: &str,
    template: &str,
    seq_index: usize,
    start: u64,
    step: u64,
    pad_width: usize,
) -> String {
    let (stem, ext) = split_stem_ext(current);
    let num = start.saturating_add((seq_index as u64).saturating_mul(step));
    let num_str = format_number_padded(num, pad_width);

    let has_ext_token = template.contains("{ext}") || template.contains("{full}");
    let has_explicit_dot = template.contains('.');

    let mut rendered = template.replace("{n}", &num_str);
    rendered = rendered.replace("{num}", &num_str);
    rendered = rendered.replace("{seq}", &num_str);
    rendered = rendered.replace("{stem}", stem);
    rendered = rendered.replace("{name}", stem);
    rendered = rendered.replace("{ext}", ext);
    rendered = rendered.replace("{full}", current);

    if !has_ext_token && !has_explicit_dot && !ext.is_empty() {
        rendered.push('.');
        rendered.push_str(ext);
    }
    rendered
}

/// Apply a single [`RenameRule`] to `current` at 0-based batch index `seq_index`.
pub fn apply_rule(current: &str, rule: &RenameRule, seq_index: usize) -> Result<String, RenameError> {
    match rule {
        RenameRule::FindReplace {
            find,
            replace,
            case_sensitive,
            replace_all,
            include_ext,
        } => {
            if *include_ext {
                Ok(apply_find_replace(current, find, replace, *case_sensitive, *replace_all))
            } else {
                let (stem, ext) = split_stem_ext(current);
                let new_stem = apply_find_replace(stem, find, replace, *case_sensitive, *replace_all);
                Ok(join_stem_ext(&new_stem, ext))
            }
        }
        RenameRule::PrefixSuffix {
            prefix,
            suffix,
            include_ext,
        } => {
            if *include_ext {
                Ok(format!("{}{}{}", prefix, current, suffix))
            } else {
                let (stem, ext) = split_stem_ext(current);
                let new_stem = format!("{}{}{}", prefix, stem, suffix);
                Ok(join_stem_ext(&new_stem, ext))
            }
        }
        RenameRule::NumberSequence {
            template,
            start,
            step,
            pad_width,
        } => Ok(apply_number_sequence(
            current, template, seq_index, *start, *step, *pad_width,
        )),
        RenameRule::CaseTransform { mode, target } => {
            let (stem, ext) = split_stem_ext(current);
            match target {
                CaseTarget::Stem => Ok(join_stem_ext(&apply_case(stem, *mode), ext)),
                CaseTarget::Extension => Ok(join_stem_ext(stem, &apply_case(ext, *mode))),
                CaseTarget::FullName => Ok(apply_case(current, *mode)),
            }
        }
        RenameRule::RegexLite {
            pattern,
            replacement,
            include_ext,
        } => {
            let compiled = RegexLite::compile(pattern)?;
            if *include_ext {
                Ok(compiled.replace_all(current, replacement))
            } else {
                let (stem, ext) = split_stem_ext(current);
                let new_stem = compiled.replace_all(stem, replacement);
                Ok(join_stem_ext(&new_stem, ext))
            }
        }
    }
}

impl RenamePlan {
    /// Compute a live dry-run preview for `sources` given all `existing_siblings`
    /// in the folder and an ordered list of `rules`.
    pub fn preview<S1, S2>(
        sources: &[S1],
        existing_siblings: &[S2],
        rules: &[RenameRule],
    ) -> Result<Self, RenameError>
    where
        S1: AsRef<str>,
        S2: AsRef<str>,
    {
        let mut sibling_set: BTreeSet<String> = existing_siblings
            .iter()
            .map(|s| String::from(s.as_ref()))
            .collect();
        let mut source_set: BTreeSet<String> = BTreeSet::new();
        for s in sources {
            let owned = String::from(s.as_ref());
            sibling_set.insert(owned.clone());
            source_set.insert(owned);
        }

        let mut entries = Vec::with_capacity(sources.len());
        let mut collisions = Vec::new();
        let mut target_to_indices: BTreeMap<String, Vec<usize>> = BTreeMap::new();

        for (idx, src) in sources.iter().enumerate() {
            let src_str = src.as_ref();
            let mut current = String::from(src_str);
            for rule in rules {
                current = apply_rule(&current, rule, idx)?;
            }
            let changed = current != src_str;
            let mut valid = true;
            if let Some(reason) = validate_filename(&current) {
                valid = false;
                collisions.push(RenameCollision::InvalidName {
                    source_index: idx,
                    target: current.clone(),
                    reason,
                });
            }
            target_to_indices.entry(current.clone()).or_default().push(idx);
            entries.push(RenameEntry {
                source: String::from(src_str),
                target: current,
                changed,
                valid,
            });
        }

        // Detect duplicate targets within the batch.
        for (target, indices) in &target_to_indices {
            if indices.len() > 1 {
                for &idx in indices {
                    entries[idx].valid = false;
                }
                collisions.push(RenameCollision::DuplicateTarget {
                    target: target.clone(),
                    source_indices: indices.clone(),
                });
            }
        }

        // Detect overwriting an existing sibling that is NOT being renamed away.
        // A sibling is "renamed away" if it is in `sources` AND its target != its source.
        let moving_away: BTreeSet<String> = entries
            .iter()
            .filter(|e| e.changed)
            .map(|e| e.source.clone())
            .collect();

        for (idx, entry) in entries.iter_mut().enumerate() {
            if !entry.changed {
                continue;
            }
            if sibling_set.contains(&entry.target) && !moving_away.contains(&entry.target) {
                entry.valid = false;
                collisions.push(RenameCollision::OverwritesExisting {
                    source_index: idx,
                    target: entry.target.clone(),
                });
            }
        }

        Ok(RenamePlan {
            entries,
            collisions,
            existing_siblings: sibling_set,
        })
    }

    pub fn has_collisions(&self) -> bool {
        !self.collisions.is_empty()
    }

    pub fn is_executable(&self) -> bool {
        self.collisions.is_empty()
    }

    pub fn changed_count(&self) -> usize {
        self.entries.iter().filter(|e| e.changed).count()
    }

    /// Human-readable dry-run preview table.
    pub fn format_preview(&self) -> String {
        let mut out = String::new();
        for e in &self.entries {
            let mark = if !e.valid {
                "! "
            } else if e.changed {
                "* "
            } else {
                "  "
            };
            out.push_str(&format!("{}{} -> {}\n", mark, e.source, e.target));
        }
        if !self.collisions.is_empty() {
            out.push_str(&format!("{} collision(s) detected.\n", self.collisions.len()));
        }
        out
    }

    /// Build a cycle-safe two-phase [`RenameSchedule`].
    ///
    /// - Non-cyclic chains (`a -> b, b -> c`) are ordered topologically (`b -> c`, then `a -> b`)
    ///   with zero temporary files.
    /// - Swap cycles (`a -> b, b -> a` or `a -> b -> c -> a`) are broken in Phase 1 by
    ///   staging one cycle member to a collision-free temporary name, then completing the
    ///   remaining moves and finalizing the staged temp in Phase 2.
    pub fn schedule(&self) -> Result<RenameSchedule, RenameError> {
        if !self.collisions.is_empty() {
            return Err(RenameError::HasCollisions {
                count: self.collisions.len(),
            });
        }

        // Map of active pending moves: current_name -> final_target.
        let mut pending: BTreeMap<String, String> = BTreeMap::new();
        let mut reserved: BTreeSet<String> = self.existing_siblings.clone();
        for e in &self.entries {
            reserved.insert(e.source.clone());
            reserved.insert(e.target.clone());
            if e.changed {
                pending.insert(e.source.clone(), e.target.clone());
            }
        }

        if pending.is_empty() {
            return Ok(RenameSchedule {
                phase1_temp: Vec::new(),
                phase2_final: Vec::new(),
            });
        }

        // First, identify all pure cycles so we can stage one member per cycle in Phase 1.
        // Any node whose outgoing path eventually repeats a node is on or feeds into a cycle.
        let mut phase1_temp = Vec::new();
        let mut phase2_final = Vec::new();
        let mut temp_seq: u64 = 0;

        // Detect all disjoint cycles in `pending` and stage one member of each cycle in Phase 1.
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let keys: Vec<String> = pending.keys().cloned().collect();
        for start in keys {
            if visited.contains(&start) || !pending.contains_key(&start) {
                continue;
            }
            let mut path: Vec<String> = Vec::new();
            let mut in_path: BTreeSet<String> = BTreeSet::new();
            let mut cur = start;
            loop {
                if in_path.contains(&cur) {
                    // `cur` is on a cycle; break it by staging `cur` to a temp name in Phase 1.
                    let tmp = alloc_temp_name(&cur, &mut reserved, &mut temp_seq)?;
                    let final_target = pending.remove(&cur).unwrap();
                    phase1_temp.push(RenameOp {
                        from: cur.clone(),
                        to: tmp.clone(),
                        is_temp: true,
                    });
                    // The staged file now sits at `tmp` waiting to move to `final_target` in Phase 2.
                    pending.insert(tmp, final_target);
                    break;
                }
                if visited.contains(&cur) {
                    break;
                }
                visited.insert(cur.clone());
                in_path.insert(cur.clone());
                path.push(cur.clone());
                match pending.get(&cur) {
                    Some(next) if pending.contains_key(next) => {
                        cur = next.clone();
                    }
                    _ => break,
                }
            }
        }

        // Now `pending` is guaranteed acyclic (a DAG of chains). Peel nodes whose target
        // is not currently occupied by another pending source.
        while !pending.is_empty() {
            let ready: Vec<String> = pending
                .iter()
                .filter(|(_, target)| !pending.contains_key(target.as_str()))
                .map(|(src, _)| src.clone())
                .collect();

            if ready.is_empty() {
                // Defensive fallback (should be unreachable after cycle breaking).
                let src = pending.keys().next().unwrap().clone();
                let tmp = alloc_temp_name(&src, &mut reserved, &mut temp_seq)?;
                let target = pending.remove(&src).unwrap();
                phase1_temp.push(RenameOp {
                    from: src,
                    to: tmp.clone(),
                    is_temp: true,
                });
                pending.insert(tmp, target);
                continue;
            }

            for src in ready {
                if let Some(target) = pending.remove(&src) {
                    phase2_final.push(RenameOp {
                        from: src,
                        to: target,
                        is_temp: false,
                    });
                }
            }
        }

        Ok(RenameSchedule {
            phase1_temp,
            phase2_final,
        })
    }
}

fn alloc_temp_name(
    base: &str,
    reserved: &mut BTreeSet<String>,
    seq: &mut u64,
) -> Result<String, RenameError> {
    // Keep temp name short and collision-free within MAX_FILENAME_BYTES.
    let short_base: String = base.chars().take(32).collect();
    for _ in 0..10_000 {
        let candidate = format!(".__loom_tmp_{}_{}", *seq, short_base);
        *seq = seq.saturating_add(1);
        if candidate.len() <= MAX_FILENAME_BYTES && !reserved.contains(&candidate) {
            reserved.insert(candidate.clone());
            return Ok(candidate);
        }
    }
    Err(RenameError::NoTempNameAvailable)
}

// ---------------------------------------------------------------------------
// Lightweight `no_std` Regex Engine (`RegexLite`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum CharMatcher {
    Any,
    Literal(char),
    Digit(bool),
    Word(bool),
    Space(bool),
    Class { negated: bool, items: Vec<ClassItem> },
}

#[derive(Clone, Copy, Debug)]
enum ClassItem {
    Single(char),
    Range(char, char),
}

impl CharMatcher {
    fn matches(&self, ch: char) -> bool {
        match self {
            CharMatcher::Any => ch != '\n',
            CharMatcher::Literal(c) => ch == *c,
            CharMatcher::Digit(neg) => ch.is_ascii_digit() ^ *neg,
            CharMatcher::Word(neg) => (ch.is_ascii_alphanumeric() || ch == '_') ^ *neg,
            CharMatcher::Space(neg) => ch.is_ascii_whitespace() ^ *neg,
            CharMatcher::Class { negated, items } => {
                let hit = items.iter().any(|item| match *item {
                    ClassItem::Single(c) => ch == c,
                    ClassItem::Range(a, b) => ch >= a && ch <= b,
                });
                hit ^ *negated
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Quantifier {
    One,
    ZeroOrMore,
    OneOrMore,
    ZeroOrOne,
}

#[derive(Clone, Debug)]
enum RegexNode {
    AnchorStart,
    AnchorEnd,
    Atom(CharMatcher, Quantifier),
    Group { index: usize, nodes: Vec<RegexNode>, quant: Quantifier },
}

/// Compiled lightweight regular expression.
#[derive(Clone, Debug)]
pub struct RegexLite {
    nodes: Vec<RegexNode>,
    group_count: usize,
}

impl RegexLite {
    pub fn compile(pattern: &str) -> Result<Self, RenameError> {
        let chars: Vec<char> = pattern.chars().collect();
        let mut pos = 0usize;
        let mut group_count = 0usize;
        let nodes = parse_sequence(&chars, &mut pos, &mut group_count, false)?;
        Ok(Self { nodes, group_count })
    }

    /// Replace all non-overlapping matches in `input`, expanding `$0`..`$9` and `$$`.
    pub fn replace_all(&self, input: &str, replacement: &str) -> String {
        let chars: Vec<char> = input.chars().collect();
        let mut out = String::with_capacity(input.len());
        let mut idx = 0usize;

        while idx <= chars.len() {
            if let Some((end, caps)) = self.match_at(&chars, idx) {
                expand_replacement(replacement, &chars, idx, end, &caps, &mut out);
                if end == idx {
                    // Prevent infinite loop on zero-width match.
                    if idx < chars.len() {
                        out.push(chars[idx]);
                    }
                    idx += 1;
                } else {
                    idx = end;
                }
            } else {
                if idx < chars.len() {
                    out.push(chars[idx]);
                }
                idx += 1;
            }
        }
        out
    }

    fn match_at(&self, chars: &[char], start: usize) -> Option<(usize, Vec<Option<(usize, usize)>>)> {
        let mut caps = vec![None; self.group_count];
        let end = match_nodes(&self.nodes, 0, chars, start, &mut caps)?;
        Some((end, caps))
    }
}

fn expand_replacement(
    replacement: &str,
    chars: &[char],
    m_start: usize,
    m_end: usize,
    caps: &[Option<(usize, usize)>],
    out: &mut String,
) {
    let rchars: Vec<char> = replacement.chars().collect();
    let mut i = 0usize;
    while i < rchars.len() {
        if rchars[i] == '$' && i + 1 < rchars.len() {
            let next = rchars[i + 1];
            if next == '$' {
                out.push('$');
                i += 2;
                continue;
            }
            if let Some(d) = next.to_digit(10) {
                let g = d as usize;
                if g == 0 {
                    for &c in &chars[m_start..m_end] {
                        out.push(c);
                    }
                } else if let Some(Some((cs, ce))) = caps.get(g - 1) {
                    for &c in &chars[*cs..*ce] {
                        out.push(c);
                    }
                }
                i += 2;
                continue;
            }
        }
        out.push(rchars[i]);
        i += 1;
    }
}

fn parse_sequence(
    chars: &[char],
    pos: &mut usize,
    group_count: &mut usize,
    in_group: bool,
) -> Result<Vec<RegexNode>, RenameError> {
    let mut nodes = Vec::new();
    while *pos < chars.len() {
        let ch = chars[*pos];
        if ch == ')' {
            if in_group {
                *pos += 1;
                return Ok(nodes);
            }
            return Err(RenameError::InvalidRegex {
                position: *pos,
                message: "unmatched ')'",
            });
        }
        match ch {
            '^' => {
                *pos += 1;
                nodes.push(RegexNode::AnchorStart);
            }
            '$' => {
                *pos += 1;
                nodes.push(RegexNode::AnchorEnd);
            }
            '(' => {
                *pos += 1;
                let idx = *group_count;
                *group_count += 1;
                let inner = parse_sequence(chars, pos, group_count, true)?;
                let quant = parse_quantifier(chars, pos);
                nodes.push(RegexNode::Group {
                    index: idx,
                    nodes: inner,
                    quant,
                });
            }
            '[' => {
                let matcher = parse_char_class(chars, pos)?;
                let quant = parse_quantifier(chars, pos);
                nodes.push(RegexNode::Atom(matcher, quant));
            }
            '.' => {
                *pos += 1;
                let quant = parse_quantifier(chars, pos);
                nodes.push(RegexNode::Atom(CharMatcher::Any, quant));
            }
            '\\' => {
                let matcher = parse_escape(chars, pos)?;
                let quant = parse_quantifier(chars, pos);
                nodes.push(RegexNode::Atom(matcher, quant));
            }
            '*' | '+' | '?' => {
                return Err(RenameError::InvalidRegex {
                    position: *pos,
                    message: "quantifier without preceding atom",
                });
            }
            c => {
                *pos += 1;
                let quant = parse_quantifier(chars, pos);
                nodes.push(RegexNode::Atom(CharMatcher::Literal(c), quant));
            }
        }
    }
    if in_group {
        return Err(RenameError::InvalidRegex {
            position: *pos,
            message: "unclosed '('",
        });
    }
    Ok(nodes)
}

fn parse_quantifier(chars: &[char], pos: &mut usize) -> Quantifier {
    if *pos < chars.len() {
        match chars[*pos] {
            '*' => {
                *pos += 1;
                return Quantifier::ZeroOrMore;
            }
            '+' => {
                *pos += 1;
                return Quantifier::OneOrMore;
            }
            '?' => {
                *pos += 1;
                return Quantifier::ZeroOrOne;
            }
            _ => {}
        }
    }
    Quantifier::One
}

fn parse_escape(chars: &[char], pos: &mut usize) -> Result<CharMatcher, RenameError> {
    let start = *pos;
    *pos += 1; // skip '\'
    if *pos >= chars.len() {
        return Err(RenameError::InvalidRegex {
            position: start,
            message: "trailing backslash",
        });
    }
    let ch = chars[*pos];
    *pos += 1;
    Ok(match ch {
        'd' => CharMatcher::Digit(false),
        'D' => CharMatcher::Digit(true),
        'w' => CharMatcher::Word(false),
        'W' => CharMatcher::Word(true),
        's' => CharMatcher::Space(false),
        'S' => CharMatcher::Space(true),
        other => CharMatcher::Literal(other),
    })
}

fn parse_char_class(chars: &[char], pos: &mut usize) -> Result<CharMatcher, RenameError> {
    let start = *pos;
    *pos += 1; // skip '['
    let mut negated = false;
    if *pos < chars.len() && chars[*pos] == '^' {
        negated = true;
        *pos += 1;
    }
    let mut items = Vec::new();
    while *pos < chars.len() {
        if chars[*pos] == ']' {
            *pos += 1;
            return Ok(CharMatcher::Class { negated, items });
        }
        let first = if chars[*pos] == '\\' && *pos + 1 < chars.len() {
            *pos += 1;
            let c = chars[*pos];
            *pos += 1;
            c
        } else {
            let c = chars[*pos];
            *pos += 1;
            c
        };
        if *pos + 1 < chars.len() && chars[*pos] == '-' && chars[*pos + 1] != ']' {
            *pos += 1; // skip '-'
            let last = chars[*pos];
            *pos += 1;
            items.push(ClassItem::Range(first, last));
        } else {
            items.push(ClassItem::Single(first));
        }
    }
    Err(RenameError::InvalidRegex {
        position: start,
        message: "unclosed '['",
    })
}

fn match_nodes(
    nodes: &[RegexNode],
    ni: usize,
    chars: &[char],
    pos: usize,
    caps: &mut [Option<(usize, usize)>],
) -> Option<usize> {
    if ni >= nodes.len() {
        return Some(pos);
    }
    match &nodes[ni] {
        RegexNode::AnchorStart => {
            if pos == 0 {
                match_nodes(nodes, ni + 1, chars, pos, caps)
            } else {
                None
            }
        }
        RegexNode::AnchorEnd => {
            if pos == chars.len() {
                match_nodes(nodes, ni + 1, chars, pos, caps)
            } else {
                None
            }
        }
        RegexNode::Atom(matcher, quant) => {
            let (min_rep, max_rep) = match quant {
                Quantifier::One => (1usize, 1usize),
                Quantifier::ZeroOrOne => (0, 1),
                Quantifier::ZeroOrMore => (0, chars.len().saturating_sub(pos)),
                Quantifier::OneOrMore => (1, chars.len().saturating_sub(pos)),
            };
            let mut max_matched = 0usize;
            while max_matched < max_rep
                && pos + max_matched < chars.len()
                && matcher.matches(chars[pos + max_matched])
            {
                max_matched += 1;
            }
            if max_matched < min_rep {
                return None;
            }
            // Greedy backtracking from max_matched down to min_rep.
            for count in (min_rep..=max_matched).rev() {
                let saved = caps.to_vec();
                if let Some(end) = match_nodes(nodes, ni + 1, chars, pos + count, caps) {
                    return Some(end);
                }
                caps.copy_from_slice(&saved);
            }
            None
        }
        RegexNode::Group { index, nodes: inner, quant } => {
            match quant {
                Quantifier::One => {
                    let saved = caps.to_vec();
                    if let Some(end_inner) = match_nodes(inner, 0, chars, pos, caps) {
                        caps[*index] = Some((pos, end_inner));
                        if let Some(end) = match_nodes(nodes, ni + 1, chars, end_inner, caps) {
                            return Some(end);
                        }
                    }
                    caps.copy_from_slice(&saved);
                    None
                }
                Quantifier::ZeroOrOne => {
                    let saved = caps.to_vec();
                    if let Some(end_inner) = match_nodes(inner, 0, chars, pos, caps) {
                        caps[*index] = Some((pos, end_inner));
                        if let Some(end) = match_nodes(nodes, ni + 1, chars, end_inner, caps) {
                            return Some(end);
                        }
                    }
                    caps.copy_from_slice(&saved);
                    match_nodes(nodes, ni + 1, chars, pos, caps)
                }
                Quantifier::ZeroOrMore | Quantifier::OneOrMore => {
                    let min_rep = if matches!(quant, Quantifier::OneOrMore) { 1 } else { 0 };
                    // Collect greedy group repetitions (bounded by progress).
                    let mut states: Vec<(usize, Vec<Option<(usize, usize)>>)> = Vec::new();
                    states.push((pos, caps.to_vec()));
                    let mut cur_pos = pos;
                    let mut cur_caps = caps.to_vec();
                    while let Some(next_pos) = match_nodes(inner, 0, chars, cur_pos, &mut cur_caps) {
                        cur_caps[*index] = Some((cur_pos, next_pos));
                        states.push((next_pos, cur_caps.clone()));
                        if next_pos == cur_pos {
                            break;
                        }
                        cur_pos = next_pos;
                    }
                    if states.len() - 1 < min_rep {
                        return None;
                    }
                    for (end_p, st_caps) in states.into_iter().skip(min_rep).rev() {
                        caps.copy_from_slice(&st_caps);
                        if let Some(end) = match_nodes(nodes, ni + 1, chars, end_p, caps) {
                            return Some(end);
                        }
                    }
                    None
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    /// In-memory filesystem simulator that panics/errors if a rename ever
    /// reads a missing source or overwrites an existing target.
    struct MockFs {
        files: BTreeMap<String, String>,
    }

    impl MockFs {
        fn new(names: &[&str]) -> Self {
            let mut files = BTreeMap::new();
            for &n in names {
                files.insert(n.to_string(), format!("content_of_{}", n));
            }
            Self { files }
        }

        fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
            if !self.files.contains_key(from) {
                return Err(format!("missing source: {}", from));
            }
            if self.files.contains_key(to) {
                return Err(format!("overwrite collision: {} -> {}", from, to));
            }
            let content = self.files.remove(from).unwrap();
            self.files.insert(to.to_string(), content);
            Ok(())
        }
    }

    #[test]
    fn template_and_sequence_renaming_preserves_extensions() {
        let sources = ["IMG_001.jpg", "IMG_002.jpg", "IMG_003.png"];
        let rules = [RenameRule::NumberSequence {
            template: "vacation_{n}".into(),
            start: 10,
            step: 5,
            pad_width: 3,
        }];
        let plan = RenamePlan::preview(&sources, &sources, &rules).unwrap();
        assert!(plan.is_executable());
        assert_eq!(plan.changed_count(), 3);
        assert_eq!(plan.entries[0].target, "vacation_010.jpg");
        assert_eq!(plan.entries[1].target, "vacation_015.jpg");
        assert_eq!(plan.entries[2].target, "vacation_020.png");
    }

    #[test]
    fn pipeline_prefix_suffix_find_replace_and_case_transform() {
        let sources = ["Draft Report One.md", "Draft Report Two.md"];
        let rules = [
            RenameRule::FindReplace {
                find: "draft".into(),
                replace: "final".into(),
                case_sensitive: false,
                replace_all: true,
                include_ext: false,
            },
            RenameRule::CaseTransform {
                mode: CaseMode::Snake,
                target: CaseTarget::Stem,
            },
            RenameRule::PrefixSuffix {
                prefix: "2026_".into(),
                suffix: "_v2".into(),
                include_ext: false,
            },
        ];
        let plan = RenamePlan::preview(&sources, &sources, &rules).unwrap();
        assert!(plan.is_executable());
        assert_eq!(plan.entries[0].target, "2026_final_report_one_v2.md");
        assert_eq!(plan.entries[1].target, "2026_final_report_two_v2.md");
    }

    #[test]
    fn regex_lite_capture_groups_and_backreferences() {
        let sources = ["2026-12-02_report.txt", "2026-12-03_notes.txt"];
        let rules = [RenameRule::RegexLite {
            pattern: r"^(\d+)-(\d+)-(\d+)_(\w+)$".into(),
            replacement: "$4_$1$2$3".into(),
            include_ext: false,
        }];
        let plan = RenamePlan::preview(&sources, &sources, &rules).unwrap();
        assert!(plan.is_executable());
        assert_eq!(plan.entries[0].target, "report_20261202.txt");
        assert_eq!(plan.entries[1].target, "notes_20261203.txt");
    }

    #[test]
    fn regex_lite_rejects_malformed_pattern() {
        let sources = ["a.txt"];
        let rules = [RenameRule::RegexLite {
            pattern: "[unclosed".into(),
            replacement: "x".into(),
            include_ext: false,
        }];
        let err = RenamePlan::preview(&sources, &sources, &rules).unwrap_err();
        assert!(matches!(err, RenameError::InvalidRegex { .. }));
    }

    #[test]
    fn collision_detection_duplicate_targets_and_existing_sibling() {
        // Case 1: duplicate targets
        let sources = ["a.txt", "b.txt"];
        let dup_rules = [RenameRule::NumberSequence {
            template: "same.txt".into(),
            start: 1,
            step: 1,
            pad_width: 1,
        }];
        let dup_plan = RenamePlan::preview(&sources, &sources, &dup_rules).unwrap();
        assert!(dup_plan.has_collisions());
        assert!(dup_plan
            .collisions
            .iter()
            .any(|c| matches!(c, RenameCollision::DuplicateTarget { target, source_indices } if target == "same.txt" && source_indices == &[0, 1])));
        assert!(matches!(
            dup_plan.schedule(),
            Err(RenameError::HasCollisions { .. })
        ));

        // Case 2: overwriting an existing sibling not in the rename batch
        let siblings = ["a.txt", "b.txt", "locked.txt"];
        let ow_rules = [RenameRule::FindReplace {
            find: "a".into(),
            replace: "locked".into(),
            case_sensitive: true,
            replace_all: false,
            include_ext: false,
        }];
        let ow_plan = RenamePlan::preview(&["a.txt"], &siblings, &ow_rules).unwrap();
        assert!(ow_plan.has_collisions());
        assert!(ow_plan
            .collisions
            .iter()
            .any(|c| matches!(c, RenameCollision::OverwritesExisting { source_index: 0, target } if target == "locked.txt")));
    }

    #[test]
    fn cycle_safe_two_phase_swap_and_three_cycle_resolution() {
        // 2-cycle: a.txt <-> b.txt, plus 3-cycle: c.txt -> d.txt -> e.txt -> c.txt
        let sources = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"];
        let rules = [RenameRule::RegexLite {
            pattern: "^a$".into(),
            replacement: "__tmp_b".into(),
            include_ext: false,
        },
        RenameRule::RegexLite {
            pattern: "^b$".into(),
            replacement: "a".into(),
            include_ext: false,
        },
        RenameRule::RegexLite {
            pattern: "^__tmp_b$".into(),
            replacement: "b".into(),
            include_ext: false,
        },
        RenameRule::RegexLite {
            pattern: "^c$".into(),
            replacement: "__tmp_d".into(),
            include_ext: false,
        },
        RenameRule::RegexLite {
            pattern: "^d$".into(),
            replacement: "__tmp_e".into(),
            include_ext: false,
        },
        RenameRule::RegexLite {
            pattern: "^e$".into(),
            replacement: "c".into(),
            include_ext: false,
        },
        RenameRule::RegexLite {
            pattern: "^__tmp_d$".into(),
            replacement: "d".into(),
            include_ext: false,
        },
        RenameRule::RegexLite {
            pattern: "^__tmp_e$".into(),
            replacement: "e".into(),
            include_ext: false,
        }];

        let plan = RenamePlan::preview(&sources, &sources, &rules).unwrap();
        assert!(plan.is_executable(), "preview: {}", plan.format_preview());
        let schedule = plan.schedule().unwrap();
        // Two disjoint cycles require exactly 2 temp staging moves in Phase 1.
        assert_eq!(schedule.temp_move_count(), 2);

        let mut fs = MockFs::new(&sources);
        let log = RenameUndoLog::execute_with(&schedule, 42, "/docs", |f, t| fs.rename(f, t))
            .expect("cycle-safe schedule must never collide");
        assert!(log.completed);

        // Verify contents moved to exact swapped destinations.
        assert_eq!(fs.files.get("b.txt").unwrap(), "content_of_a.txt");
        assert_eq!(fs.files.get("a.txt").unwrap(), "content_of_b.txt");
        assert_eq!(fs.files.get("d.txt").unwrap(), "content_of_c.txt");
        assert_eq!(fs.files.get("e.txt").unwrap(), "content_of_d.txt");
        assert_eq!(fs.files.get("c.txt").unwrap(), "content_of_e.txt");

        // Now undo the entire batch atomically and verify every file is restored.
        log.undo_with(|f, t| fs.rename(f, t))
            .expect("undo journal must reverse cycles without collisions");
        for &name in &sources {
            assert_eq!(fs.files.get(name).unwrap(), &format!("content_of_{}", name));
        }
    }

    #[test]
    fn non_cyclic_chain_requires_zero_temp_moves() {
        // file_1.txt -> file_2.txt, file_2.txt -> file_3.txt
        let sources = ["file_1.txt", "file_2.txt"];
        let rules = [RenameRule::NumberSequence {
            template: "file_{n}".into(),
            start: 2,
            step: 1,
            pad_width: 1,
        }];
        let plan = RenamePlan::preview(&sources, &sources, &rules).unwrap();
        assert!(plan.is_executable());
        let schedule = plan.schedule().unwrap();
        assert_eq!(schedule.temp_move_count(), 0);
        assert_eq!(schedule.ops().len(), 2);
        assert_eq!(schedule.ops()[0].from, "file_2.txt");
        assert_eq!(schedule.ops()[0].to, "file_3.txt");
        assert_eq!(schedule.ops()[1].from, "file_1.txt");
        assert_eq!(schedule.ops()[1].to, "file_2.txt");
    }

    #[test]
    fn atomic_rollback_on_mid_batch_failure() {
        let sources = ["a.txt", "b.txt", "c.txt"];
        let rules = [RenameRule::PrefixSuffix {
            prefix: "new_".into(),
            suffix: String::new(),
            include_ext: false,
        }];
        let plan = RenamePlan::preview(&sources, &sources, &rules).unwrap();
        let schedule = plan.schedule().unwrap();
        let mut fs = MockFs::new(&sources);
        let mut step = 0usize;

        let res = RenameUndoLog::execute_with(&schedule, 7, "/work", |f, t| {
            step += 1;
            if step == 3 {
                return Err("disk full".to_string());
            }
            fs.rename(f, t)
        });
        assert!(res.is_err());
        let (err, partial_log) = res.unwrap_err();
        assert_eq!(err, "disk full");
        assert!(!partial_log.completed);
        assert_eq!(partial_log.len(), 2);

        // Because execution rolled back atomically, all original files are intact.
        for &name in &sources {
            assert_eq!(fs.files.get(name).unwrap(), &format!("content_of_{}", name));
        }
        assert_eq!(fs.files.len(), 3);
    }

    #[test]
    fn invalid_name_detection_and_all_case_modes() {
        let sources = ["hello world.TXT"];
        let rules = [
            RenameRule::CaseTransform {
                mode: CaseMode::Kebab,
                target: CaseTarget::Stem,
            },
            RenameRule::CaseTransform {
                mode: CaseMode::Lower,
                target: CaseTarget::Extension,
            },
        ];
        let plan = RenamePlan::preview(&sources, &sources, &rules).unwrap();
        assert!(plan.is_executable());
        assert_eq!(plan.entries[0].target, "hello-world.txt");

        let title_plan = RenamePlan::preview(
            &["my_cool_file.md"],
            &["my_cool_file.md"],
            &[RenameRule::CaseTransform {
                mode: CaseMode::Title,
                target: CaseTarget::Stem,
            }],
        )
        .unwrap();
        assert_eq!(title_plan.entries[0].target, "My_Cool_File.md");

        let bad_plan = RenamePlan::preview(
            &["a.txt", "b.txt"],
            &["a.txt", "b.txt"],
            &[RenameRule::FindReplace {
                find: "a".into(),
                replace: "sub/dir".into(),
                case_sensitive: true,
                replace_all: false,
                include_ext: false,
            }],
        )
        .unwrap();
        assert!(bad_plan.has_collisions());
        assert!(bad_plan.collisions.iter().any(|c| matches!(
            c,
            RenameCollision::InvalidName {
                source_index: 0,
                reason: InvalidNameReason::ContainsPathSeparator,
                ..
            }
        )));
    }
}
