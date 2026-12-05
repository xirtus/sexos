// SPDX-License-Identifier: GPL-3.0-only
//! OSC 8 Hyperlinks (safe scheme filtering & cell-span hit-testing) and
//! OSC 133 Semantic Shell Integration (`A`/`B`/`C`/`D;exit_code` prompt
//! navigation and exit-code gutter badges).
//!
//! Designed for `#![no_std]` + `alloc` with zero-panic parsing of malformed
//! OSC sequences.

use alloc::string::String;
use alloc::vec::Vec;

/// Maximum URI byte length accepted for OSC 8 hyperlinks.
pub const MAX_HYPERLINK_URI_LEN: usize = 4096;
/// Default maximum number of hyperlink records retained.
pub const DEFAULT_MAX_LINKS: usize = 1024;
/// Default maximum number of OSC 133 command blocks retained.
pub const DEFAULT_MAX_BLOCKS: usize = 2048;

/// Error returned when parsing or validating OSC 8 / OSC 133 sequences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OscError {
    /// Sequence framing or syntax is invalid.
    MalformedOsc,
    /// URI scheme is disallowed (only `http://`, `https://`, and `file://` are permitted).
    UnsafeScheme,
    /// URI exceeds [`MAX_HYPERLINK_URI_LEN`] or contains invalid UTF-8 / control characters.
    InvalidUri,
    /// Unknown OSC 133 semantic marker.
    UnknownMarker,
}

// ============================================================================
// OSC 8 Hyperlinks
// ============================================================================

/// Returns `true` iff `uri` uses an allowed safe scheme (`http://`, `https://`,
/// or `file://`), contains no ASCII control characters, and fits within
/// [`MAX_HYPERLINK_URI_LEN`].
///
/// Explicitly rejects `javascript:`, `data:`, `vbscript:`, relative paths, etc.
pub fn is_safe_uri(uri: &str) -> bool {
    if uri.is_empty() || uri.len() > MAX_HYPERLINK_URI_LEN {
        return false;
    }
    if uri.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return false;
    }
    let Some(colon) = uri.find("://") else {
        return false;
    };
    let scheme = &uri[..colon];
    let remainder = &uri[colon + 3..];
    if remainder.is_empty() {
        return false;
    }
    scheme.eq_ignore_ascii_case("http")
        || scheme.eq_ignore_ascii_case("https")
        || scheme.eq_ignore_ascii_case("file")
}

/// Parsed OSC 8 open or close action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Osc8Action {
    /// Opens a hyperlink with a validated safe URI and optional `id=` grouping key.
    Open { uri: String, id: Option<String> },
    /// Closes the active hyperlink (`ESC]8;;ST`).
    Close,
}

/// Parses an OSC 8 sequence (`ESC]8;params;uriST`, BEL-terminated, or unframed `params;uri`).
pub fn parse_osc8(raw: &[u8]) -> Result<Osc8Action, OscError> {
    let body = strip_osc_framing(raw, b"8")?;
    let sep = body.iter().position(|&b| b == b';').ok_or(OscError::MalformedOsc)?;
    let params = &body[..sep];
    let uri_bytes = &body[sep + 1..];

    if uri_bytes.is_empty() {
        return Ok(Osc8Action::Close);
    }

    let uri = core::str::from_utf8(uri_bytes).map_err(|_| OscError::InvalidUri)?;
    if uri.len() > MAX_HYPERLINK_URI_LEN || uri.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(OscError::InvalidUri);
    }
    if !is_safe_uri(uri) {
        return Err(OscError::UnsafeScheme);
    }

    let mut id: Option<String> = None;
    if !params.is_empty() {
        for kv in params.split(|&b| b == b':') {
            if let Some(val) = kv.strip_prefix(b"id=") {
                if !val.is_empty() {
                    if let Ok(s) = core::str::from_utf8(val) {
                        id = Some(String::from(s));
                    }
                }
            }
        }
    }

    Ok(Osc8Action::Open { uri: String::from(uri), id })
}

/// A validated OSC 8 hyperlink stored in [`Osc8HyperlinkStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hyperlink {
    pub link_id: u32,
    pub uri: String,
    pub group_id: Option<String>,
}

/// A horizontal cell span on `row` covering `[start_col, end_col)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HyperlinkSpan {
    pub link_id: u32,
    pub row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

impl HyperlinkSpan {
    /// Returns `true` if `(row, col)` hits this span.
    pub fn contains(&self, row: usize, col: usize) -> bool {
        self.row == row && col >= self.start_col && col < self.end_col
    }
}

/// Tracks open/closed OSC 8 hyperlinks and cell spans for hit-testing.
pub struct Osc8HyperlinkStore {
    active: Option<u32>,
    next_id: u32,
    max_links: usize,
    links: Vec<Hyperlink>,
    spans: Vec<HyperlinkSpan>,
}

impl Default for Osc8HyperlinkStore {
    fn default() -> Self {
        Self::new()
    }
}

impl Osc8HyperlinkStore {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_MAX_LINKS)
    }

    pub fn with_capacity(max_links: usize) -> Self {
        Self {
            active: None,
            next_id: 1,
            max_links: max_links.max(1),
            links: Vec::new(),
            spans: Vec::new(),
        }
    }

    /// Parses and applies an OSC 8 open/close sequence.
    ///
    /// Returns `Ok(Some(link_id))` on open, `Ok(None)` on close, or `Err` if
    /// the URI is rejected (closing any previously active link for safety).
    pub fn feed_osc8(&mut self, raw: &[u8]) -> Result<Option<u32>, OscError> {
        match parse_osc8(raw) {
            Ok(Osc8Action::Close) => {
                self.active = None;
                Ok(None)
            }
            Ok(Osc8Action::Open { uri, id }) => {
                // Reuse an existing link entry if both URI and group_id match.
                if let Some(existing) =
                    self.links.iter().find(|l| l.uri == uri && l.group_id == id)
                {
                    let lid = existing.link_id;
                    self.active = Some(lid);
                    return Ok(Some(lid));
                }
                if self.links.len() >= self.max_links {
                    let removed = self.links.remove(0);
                    self.spans.retain(|s| s.link_id != removed.link_id);
                }
                let lid = self.next_id;
                self.next_id = self.next_id.wrapping_add(1).max(1);
                self.links.push(Hyperlink { link_id: lid, uri, group_id: id });
                self.active = Some(lid);
                Ok(Some(lid))
            }
            Err(e) => {
                self.active = None;
                Err(e)
            }
        }
    }

    /// Currently active hyperlink (if an OSC 8 link is open).
    pub fn active_link(&self) -> Option<&Hyperlink> {
        let lid = self.active?;
        self.links.iter().find(|l| l.link_id == lid)
    }

    /// Records a single printed cell at `(row, col)` under the active hyperlink, if any.
    pub fn record_cell(&mut self, row: usize, col: usize) {
        self.record_span(row, col, col.saturating_add(1));
    }

    /// Records a horizontal cell span `[start_col, end_col)` on `row` under the active hyperlink.
    pub fn record_span(&mut self, row: usize, start_col: usize, end_col: usize) {
        let Some(lid) = self.active else {
            return;
        };
        if end_col <= start_col {
            return;
        }
        // Coalesce with the immediately preceding span on the same row when contiguous.
        if let Some(last) = self.spans.last_mut() {
            if last.link_id == lid && last.row == row && last.end_col == start_col {
                last.end_col = end_col;
                return;
            }
        }
        self.spans.push(HyperlinkSpan { link_id: lid, row, start_col, end_col });
    }

    /// Hit-tests `(row, col)` and returns the covering [`Hyperlink`], if any.
    pub fn hit_test(&self, row: usize, col: usize) -> Option<&Hyperlink> {
        self.hit_test_span(row, col).map(|(_, link)| link)
    }

    /// Hit-tests `(row, col)` and returns both the [`HyperlinkSpan`] and [`Hyperlink`].
    pub fn hit_test_span(&self, row: usize, col: usize) -> Option<(&HyperlinkSpan, &Hyperlink)> {
        let span = self.spans.iter().rev().find(|s| s.contains(row, col))?;
        let link = self.links.iter().find(|l| l.link_id == span.link_id)?;
        Some((span, link))
    }

    /// Returns all spans belonging to `link_id` (or sharing its `id=` group).
    pub fn spans_for_link(&self, link_id: u32) -> Vec<&HyperlinkSpan> {
        let group = self
            .links
            .iter()
            .find(|l| l.link_id == link_id)
            .and_then(|l| l.group_id.as_deref());
        self.spans
            .iter()
            .filter(|s| {
                if s.link_id == link_id {
                    return true;
                }
                if let Some(gid) = group {
                    self.links
                        .iter()
                        .find(|l| l.link_id == s.link_id)
                        .and_then(|l| l.group_id.as_deref())
                        == Some(gid)
                } else {
                    false
                }
            })
            .collect()
    }

    /// Drops spans older than `min_row` and unreferenced inactive links.
    pub fn prune_before_row(&mut self, min_row: usize) {
        self.spans.retain(|s| s.row >= min_row);
        let active = self.active;
        let spans = &self.spans;
        self.links
            .retain(|l| Some(l.link_id) == active || spans.iter().any(|s| s.link_id == l.link_id));
    }
}

// ============================================================================
// OSC 133 Semantic Shell Integration
// ============================================================================

/// Semantic shell prompt/command marker carried by OSC 133.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Osc133Marker {
    /// `133;A`: Start of shell prompt.
    PromptStart,
    /// `133;B`: End of prompt / start of user command input.
    CommandStart,
    /// `133;C`: End of command input / start of command output.
    OutputStart,
    /// `133;D[;exit_code]`: Command finished with optional exit status.
    CommandFinished(Option<i32>),
}

/// Parses an OSC 133 sequence (`ESC]133;A...ST`, BEL-terminated, or unframed `A`/`D;0`).
pub fn parse_osc133(raw: &[u8]) -> Result<Osc133Marker, OscError> {
    let body = strip_osc_framing(raw, b"133")?;
    if body.is_empty() {
        return Err(OscError::MalformedOsc);
    }
    let mut parts = body.split(|&b| b == b';');
    let kind = parts.next().ok_or(OscError::MalformedOsc)?;
    match kind {
        b"A" => Ok(Osc133Marker::PromptStart),
        b"B" => Ok(Osc133Marker::CommandStart),
        b"C" => Ok(Osc133Marker::OutputStart),
        b"D" => {
            let exit = parts.next().and_then(|p| {
                if p.is_empty() || p.contains(&b'=') {
                    None
                } else {
                    core::str::from_utf8(p).ok()?.parse::<i32>().ok()
                }
            });
            Ok(Osc133Marker::CommandFinished(exit))
        }
        _ => Err(OscError::UnknownMarker),
    }
}

/// Gutter badge state derived from an OSC 133 [`CommandBlock`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitBadge {
    /// Command is still executing (no `D` marker received yet).
    Running,
    /// Command exited with status `0`.
    Success,
    /// Command exited with a non-zero status code.
    Error(i32),
    /// Command finished (`D`), but the shell did not report an exit code.
    Unknown,
}

/// One prompt/command/output block tracked via OSC 133.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandBlock {
    pub prompt_row: usize,
    pub command_row: Option<usize>,
    pub output_row: Option<usize>,
    pub end_row: Option<usize>,
    pub exit_code: Option<i32>,
    pub finished: bool,
}

impl CommandBlock {
    /// Computes the exit-code gutter badge for this command block.
    pub fn badge(&self) -> ExitBadge {
        if !self.finished {
            ExitBadge::Running
        } else {
            match self.exit_code {
                Some(0) => ExitBadge::Success,
                Some(code) => ExitBadge::Error(code),
                None => ExitBadge::Unknown,
            }
        }
    }
}

/// Tracks OSC 133 prompt/command blocks for `Ctrl+Up`/`Ctrl+Down` prompt
/// navigation and exit-code gutter badges.
pub struct Osc133Tracker {
    blocks: Vec<CommandBlock>,
    max_blocks: usize,
}

impl Default for Osc133Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Osc133Tracker {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_MAX_BLOCKS)
    }

    pub fn with_capacity(max_blocks: usize) -> Self {
        Self { blocks: Vec::new(), max_blocks: max_blocks.max(1) }
    }

    /// Parses and records an OSC 133 sequence occurring at `row`.
    pub fn feed_osc133(&mut self, raw: &[u8], row: usize) -> Result<Osc133Marker, OscError> {
        let marker = parse_osc133(raw)?;
        self.record_marker(marker, row);
        Ok(marker)
    }

    /// Records a parsed [`Osc133Marker`] at `row`.
    pub fn record_marker(&mut self, marker: Osc133Marker, row: usize) {
        match marker {
            Osc133Marker::PromptStart => {
                if self.blocks.len() >= self.max_blocks {
                    self.blocks.remove(0);
                }
                self.blocks.push(CommandBlock {
                    prompt_row: row,
                    command_row: None,
                    output_row: None,
                    end_row: None,
                    exit_code: None,
                    finished: false,
                });
            }
            Osc133Marker::CommandStart => {
                if let Some(last) = self.blocks.last_mut() {
                    last.command_row = Some(row);
                }
            }
            Osc133Marker::OutputStart => {
                if let Some(last) = self.blocks.last_mut() {
                    last.output_row = Some(row);
                }
            }
            Osc133Marker::CommandFinished(code) => {
                if let Some(last) = self.blocks.last_mut() {
                    last.end_row = Some(row);
                    last.exit_code = code;
                    last.finished = true;
                }
            }
        }
    }

    /// All tracked command blocks, oldest first.
    pub fn blocks(&self) -> &[CommandBlock] {
        &self.blocks
    }

    /// `Ctrl+Up`: returns the nearest previous prompt row strictly above `current_row`.
    pub fn jump_previous_prompt(&self, current_row: usize) -> Option<usize> {
        self.blocks
            .iter()
            .rev()
            .map(|b| b.prompt_row)
            .find(|&r| r < current_row)
    }

    /// `Ctrl+Down`: returns the nearest next prompt row strictly below `current_row`.
    pub fn jump_next_prompt(&self, current_row: usize) -> Option<usize> {
        self.blocks
            .iter()
            .map(|b| b.prompt_row)
            .find(|&r| r > current_row)
    }

    /// Returns the exit-code gutter badge for a prompt row (if a block starts at `row`).
    pub fn exit_badge_at(&self, row: usize) -> Option<ExitBadge> {
        self.blocks
            .iter()
            .rev()
            .find(|b| b.prompt_row == row)
            .map(CommandBlock::badge)
    }

    /// Returns `(prompt_row, ExitBadge)` for every tracked block.
    pub fn gutter_badges(&self) -> Vec<(usize, ExitBadge)> {
        self.blocks.iter().map(|b| (b.prompt_row, b.badge())).collect()
    }

    /// Drops command blocks whose prompt row has scrolled off before `min_row`.
    pub fn prune_before_row(&mut self, min_row: usize) {
        self.blocks.retain(|b| b.prompt_row >= min_row);
    }
}

/// Strips optional `ESC]<code>;` prefix and `ESC\` or BEL (`\x07`) terminator.
fn strip_osc_framing<'a>(raw: &'a [u8], expected_code: &[u8]) -> Result<&'a [u8], OscError> {
    if let Some(rest) = raw.strip_prefix(b"\x1b]") {
        let rest = if let Some(r) = rest.strip_suffix(b"\x1b\\") {
            r
        } else if let Some(r) = rest.strip_suffix(b"\x07") {
            r
        } else {
            return Err(OscError::MalformedOsc);
        };
        let rest = rest.strip_prefix(expected_code).ok_or(OscError::MalformedOsc)?;
        rest.strip_prefix(b";").ok_or(OscError::MalformedOsc)
    } else {
        Ok(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc8_open_close_and_scheme_filtering() {
        let mut store = Osc8HyperlinkStore::new();

        // Safe schemes: http, https (mixed case), file
        assert!(is_safe_uri("http://example.com/path"));
        assert!(is_safe_uri("HTTPS://docs.rs/sex-vt"));
        assert!(is_safe_uri("file:///home/user/report.md"));

        // Unsafe schemes rejected
        assert!(!is_safe_uri("javascript:alert(1)"));
        assert!(!is_safe_uri("JAVASCRIPT:void(0)"));
        assert!(!is_safe_uri("data:text/html,<script>"));
        assert!(!is_safe_uri("vbscript:msgbox(1)"));
        assert!(!is_safe_uri("http://"));
        assert!(!is_safe_uri("https://bad\x07url"));

        let id1 = store
            .feed_osc8(b"\x1b]8;id=doc1;https://sexos.dev/docs\x1b\\")
            .unwrap()
            .unwrap();
        store.record_cell(2, 4);
        store.record_cell(2, 5);
        store.record_cell(2, 6);
        store.feed_osc8(b"\x1b]8;;\x1b\\").unwrap();
        assert!(store.active_link().is_none());

        // Hit-testing inside and outside the coalesced span [4, 7)
        let hit = store.hit_test(2, 5).unwrap();
        assert_eq!(hit.link_id, id1);
        assert_eq!(hit.uri, "https://sexos.dev/docs");
        assert_eq!(hit.group_id.as_deref(), Some("doc1"));
        assert!(store.hit_test(2, 3).is_none());
        assert!(store.hit_test(2, 7).is_none());
        assert!(store.hit_test(3, 5).is_none());

        // BEL-terminated javascript: must be rejected and must not leave an active link
        let err = store.feed_osc8(b"\x1b]8;;javascript:alert(1)\x07");
        assert_eq!(err, Err(OscError::UnsafeScheme));
        assert!(store.active_link().is_none());
    }

    #[test]
    fn osc8_group_id_spans_and_pruning() {
        let mut store = Osc8HyperlinkStore::new();
        let id = store
            .feed_osc8(b"\x1b]8;id=wrap42;file:///tmp/log.txt\x07")
            .unwrap()
            .unwrap();
        store.record_span(1, 70, 80);
        store.record_span(2, 0, 10);
        store.feed_osc8(b"\x1b]8;;\x07").unwrap();

        assert_eq!(store.spans_for_link(id).len(), 2);
        assert_eq!(store.hit_test(1, 75).unwrap().uri, "file:///tmp/log.txt");
        assert_eq!(store.hit_test(2, 5).unwrap().uri, "file:///tmp/log.txt");

        store.prune_before_row(2);
        assert!(store.hit_test(1, 75).is_none());
        assert!(store.hit_test(2, 5).is_some());
    }

    #[test]
    fn osc133_prompt_jump_and_exit_code_badges() {
        let mut tracker = Osc133Tracker::new();

        // Command 1 on row 0: succeeds (exit 0)
        tracker.feed_osc133(b"\x1b]133;A\x1b\\", 0).unwrap();
        tracker.feed_osc133(b"\x1b]133;B\x1b\\", 0).unwrap();
        tracker.feed_osc133(b"\x1b]133;C\x1b\\", 1).unwrap();
        assert_eq!(tracker.exit_badge_at(0), Some(ExitBadge::Running));
        tracker.feed_osc133(b"\x1b]133;D;0\x1b\\", 3).unwrap();
        assert_eq!(tracker.exit_badge_at(0), Some(ExitBadge::Success));

        // Command 2 on row 4: fails (exit 127)
        tracker.feed_osc133(b"\x1b]133;A\x07", 4).unwrap();
        tracker.feed_osc133(b"\x1b]133;B\x07", 4).unwrap();
        tracker.feed_osc133(b"\x1b]133;C\x07", 5).unwrap();
        tracker.feed_osc133(b"\x1b]133;D;127;err=127\x07", 6).unwrap();
        assert_eq!(tracker.exit_badge_at(4), Some(ExitBadge::Error(127)));

        // Command 3 on row 10: still running
        tracker.feed_osc133(b"\x1b]133;A\x1b\\", 10).unwrap();
        assert_eq!(tracker.exit_badge_at(10), Some(ExitBadge::Running));

        // Ctrl+Up (previous prompt)
        assert_eq!(tracker.jump_previous_prompt(12), Some(10));
        assert_eq!(tracker.jump_previous_prompt(10), Some(4));
        assert_eq!(tracker.jump_previous_prompt(4), Some(0));
        assert_eq!(tracker.jump_previous_prompt(0), None);

        // Ctrl+Down (next prompt)
        assert_eq!(tracker.jump_next_prompt(0), Some(4));
        assert_eq!(tracker.jump_next_prompt(4), Some(10));
        assert_eq!(tracker.jump_next_prompt(10), None);

        assert_eq!(
            tracker.gutter_badges(),
            alloc::vec![
                (0, ExitBadge::Success),
                (4, ExitBadge::Error(127)),
                (10, ExitBadge::Running),
            ]
        );
    }

    #[test]
    fn osc_malformed_inputs_never_panic() {
        let mut links = Osc8HyperlinkStore::new();
        assert!(links.feed_osc8(b"").is_err());
        assert!(links.feed_osc8(b"\x1b]8;no-terminator").is_err());
        assert!(links.feed_osc8(b"\x1b]9;wrong-code\x07").is_err());

        let mut shell = Osc133Tracker::new();
        assert!(shell.feed_osc133(b"", 0).is_err());
        assert!(shell.feed_osc133(b"\x1b]133;Z\x07", 0).is_err());
        assert!(shell.feed_osc133(b"\x1b]133;A", 0).is_err());
    }
}
