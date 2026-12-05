// SPDX-License-Identifier: GPL-3.0-only
//! Unicode Bidirectional Algorithm (UAX #9) core layout engine.
//!
//! Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` implementation
//! supporting:
//! - Character classification into UAX #9 bidirectional classes (`L`, `R`, `AL`,
//!   `EN`, `AN`, `ES`, `ET`, `CS`, `WS`, `ON`, `LRI`, `RLI`, `FSI`, `PDI`).
//! - Automatic (`BaseDirection::Auto`) and forced (`Ltr` / `Rtl`) paragraph
//!   embedding level detection (P2/P3).
//! - Explicit isolate level resolution (`LRI`, `RLI`, `FSI`, `PDI`, X1–X8).
//! - Isolating run sequence construction (BD13 / X10).
//! - Weak type resolution (W2–W7), paired-bracket & neutral resolution
//!   (N0/BD16, N1, N2), and implicit level assignment (I1, I2).
//! - Visual left-to-right reordering (L1, L2) and RTL paired-bracket mirroring
//!   (`()[]{}<>`, `«»`, `‹›`, L4).

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

/// Maximum explicit embedding/isolate depth permitted by UAX #9.
pub const MAX_BIDI_DEPTH: u8 = 125;

/// Maximum paired-bracket stack depth per UAX #9 BD16.
const MAX_BRACKET_STACK: usize = 63;

/// Core Unicode Bidirectional Algorithm (UAX #9) character classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BidiClass {
    /// Left-to-Right (Latin, Greek, Cyrillic, CJK, etc.).
    L,
    /// Right-to-Left (Hebrew, NKo, etc.).
    R,
    /// Right-to-Left Arabic.
    AL,
    /// European Number (`0-9`, etc.).
    EN,
    /// Arabic Number (`U+0660..=U+0669`, Arabic decimal/thousands separators).
    AN,
    /// European Number Separator (`+`, `-`, `−`).
    ES,
    /// European Number Terminator (`#`, `$`, `%`, currency symbols, `°`, `±`).
    ET,
    /// Common Number Separator (`,`, `.`, `:`, `/`, NBSP).
    CS,
    /// Whitespace (` `, `\t`, etc.).
    WS,
    /// Other Neutral (brackets, punctuation, symbols, emoji).
    ON,
    /// Left-to-Right Isolate (`U+2066`).
    LRI,
    /// Right-to-Left Isolate (`U+2067`).
    RLI,
    /// First Strong Isolate (`U+2068`).
    FSI,
    /// Pop Directional Isolate (`U+2069`).
    PDI,
}

impl BidiClass {
    /// Returns `true` if this class is an isolate initiator (`LRI`, `RLI`, `FSI`).
    #[inline]
    pub const fn is_isolate_initiator(self) -> bool {
        matches!(self, BidiClass::LRI | BidiClass::RLI | BidiClass::FSI)
    }

    /// Returns `true` if this class is a neutral or isolate formatting type (NI).
    #[inline]
    pub const fn is_neutral_or_isolate(self) -> bool {
        matches!(
            self,
            BidiClass::WS
                | BidiClass::ON
                | BidiClass::LRI
                | BidiClass::RLI
                | BidiClass::FSI
                | BidiClass::PDI
        )
    }
}

/// Requested paragraph base direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BaseDirection {
    /// Detect from the first strong directional character (UAX #9 P2/P3), defaulting to LTR.
    #[default]
    Auto,
    /// Force Left-to-Right base embedding level (`0`).
    Ltr,
    /// Force Right-to-Left base embedding level (`1`).
    Rtl,
}

/// A visually-ordered bidirectional run referencing a contiguous byte slice of the input `&str`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BidiRun {
    /// Logical byte range into the original input `&str`.
    pub byte_range: Range<usize>,
    /// Resolved UAX #9 embedding level (even = LTR, odd = RTL).
    pub level: u8,
}

impl BidiRun {
    /// Returns `true` when this run flows Right-to-Left (odd embedding level).
    #[inline]
    pub const fn is_rtl(&self) -> bool {
        (self.level & 1) == 1
    }

    /// Returns the logical UTF-8 slice for this run from `input`.
    #[inline]
    pub fn slice<'a>(&self, input: &'a str) -> &'a str {
        &input[self.byte_range.clone()]
    }

    /// Returns the visual left-to-right characters for this run, reversing
    /// character order and mirroring paired brackets (`()[]{}<>`, etc.) when RTL.
    pub fn visual_chars(&self, input: &str) -> Vec<char> {
        let s = self.slice(input);
        if self.is_rtl() {
            s.chars()
                .rev()
                .map(|ch| mirror_bracket(ch).unwrap_or(ch))
                .collect()
        } else {
            s.chars().collect()
        }
    }
}

/// Classifies a Unicode scalar into its UAX #9 [`BidiClass`].
pub const fn classify_char(ch: char) -> BidiClass {
    let cp = ch as u32;
    match cp {
        // Explicit directional isolates
        0x2066 => BidiClass::LRI,
        0x2067 => BidiClass::RLI,
        0x2068 => BidiClass::FSI,
        0x2069 => BidiClass::PDI,

        // Explicit directional marks
        0x200E => BidiClass::L,
        0x200F => BidiClass::R,
        0x061C => BidiClass::AL,

        // Whitespace & separators
        0x0009 | 0x000A | 0x000B | 0x000C | 0x000D | 0x001C..=0x001F | 0x0020 | 0x0085
        | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x205F | 0x3000 => BidiClass::WS,

        // European Numbers (ASCII digits, Extended Arabic-Indic/Persian digits, superscripts/subscripts)
        0x0030..=0x0039
        | 0x00B2
        | 0x00B3
        | 0x00B9
        | 0x06F0..=0x06F9
        | 0x2070
        | 0x2074..=0x2079
        | 0x2080..=0x2089
        | 0xFF10..=0xFF19 => BidiClass::EN,

        // Arabic-Indic Numbers and Arabic numeric separators
        0x0660..=0x0669 | 0x066B..=0x066C => BidiClass::AN,

        // European Number Separators (+, -, minus sign)
        0x002B | 0x002D | 0x207A | 0x207B | 0x208A | 0x208B | 0x2212 | 0xFF0B | 0xFF0D => {
            BidiClass::ES
        }

        // European Number Terminators (#, $, %, currency, degree, plus-minus)
        0x0023 | 0x0024 | 0x0025 | 0x00A2..=0x00A5 | 0x00B0 | 0x00B1 | 0x066A | 0x2030..=0x2034
        | 0x20A0..=0x20CF | 0xFF03 | 0xFF04 | 0xFF05 => BidiClass::ET,

        // Common Number Separators (,, ., :, /, NBSP, Arabic comma)
        0x002C | 0x002E | 0x002F | 0x003A | 0x00A0 | 0x060C | 0x202F | 0x2044 | 0xFF0C | 0xFF0E
        | 0xFF0F | 0xFF1A => BidiClass::CS,

        // Hebrew and RTL scripts (R)
        0x0590..=0x05FF
        | 0x07C0..=0x085F
        | 0xFB1D..=0xFB4F
        | 0x10800..=0x109FF
        | 0x10A00..=0x10BFF => BidiClass::R,

        // Arabic and Arabic presentation forms (AL)
        0x0600..=0x065F
        | 0x066D..=0x06EF
        | 0x06FA..=0x07BF
        | 0x0860..=0x08FF
        | 0xFB50..=0xFDFF
        | 0xFE70..=0xFEFF
        | 0x1EE00..=0x1EEFF => BidiClass::AL,

        // Latin, Greek, Cyrillic, Armenian, Indic, Thai, Georgian, CJK, Kana, Hangul (L)
        0x0041..=0x005A
        | 0x0061..=0x007A
        | 0x00AA
        | 0x00B5
        | 0x00BA
        | 0x00C0..=0x00D6
        | 0x00D8..=0x00F6
        | 0x00F8..=0x02FF
        | 0x0370..=0x058F
        | 0x0900..=0x1FFF
        | 0x2C00..=0x2DFF
        | 0x3040..=0x30FF
        | 0x3100..=0x312F
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7AF
        | 0xF900..=0xFAFF
        | 0xFF21..=0xFF3A
        | 0xFF41..=0xFF5A
        | 0xFF66..=0xFFDC => BidiClass::L,

        // Everything else: brackets, punctuation, symbols, emoji, etc.
        _ => BidiClass::ON,
    }
}

/// Returns the mirrored counterpart of a paired bracket character for RTL runs (UAX #9 L4).
pub const fn mirror_bracket(ch: char) -> Option<char> {
    match ch {
        '(' => Some(')'),
        ')' => Some('('),
        '[' => Some(']'),
        ']' => Some('['),
        '{' => Some('}'),
        '}' => Some('{'),
        '<' => Some('>'),
        '>' => Some('<'),
        '«' => Some('»'),
        '»' => Some('«'),
        '‹' => Some('›'),
        '›' => Some('‹'),
        _ => None,
    }
}

/// If `ch` is an opening bracket, returns its matching closing bracket.
const fn opening_to_closing(ch: char) -> Option<char> {
    match ch {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '<' => Some('>'),
        '«' => Some('»'),
        '‹' => Some('›'),
        _ => None,
    }
}

/// Returns `true` if `ch` is a recognized closing bracket.
const fn is_closing_bracket(ch: char) -> bool {
    matches!(ch, ')' | ']' | '}' | '>' | '»' | '›')
}

#[derive(Clone, Copy)]
struct CharInfo {
    ch: char,
    byte_start: usize,
    byte_end: usize,
    orig_class: BidiClass,
    class: BidiClass,
    level: u8,
}

#[derive(Clone, Copy)]
struct StatusEntry {
    level: u8,
    is_isolate: bool,
}

/// Computes the paragraph base embedding level (`0` for LTR, `1` for RTL) per P2/P3.
pub fn resolve_base_level(text: &str, base_dir: BaseDirection) -> u8 {
    match base_dir {
        BaseDirection::Ltr => 0,
        BaseDirection::Rtl => 1,
        BaseDirection::Auto => {
            let classes: Vec<BidiClass> = text.chars().map(classify_char).collect();
            first_strong_level(&classes, 0, classes.len())
        }
    }
}

/// Scans `classes[start..end]` skipping over isolate spans (`LRI`/`RLI`/`FSI`..`PDI`)
/// and returns `1` if the first strong character is `R`/`AL`, otherwise `0`.
fn first_strong_level(classes: &[BidiClass], start: usize, end: usize) -> u8 {
    let mut isolate_depth: usize = 0;
    let mut i = start;
    while i < end {
        let cls = classes[i];
        if cls.is_isolate_initiator() {
            isolate_depth += 1;
        } else if cls == BidiClass::PDI {
            if isolate_depth > 0 {
                isolate_depth -= 1;
            } else {
                // Reached the closing PDI of our own FSI scope.
                break;
            }
        } else if isolate_depth == 0 {
            match cls {
                BidiClass::L => return 0,
                BidiClass::R | BidiClass::AL => return 1,
                _ => {}
            }
        }
        i += 1;
    }
    0
}

#[inline]
const fn least_greater_odd(level: u8) -> u8 {
    (level + 1) | 1
}

#[inline]
const fn least_greater_even(level: u8) -> u8 {
    (level + 2) & !1
}

#[inline]
const fn dir_for_level(level: u8) -> BidiClass {
    if (level & 1) == 0 {
        BidiClass::L
    } else {
        BidiClass::R
    }
}

/// Resolves `text` using the UAX #9 Bidirectional Algorithm and returns
/// visually-ordered (left-to-right) [`BidiRun`] slices.
pub fn resolve_bidi_runs(text: &str, base_dir: BaseDirection) -> Vec<BidiRun> {
    if text.is_empty() {
        return Vec::new();
    }

    let mut items: Vec<CharInfo> = text
        .char_indices()
        .map(|(idx, ch)| {
            let cls = classify_char(ch);
            CharInfo {
                ch,
                byte_start: idx,
                byte_end: idx + ch.len_utf8(),
                orig_class: cls,
                class: cls,
                level: 0,
            }
        })
        .collect();

    let classes_snapshot: Vec<BidiClass> = items.iter().map(|it| it.orig_class).collect();
    let base_level = match base_dir {
        BaseDirection::Ltr => 0,
        BaseDirection::Rtl => 1,
        BaseDirection::Auto => first_strong_level(&classes_snapshot, 0, classes_snapshot.len()),
    };

    // X1–X8: Resolve explicit isolate embedding levels.
    let mut stack: Vec<StatusEntry> = Vec::with_capacity(16);
    stack.push(StatusEntry {
        level: base_level,
        is_isolate: false,
    });
    let mut overflow_isolate_count: usize = 0;
    let mut valid_isolate_count: usize = 0;

    // Also record matching (initiator_idx -> pdi_idx) pairs for isolating run sequences.
    let mut isolate_open_stack: Vec<usize> = Vec::new();
    let mut matching_pdi: Vec<Option<usize>> = vec![None; items.len()];
    let mut matching_initiator: Vec<Option<usize>> = vec![None; items.len()];

    for i in 0..items.len() {
        let cls = items[i].orig_class;
        match cls {
            BidiClass::LRI | BidiClass::RLI | BidiClass::FSI => {
                let current_level = stack.last().map_or(base_level, |e| e.level);
                items[i].level = current_level;

                let want_rtl = match cls {
                    BidiClass::LRI => false,
                    BidiClass::RLI => true,
                    BidiClass::FSI => first_strong_level(&classes_snapshot, i + 1, items.len()) == 1,
                    _ => false,
                };
                let next_level = if want_rtl {
                    least_greater_odd(current_level)
                } else {
                    least_greater_even(current_level)
                };

                if next_level <= MAX_BIDI_DEPTH && overflow_isolate_count == 0 {
                    valid_isolate_count += 1;
                    stack.push(StatusEntry {
                        level: next_level,
                        is_isolate: true,
                    });
                    isolate_open_stack.push(i);
                } else {
                    overflow_isolate_count += 1;
                }
            }
            BidiClass::PDI => {
                if overflow_isolate_count > 0 {
                    overflow_isolate_count -= 1;
                } else if valid_isolate_count > 0 {
                    while let Some(top) = stack.pop() {
                        if top.is_isolate {
                            break;
                        }
                    }
                    valid_isolate_count -= 1;
                    if let Some(open_idx) = isolate_open_stack.pop() {
                        matching_pdi[open_idx] = Some(i);
                        matching_initiator[i] = Some(open_idx);
                    }
                }
                let current_level = stack.last().map_or(base_level, |e| e.level);
                items[i].level = current_level;
            }
            _ => {
                let current_level = stack.last().map_or(base_level, |e| e.level);
                items[i].level = current_level;
            }
        }
    }

    // Build level runs (maximal contiguous slices with the same level).
    let mut level_runs: Vec<Range<usize>> = Vec::new();
    let mut run_start = 0;
    for i in 1..items.len() {
        if items[i].level != items[run_start].level {
            level_runs.push(run_start..i);
            run_start = i;
        }
    }
    level_runs.push(run_start..items.len());

    // Map each char index to its level run index.
    let mut char_to_run: Vec<usize> = vec![0; items.len()];
    for (r_idx, range) in level_runs.iter().enumerate() {
        for idx in range.clone() {
            char_to_run[idx] = r_idx;
        }
    }

    // X10 / BD13: Construct isolating run sequences and resolve W2–W7, N0–N2, I1–I2.
    let mut visited_run = vec![false; level_runs.len()];
    for r_idx in 0..level_runs.len() {
        if visited_run[r_idx] {
            continue;
        }
        let first_char = level_runs[r_idx].start;
        // Skip runs that start with a matched PDI; they will be attached to their initiator's sequence.
        if items[first_char].orig_class == BidiClass::PDI && matching_initiator[first_char].is_some()
        {
            continue;
        }

        let mut seq_indices: Vec<usize> = Vec::new();
        let mut cur_run = r_idx;
        loop {
            visited_run[cur_run] = true;
            let range = level_runs[cur_run].clone();
            for idx in range.clone() {
                seq_indices.push(idx);
            }
            let last_char = range.end - 1;
            if items[last_char].orig_class.is_isolate_initiator() {
                if let Some(pdi_idx) = matching_pdi[last_char] {
                    let next_run = char_to_run[pdi_idx];
                    if !visited_run[next_run] {
                        cur_run = next_run;
                        continue;
                    }
                }
            }
            break;
        }

        if seq_indices.is_empty() {
            continue;
        }

        let seq_level = items[seq_indices[0]].level;
        let first_idx = seq_indices[0];
        let last_idx = *seq_indices.last().unwrap();

        let prev_level = if first_idx == 0 {
            base_level
        } else {
            items[first_idx - 1].level
        };
        let next_level = if last_idx + 1 >= items.len()
            || (items[last_idx].orig_class.is_isolate_initiator()
                && matching_pdi[last_idx].is_none())
        {
            base_level
        } else {
            items[last_idx + 1].level
        };

        let sos = dir_for_level(prev_level.max(seq_level));
        let eos = dir_for_level(next_level.max(seq_level));

        resolve_weak_types(&mut items, &seq_indices, sos);
        resolve_paired_brackets(&mut items, &seq_indices, seq_level, sos);
        resolve_neutral_types(&mut items, &seq_indices, seq_level, sos, eos);
        resolve_implicit_levels(&mut items, &seq_indices, seq_level);
    }

    // L1: Reset trailing whitespace and isolate formatting chars to base_level.
    for item in items.iter_mut().rev() {
        if matches!(
            item.orig_class,
            BidiClass::WS | BidiClass::LRI | BidiClass::RLI | BidiClass::FSI | BidiClass::PDI
        ) {
            item.level = base_level;
        } else {
            break;
        }
    }

    // Group consecutive logical characters with identical resolved levels into BidiRuns.
    let mut runs: Vec<BidiRun> = Vec::new();
    let mut cur_start = 0;
    for i in 1..items.len() {
        if items[i].level != items[cur_start].level {
            runs.push(BidiRun {
                byte_range: items[cur_start].byte_start..items[i - 1].byte_end,
                level: items[cur_start].level,
            });
            cur_start = i;
        }
    }
    runs.push(BidiRun {
        byte_range: items[cur_start].byte_start..items[items.len() - 1].byte_end,
        level: items[cur_start].level,
    });

    // L2: Reverse contiguous sequences of runs at levels from max_level down to min_odd_level.
    let max_level = runs.iter().map(|r| r.level).max().unwrap_or(0);
    let min_odd_level = runs
        .iter()
        .map(|r| r.level)
        .filter(|&l| (l & 1) == 1)
        .min();

    if let Some(min_odd) = min_odd_level {
        let mut lvl = max_level;
        while lvl >= min_odd {
            let mut i = 0;
            while i < runs.len() {
                if runs[i].level >= lvl {
                    let start = i;
                    while i < runs.len() && runs[i].level >= lvl {
                        i += 1;
                    }
                    runs[start..i].reverse();
                } else {
                    i += 1;
                }
            }
            if lvl == 0 {
                break;
            }
            lvl -= 1;
        }
    }

    runs
}

/// Convenience helper that resolves `text` into visually-ordered runs and
/// renders the visual left-to-right string (with RTL characters reversed and
/// paired brackets mirrored).
pub fn visual_reorder_text(text: &str, base_dir: BaseDirection) -> String {
    let runs = resolve_bidi_runs(text, base_dir);
    let mut out = String::with_capacity(text.len());
    for run in &runs {
        for ch in run.visual_chars(text) {
            out.push(ch);
        }
    }
    out
}

/// UAX #9 W2–W7: Weak type resolution on an isolating run sequence.
fn resolve_weak_types(items: &mut [CharInfo], seq: &[usize], sos: BidiClass) {
    // W2: Search backward from each EN until the first strong type (L, R, AL, or sos).
    // If AL is found, change EN to AN.
    let mut last_strong = sos;
    for &idx in seq {
        match items[idx].class {
            BidiClass::L | BidiClass::R | BidiClass::AL => {
                last_strong = items[idx].class;
            }
            BidiClass::EN => {
                if last_strong == BidiClass::AL {
                    items[idx].class = BidiClass::AN;
                }
            }
            _ => {}
        }
    }

    // W3: Change all ALs to R.
    for &idx in seq {
        if items[idx].class == BidiClass::AL {
            items[idx].class = BidiClass::R;
        }
    }

    // W4: Single ES between two EN -> EN; single CS between two EN or two AN -> EN/AN.
    for pos in 1..seq.len().saturating_sub(1) {
        let prev = items[seq[pos - 1]].class;
        let curr = items[seq[pos]].class;
        let next = items[seq[pos + 1]].class;
        match curr {
            BidiClass::ES if prev == BidiClass::EN && next == BidiClass::EN => {
                items[seq[pos]].class = BidiClass::EN;
            }
            BidiClass::CS if prev == BidiClass::EN && next == BidiClass::EN => {
                items[seq[pos]].class = BidiClass::EN;
            }
            BidiClass::CS if prev == BidiClass::AN && next == BidiClass::AN => {
                items[seq[pos]].class = BidiClass::AN;
            }
            _ => {}
        }
    }

    // W5: Sequence of ET adjacent to EN changes to all EN.
    let mut pos = 0;
    while pos < seq.len() {
        if items[seq[pos]].class == BidiClass::ET {
            let start = pos;
            while pos < seq.len() && items[seq[pos]].class == BidiClass::ET {
                pos += 1;
            }
            let prev_is_en = start > 0 && items[seq[start - 1]].class == BidiClass::EN;
            let next_is_en = pos < seq.len() && items[seq[pos]].class == BidiClass::EN;
            if prev_is_en || next_is_en {
                for &idx in &seq[start..pos] {
                    items[idx].class = BidiClass::EN;
                }
            }
        } else {
            pos += 1;
        }
    }

    // W6: Remaining ES, ET, CS become ON.
    for &idx in seq {
        if matches!(items[idx].class, BidiClass::ES | BidiClass::ET | BidiClass::CS) {
            items[idx].class = BidiClass::ON;
        }
    }

    // W7: Search backward from each EN until the first strong type (L, R, or sos).
    // If L is found, change EN to L.
    let mut last_strong = sos;
    for &idx in seq {
        match items[idx].class {
            BidiClass::L | BidiClass::R => {
                last_strong = items[idx].class;
            }
            BidiClass::EN => {
                if last_strong == BidiClass::L {
                    items[idx].class = BidiClass::L;
                }
            }
            _ => {}
        }
    }
}

/// Maps strong/number types to their effective neutral-resolution direction (`L` or `R`).
#[inline]
const fn effective_strong_dir(cls: BidiClass) -> Option<BidiClass> {
    match cls {
        BidiClass::L => Some(BidiClass::L),
        BidiClass::R | BidiClass::EN | BidiClass::AN => Some(BidiClass::R),
        _ => None,
    }
}

/// UAX #9 N0 (BD16): Paired-bracket resolution.
fn resolve_paired_brackets(items: &mut [CharInfo], seq: &[usize], seq_level: u8, sos: BidiClass) {
    let mut stack: Vec<(usize, char)> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();

    for (pos, &idx) in seq.iter().enumerate() {
        if items[idx].class != BidiClass::ON {
            continue;
        }
        let ch = items[idx].ch;
        if let Some(expected_close) = opening_to_closing(ch) {
            if stack.len() >= MAX_BRACKET_STACK {
                // Per BD16, stop scanning if the bracket stack overflows.
                break;
            }
            stack.push((pos, expected_close));
        } else if is_closing_bracket(ch) {
            // Search stack from top for matching opening bracket.
            if let Some(found) = stack.iter().rposition(|&(_, close)| close == ch) {
                let (open_pos, _) = stack[found];
                pairs.push((open_pos, pos));
                stack.truncate(found);
            }
        }
    }

    // Sort pairs by opening bracket position ascending per BD16.
    pairs.sort_unstable_by_key(|&(open_pos, _)| open_pos);

    let embed_dir = dir_for_level(seq_level);
    let opposite_dir = if embed_dir == BidiClass::L {
        BidiClass::R
    } else {
        BidiClass::L
    };

    for (open_pos, close_pos) in pairs {
        let mut found_embed = false;
        let mut found_opposite = false;
        for &idx in &seq[(open_pos + 1)..close_pos] {
            if let Some(d) = effective_strong_dir(items[idx].class) {
                if d == embed_dir {
                    found_embed = true;
                    break;
                } else {
                    found_opposite = true;
                }
            }
        }

        let resolved = if found_embed {
            Some(embed_dir)
        } else if found_opposite {
            // Look backward before open_pos for the context strong direction (falling back to sos).
            let mut context_dir = sos;
            for &idx in seq[..open_pos].iter().rev() {
                if let Some(d) = effective_strong_dir(items[idx].class) {
                    context_dir = d;
                    break;
                }
            }
            if context_dir == opposite_dir {
                Some(opposite_dir)
            } else {
                Some(embed_dir)
            }
        } else {
            None
        };

        if let Some(dir) = resolved {
            items[seq[open_pos]].class = dir;
            items[seq[close_pos]].class = dir;
        }
    }
}

/// UAX #9 N1 & N2: Neutral and isolate formatting resolution.
fn resolve_neutral_types(
    items: &mut [CharInfo],
    seq: &[usize],
    seq_level: u8,
    sos: BidiClass,
    eos: BidiClass,
) {
    let embed_dir = dir_for_level(seq_level);
    let mut pos = 0;
    while pos < seq.len() {
        if items[seq[pos]].class.is_neutral_or_isolate() {
            let start = pos;
            while pos < seq.len() && items[seq[pos]].class.is_neutral_or_isolate() {
                pos += 1;
            }
            let leading = if start == 0 {
                sos
            } else {
                effective_strong_dir(items[seq[start - 1]].class).unwrap_or(embed_dir)
            };
            let trailing = if pos >= seq.len() {
                eos
            } else {
                effective_strong_dir(items[seq[pos]].class).unwrap_or(embed_dir)
            };
            // N1 if leading == trailing, else N2 (embed_dir).
            let resolved = if leading == trailing {
                leading
            } else {
                embed_dir
            };
            for &idx in &seq[start..pos] {
                items[idx].class = resolved;
            }
        } else {
            pos += 1;
        }
    }
}

/// UAX #9 I1 & I2: Implicit embedding level resolution.
fn resolve_implicit_levels(items: &mut [CharInfo], seq: &[usize], seq_level: u8) {
    let is_even = (seq_level & 1) == 0;
    for &idx in seq {
        let cls = items[idx].class;
        if is_even {
            match cls {
                BidiClass::R => items[idx].level = seq_level.saturating_add(1),
                BidiClass::AN | BidiClass::EN => items[idx].level = seq_level.saturating_add(2),
                _ => {}
            }
        } else {
            match cls {
                BidiClass::L | BidiClass::EN | BidiClass::AN => {
                    items[idx].level = seq_level.saturating_add(1)
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_arabic_hebrew_latin_digits_punctuation_and_isolates() {
        assert_eq!(classify_char('A'), BidiClass::L);
        assert_eq!(classify_char('z'), BidiClass::L);
        assert_eq!(classify_char('א'), BidiClass::R); // Hebrew Alef
        assert_eq!(classify_char('ש'), BidiClass::R); // Hebrew Shin
        assert_eq!(classify_char('م'), BidiClass::AL); // Arabic Meem
        assert_eq!(classify_char('ع'), BidiClass::AL); // Arabic Ain
        assert_eq!(classify_char('5'), BidiClass::EN);
        assert_eq!(classify_char('\u{0665}'), BidiClass::AN); // Arabic-Indic 5
        assert_eq!(classify_char('+'), BidiClass::ES);
        assert_eq!(classify_char('$'), BidiClass::ET);
        assert_eq!(classify_char(','), BidiClass::CS);
        assert_eq!(classify_char(' '), BidiClass::WS);
        assert_eq!(classify_char('('), BidiClass::ON);
        assert_eq!(classify_char('\u{2066}'), BidiClass::LRI);
        assert_eq!(classify_char('\u{2067}'), BidiClass::RLI);
        assert_eq!(classify_char('\u{2068}'), BidiClass::FSI);
        assert_eq!(classify_char('\u{2069}'), BidiClass::PDI);
    }

    #[test]
    fn mixed_english_and_arabic_visual_reordering_ltr_base() {
        // LTR paragraph: "Hello مرحبا world"
        let text = "Hello مرحبا world";
        assert_eq!(resolve_base_level(text, BaseDirection::Auto), 0);

        let runs = resolve_bidi_runs(text, BaseDirection::Auto);
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].slice(text), "Hello ");
        assert!(!runs[0].is_rtl());
        assert_eq!(runs[1].slice(text), "مرحبا");
        assert!(runs[1].is_rtl());
        assert_eq!(runs[2].slice(text), " world");
        assert!(!runs[2].is_rtl());

        // Visual string reverses only the Arabic run.
        let visual = visual_reorder_text(text, BaseDirection::Auto);
        assert_eq!(visual, "Hello ابحرم world");
    }

    #[test]
    fn mixed_hebrew_and_english_visual_reordering_rtl_base() {
        // RTL paragraph: "שלום Hello עולם"
        let text = "שלום Hello עולם";
        assert_eq!(resolve_base_level(text, BaseDirection::Auto), 1);

        let runs = resolve_bidi_runs(text, BaseDirection::Auto);
        assert_eq!(runs.len(), 3);
        // Visually left-to-right in an RTL paragraph:
        // leftmost is the last RTL word ("עולם"), middle is LTR ("Hello"), rightmost is first RTL word ("שלום").
        assert_eq!(runs[0].slice(text), " עולם");
        assert!(runs[0].is_rtl());
        assert_eq!(runs[1].slice(text), "Hello");
        assert!(!runs[1].is_rtl());
        assert_eq!(runs[2].slice(text), "שלום ");
        assert!(runs[2].is_rtl());

        let visual = visual_reorder_text(text, BaseDirection::Auto);
        assert_eq!(visual, "םלוע Hello םולש");
    }

    #[test]
    fn rtl_paired_bracket_mirroring() {
        // RTL text containing paired brackets: "שלום (עולם) [א] {ב} <ג>"
        let text = "שלום (עולם)";
        let runs = resolve_bidi_runs(text, BaseDirection::Rtl);
        assert_eq!(runs.len(), 1);
        assert!(runs[0].is_rtl());

        // Logical: ש ל ו ם   ( ע ו ל ם )
        // Reversed + mirrored: ( ם ל ו ע )   ם ו ל ש
        let visual = visual_reorder_text(text, BaseDirection::Rtl);
        assert_eq!(visual, "(םלוע) םולש");

        // Verify all four required ASCII bracket pairs mirror cleanly in RTL.
        let brackets = "א(ב)[ג]{ד}<ה>";
        let visual_brackets = visual_reorder_text(brackets, BaseDirection::Rtl);
        assert_eq!(visual_brackets, "<ה>{ד}[ג](ב)א");
    }

    #[test]
    fn numbers_and_weak_types_in_rtl_context() {
        // Arabic text with European digits and currency: "سعر $12.50 ريال"
        let text = "سعر $12.50 ريال";
        let runs = resolve_bidi_runs(text, BaseDirection::Auto);
        // Numbers stay LTR (level 2) inside the RTL paragraph (level 1).
        let num_run = runs.iter().find(|r| r.slice(text).contains("12.50")).unwrap();
        assert!(!num_run.is_rtl());
        assert_eq!(num_run.level, 2);

        let visual = visual_reorder_text(text, BaseDirection::Auto);
        // Digits "12.50" must NOT be reversed to "05.21".
        assert!(visual.contains("12.50"));
    }

    #[test]
    fn explicit_isolates_lri_rli_fsi_pdi() {
        // Isolate an RTL phrase inside LTR using RLI ... PDI, followed by LTR digits.
        let text = "Key: \u{2067}אבג\u{2069} 123";
        let runs = resolve_bidi_runs(text, BaseDirection::Ltr);
        let rtl_run = runs.iter().find(|r| r.slice(text) == "אבג").unwrap();
        assert!(rtl_run.is_rtl());
        assert_eq!(rtl_run.level, 1);

        // Trailing " 123" stays at level 0 (LTR) and appears to the right of the isolate.
        let last_run = runs.last().unwrap();
        assert!(!last_run.is_rtl());
        assert!(last_run.slice(text).contains("123"));

        // FSI auto-detects RTL from Arabic inside the isolate.
        let fsi_text = "A \u{2068}مرحبا\u{2069} B";
        let fsi_runs = resolve_bidi_runs(fsi_text, BaseDirection::Ltr);
        let ar_run = fsi_runs.iter().find(|r| r.slice(fsi_text) == "مرحبا").unwrap();
        assert!(ar_run.is_rtl());
        assert_eq!(ar_run.level, 1);
    }

    #[test]
    fn empty_and_pure_ltr_inputs() {
        assert!(resolve_bidi_runs("", BaseDirection::Auto).is_empty());
        let runs = resolve_bidi_runs("SexOS 2026!", BaseDirection::Auto);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].level, 0);
        assert_eq!(runs[0].slice("SexOS 2026!"), "SexOS 2026!");
    }
}
