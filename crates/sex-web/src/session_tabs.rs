// SPDX-License-Identifier: GPL-3.0-only
//! Browser tab groups, `Ctrl+Shift+T` recently-closed-tab undo stack, and
//! deterministic line-based session save/restore.
//!
//! Designed for `#![no_std]` + `alloc` environments with zero `unsafe` code.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// Unique identifier for a tab within a [`TabSession`].
pub type TabId = u64;

/// Unique identifier for a [`TabGroup`] within a [`TabSession`].
pub type GroupId = u64;

/// Maximum number of recently closed tabs kept in the `Ctrl+Shift+T` undo stack.
pub const MAX_CLOSED: usize = 32;

/// Serialization format header for [`encode_session`] / [`decode_session`].
const SESSION_HEADER: &str = "SEXWEB-SESSION 1";

/// Accent colour assigned to a [`TabGroup`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupColor {
    Blue,
    Red,
    Yellow,
    Green,
    Pink,
    Purple,
    Cyan,
    Orange,
    Grey,
}

impl GroupColor {
    /// Returns the opaque `0xFFRRGGBB` ARGB pixel colour for this group.
    pub const fn argb(self) -> u32 {
        match self {
            GroupColor::Blue => 0xFF60_A5FA,
            GroupColor::Red => 0xFFF8_7171,
            GroupColor::Yellow => 0xFFFB_BF24,
            GroupColor::Green => 0xFF34_D399,
            GroupColor::Pink => 0xFFF4_72B6,
            GroupColor::Purple => 0xFFA7_8BFA,
            GroupColor::Cyan => 0xFF2D_D4BF,
            GroupColor::Orange => 0xFFFB_923C,
            GroupColor::Grey => 0xFF9C_A3AF,
        }
    }

    /// Canonical lowercase token used in serialized session files.
    pub const fn as_str(self) -> &'static str {
        match self {
            GroupColor::Blue => "blue",
            GroupColor::Red => "red",
            GroupColor::Yellow => "yellow",
            GroupColor::Green => "green",
            GroupColor::Pink => "pink",
            GroupColor::Purple => "purple",
            GroupColor::Cyan => "cyan",
            GroupColor::Orange => "orange",
            GroupColor::Grey => "grey",
        }
    }

    /// Parses a colour token produced by [`GroupColor::as_str`].
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "blue" => Some(GroupColor::Blue),
            "red" => Some(GroupColor::Red),
            "yellow" => Some(GroupColor::Yellow),
            "green" => Some(GroupColor::Green),
            "pink" => Some(GroupColor::Pink),
            "purple" => Some(GroupColor::Purple),
            "cyan" => Some(GroupColor::Cyan),
            "orange" => Some(GroupColor::Orange),
            "grey" | "gray" => Some(GroupColor::Grey),
            _ => None,
        }
    }
}

/// A named, coloured, collapsible group of browser tabs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabGroup {
    pub id: GroupId,
    pub name: String,
    pub color: GroupColor,
    pub collapsed: bool,
}

/// An open browser tab tracked by [`TabSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTab {
    pub id: TabId,
    pub url: String,
    pub title: String,
    pub scroll_y: i32,
    pub group_id: Option<GroupId>,
}

/// Snapshot of a closed tab stored in the `Ctrl+Shift+T` undo stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosedTab {
    pub id: TabId,
    pub index: usize,
    pub url: String,
    pub title: String,
    pub scroll_y: i32,
    pub group_id: Option<GroupId>,
}

/// Errors returned by [`TabSession`] mutation operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionTabError {
    TabNotFound(TabId),
    GroupNotFound(GroupId),
}

impl fmt::Display for SessionTabError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionTabError::TabNotFound(id) => write!(f, "tab {id} not found"),
            SessionTabError::GroupNotFound(id) => write!(f, "group {id} not found"),
        }
    }
}

/// Errors returned when decoding a serialized [`TabSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionDecodeError {
    EmptyInput,
    InvalidHeader,
    MalformedLine { line: usize, reason: &'static str },
    InvalidColor { line: usize },
    InvalidNumber { line: usize },
}

impl fmt::Display for SessionDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionDecodeError::EmptyInput => write!(f, "empty session payload"),
            SessionDecodeError::InvalidHeader => write!(f, "invalid session header"),
            SessionDecodeError::MalformedLine { line, reason } => {
                write!(f, "malformed line {line}: {reason}")
            }
            SessionDecodeError::InvalidColor { line } => {
                write!(f, "invalid group colour on line {line}")
            }
            SessionDecodeError::InvalidNumber { line } => {
                write!(f, "invalid integer on line {line}")
            }
        }
    }
}

/// Stateful browser tab session supporting tab groups, a bounded `Ctrl+Shift+T`
/// undo stack ([`MAX_CLOSED`]), and deterministic line-based serialization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabSession {
    tabs: Vec<SessionTab>,
    groups: Vec<TabGroup>,
    closed: VecDeque<ClosedTab>,
    active_tab: Option<TabId>,
    next_tab_id: TabId,
    next_group_id: GroupId,
}

impl Default for TabSession {
    fn default() -> Self {
        Self::new()
    }
}

impl TabSession {
    /// Creates a new empty tab session.
    pub fn new() -> Self {
        Self {
            tabs: Vec::new(),
            groups: Vec::new(),
            closed: VecDeque::new(),
            active_tab: None,
            next_tab_id: 1,
            next_group_id: 1,
        }
    }

    /// Opens a new tab at the end of the strip, makes it active, and returns its [`TabId`].
    pub fn open_tab(&mut self, url: impl Into<String>, title: impl Into<String>) -> TabId {
        let id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.saturating_add(1);
        self.tabs.push(SessionTab {
            id,
            url: url.into(),
            title: title.into(),
            scroll_y: 0,
            group_id: None,
        });
        self.active_tab = Some(id);
        id
    }

    /// Returns all currently open tabs in strip order.
    pub fn tabs(&self) -> &[SessionTab] {
        &self.tabs
    }

    /// Returns a single open tab by [`TabId`].
    pub fn tab(&self, tab_id: TabId) -> Option<&SessionTab> {
        self.tabs.iter().find(|t| t.id == tab_id)
    }

    /// Returns all tab groups.
    pub fn groups(&self) -> &[TabGroup] {
        &self.groups
    }

    /// Returns a single tab group by [`GroupId`].
    pub fn group(&self, group_id: GroupId) -> Option<&TabGroup> {
        self.groups.iter().find(|g| g.id == group_id)
    }

    /// Returns the currently active [`TabId`], if any.
    pub fn active_tab(&self) -> Option<TabId> {
        self.active_tab
    }

    /// Switches the active tab to `tab_id`.
    pub fn set_active(&mut self, tab_id: TabId) -> Result<(), SessionTabError> {
        if !self.tabs.iter().any(|t| t.id == tab_id) {
            return Err(SessionTabError::TabNotFound(tab_id));
        }
        self.active_tab = Some(tab_id);
        Ok(())
    }

    /// Updates the saved vertical scroll offset (`scroll_y`) for an open tab.
    pub fn set_scroll_y(&mut self, tab_id: TabId, scroll_y: i32) -> Result<(), SessionTabError> {
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or(SessionTabError::TabNotFound(tab_id))?;
        tab.scroll_y = scroll_y;
        Ok(())
    }

    /// Updates an open tab's URL and title (e.g. on navigation).
    pub fn navigate_tab(
        &mut self,
        tab_id: TabId,
        url: impl Into<String>,
        title: impl Into<String>,
    ) -> Result<(), SessionTabError> {
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or(SessionTabError::TabNotFound(tab_id))?;
        tab.url = url.into();
        tab.title = title.into();
        tab.scroll_y = 0;
        Ok(())
    }

    /// Creates a new expanded [`TabGroup`] and returns its [`GroupId`].
    pub fn create_group(&mut self, name: impl Into<String>, color: GroupColor) -> GroupId {
        let id = self.next_group_id;
        self.next_group_id = self.next_group_id.saturating_add(1);
        self.groups.push(TabGroup {
            id,
            name: name.into(),
            color,
            collapsed: false,
        });
        id
    }

    /// Assigns `tab_id` to `group_id` (or removes it from any group when `None`).
    pub fn assign_tab(
        &mut self,
        tab_id: TabId,
        group_id: Option<GroupId>,
    ) -> Result<(), SessionTabError> {
        if let Some(gid) = group_id {
            if !self.groups.iter().any(|g| g.id == gid) {
                return Err(SessionTabError::GroupNotFound(gid));
            }
        }
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or(SessionTabError::TabNotFound(tab_id))?;
        tab.group_id = group_id;
        Ok(())
    }

    /// Toggles the collapsed state of `group_id`, returning the new `collapsed` value.
    pub fn toggle_collapse(&mut self, group_id: GroupId) -> Result<bool, SessionTabError> {
        let group = self
            .groups
            .iter_mut()
            .find(|g| g.id == group_id)
            .ok_or(SessionTabError::GroupNotFound(group_id))?;
        group.collapsed = !group.collapsed;
        Ok(group.collapsed)
    }

    /// Renames an existing tab group.
    pub fn rename_group(
        &mut self,
        group_id: GroupId,
        name: impl Into<String>,
    ) -> Result<(), SessionTabError> {
        let group = self
            .groups
            .iter_mut()
            .find(|g| g.id == group_id)
            .ok_or(SessionTabError::GroupNotFound(group_id))?;
        group.name = name.into();
        Ok(())
    }

    /// Changes the colour of an existing tab group.
    pub fn recolor_group(
        &mut self,
        group_id: GroupId,
        color: GroupColor,
    ) -> Result<(), SessionTabError> {
        let group = self
            .groups
            .iter_mut()
            .find(|g| g.id == group_id)
            .ok_or(SessionTabError::GroupNotFound(group_id))?;
        group.color = color;
        Ok(())
    }

    /// Dissolves `group_id`: removes the group and clears `group_id` on all member tabs.
    /// Returns the number of open tabs that were ungrouped.
    pub fn ungroup(&mut self, group_id: GroupId) -> Result<usize, SessionTabError> {
        let pos = self
            .groups
            .iter()
            .position(|g| g.id == group_id)
            .ok_or(SessionTabError::GroupNotFound(group_id))?;
        self.groups.remove(pos);
        let mut count = 0usize;
        for tab in &mut self.tabs {
            if tab.group_id == Some(group_id) {
                tab.group_id = None;
                count += 1;
            }
        }
        Ok(count)
    }

    /// Returns the open tabs that should be rendered in the tab strip (ungrouped tabs
    /// and tabs belonging to non-collapsed groups).
    pub fn visible_tabs(&self) -> Vec<&SessionTab> {
        self.tabs
            .iter()
            .filter(|t| match t.group_id {
                None => true,
                Some(gid) => self
                    .groups
                    .iter()
                    .find(|g| g.id == gid)
                    .map_or(true, |g| !g.collapsed),
            })
            .collect()
    }

    /// Returns all open tabs currently assigned to `group_id`.
    pub fn tabs_in_group(&self, group_id: GroupId) -> Vec<&SessionTab> {
        self.tabs
            .iter()
            .filter(|t| t.group_id == Some(group_id))
            .collect()
    }

    /// Closes `tab_id` and pushes its snapshot onto the bounded `Ctrl+Shift+T` undo stack
    /// (capacity [`MAX_CLOSED`], evicting the oldest entry if full).
    pub fn close_tab(&mut self, tab_id: TabId) -> Result<ClosedTab, SessionTabError> {
        let index = self
            .tabs
            .iter()
            .position(|t| t.id == tab_id)
            .ok_or(SessionTabError::TabNotFound(tab_id))?;
        let removed = self.tabs.remove(index);

        if self.active_tab == Some(tab_id) {
            self.active_tab = if self.tabs.is_empty() {
                None
            } else {
                let next_idx = index.min(self.tabs.len() - 1);
                Some(self.tabs[next_idx].id)
            };
        }

        let snapshot = ClosedTab {
            id: removed.id,
            index,
            url: removed.url,
            title: removed.title,
            scroll_y: removed.scroll_y,
            group_id: removed.group_id,
        };

        if self.closed.len() >= MAX_CLOSED {
            self.closed.pop_front();
        }
        self.closed.push_back(snapshot.clone());
        Ok(snapshot)
    }

    /// Reopens the most recently closed tab (`Ctrl+Shift+T`), restoring its URL, title,
    /// `scroll_y`, original strip position (clamped), and group membership (if that
    /// group still exists). Makes the reopened tab active and returns its [`TabId`].
    pub fn reopen_last_closed(&mut self) -> Option<TabId> {
        let closed = self.closed.pop_back()?;
        let valid_group = closed
            .group_id
            .filter(|&gid| self.groups.iter().any(|g| g.id == gid));
        let insert_at = closed.index.min(self.tabs.len());

        // Reuse the original TabId unless another open tab already holds it.
        let id = if self.tabs.iter().any(|t| t.id == closed.id) {
            let fresh = self.next_tab_id;
            self.next_tab_id = self.next_tab_id.saturating_add(1);
            fresh
        } else {
            if closed.id >= self.next_tab_id {
                self.next_tab_id = closed.id.saturating_add(1);
            }
            closed.id
        };

        self.tabs.insert(
            insert_at,
            SessionTab {
                id,
                url: closed.url,
                title: closed.title,
                scroll_y: closed.scroll_y,
                group_id: valid_group,
            },
        );
        self.active_tab = Some(id);
        Some(id)
    }

    /// Returns the bounded recently-closed-tab stack (oldest at front, most recent at back).
    pub fn closed_tabs(&self) -> &VecDeque<ClosedTab> {
        &self.closed
    }

    /// Encodes the entire session (groups, open tabs, active tab, and closed-tab undo stack)
    /// into a deterministic line-based text format.
    pub fn encode_session(&self) -> String {
        encode_session(self)
    }

    /// Decodes a session previously produced by [`TabSession::encode_session`].
    pub fn decode_session(input: &str) -> Result<Self, SessionDecodeError> {
        decode_session(input)
    }
}

/// Encodes `session` into a deterministic line-based text format.
pub fn encode_session(session: &TabSession) -> String {
    let mut out = String::new();
    out.push_str(SESSION_HEADER);
    out.push('\n');

    match session.active_tab {
        Some(id) => out.push_str(&format!("ACTIVE\t{id}\n")),
        None => out.push_str("ACTIVE\t-\n"),
    }
    out.push_str(&format!(
        "NEXT_IDS\t{}\t{}\n",
        session.next_tab_id, session.next_group_id
    ));

    for g in &session.groups {
        out.push_str(&format!(
            "GROUP\t{}\t{}\t{}\t{}\n",
            g.id,
            g.color.as_str(),
            u8::from(g.collapsed),
            escape_field(&g.name)
        ));
    }

    for t in &session.tabs {
        let gid = match t.group_id {
            Some(id) => id.to_string(),
            None => String::from("-"),
        };
        out.push_str(&format!(
            "TAB\t{}\t{}\t{}\t{}\t{}\n",
            t.id,
            gid,
            t.scroll_y,
            escape_field(&t.url),
            escape_field(&t.title)
        ));
    }

    for c in &session.closed {
        let gid = match c.group_id {
            Some(id) => id.to_string(),
            None => String::from("-"),
        };
        out.push_str(&format!(
            "CLOSED\t{}\t{}\t{}\t{}\t{}\t{}\n",
            c.id,
            c.index,
            gid,
            c.scroll_y,
            escape_field(&c.url),
            escape_field(&c.title)
        ));
    }

    out
}

/// Decodes a [`TabSession`] from a deterministic line-based string produced by
/// [`encode_session`].
pub fn decode_session(input: &str) -> Result<TabSession, SessionDecodeError> {
    let mut lines = input.lines().enumerate();
    let Some((_, first)) = lines.next() else {
        return Err(SessionDecodeError::EmptyInput);
    };
    if first.trim_end_matches('\r') != SESSION_HEADER {
        return Err(SessionDecodeError::InvalidHeader);
    }

    let mut session = TabSession::new();
    let mut max_tab_id: TabId = 0;
    let mut max_group_id: GroupId = 0;

    for (idx, raw_line) in lines {
        let line_no = idx + 1;
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        match fields.as_slice() {
            ["ACTIVE", val] => {
                session.active_tab = if *val == "-" {
                    None
                } else {
                    Some(
                        val.parse::<TabId>()
                            .map_err(|_| SessionDecodeError::InvalidNumber { line: line_no })?,
                    )
                };
            }
            ["NEXT_IDS", next_tab, next_group] => {
                session.next_tab_id = next_tab
                    .parse::<TabId>()
                    .map_err(|_| SessionDecodeError::InvalidNumber { line: line_no })?;
                session.next_group_id = next_group
                    .parse::<GroupId>()
                    .map_err(|_| SessionDecodeError::InvalidNumber { line: line_no })?;
            }
            ["GROUP", id_s, color_s, collapsed_s, name_s] => {
                let id = id_s
                    .parse::<GroupId>()
                    .map_err(|_| SessionDecodeError::InvalidNumber { line: line_no })?;
                let color = GroupColor::parse(color_s)
                    .ok_or(SessionDecodeError::InvalidColor { line: line_no })?;
                let collapsed = match *collapsed_s {
                    "0" => false,
                    "1" => true,
                    _ => {
                        return Err(SessionDecodeError::MalformedLine {
                            line: line_no,
                            reason: "collapsed flag must be 0 or 1",
                        });
                    }
                };
                max_group_id = max_group_id.max(id);
                session.groups.push(TabGroup {
                    id,
                    name: unescape_field(name_s),
                    color,
                    collapsed,
                });
            }
            ["TAB", id_s, gid_s, scroll_s, url_s, title_s] => {
                let id = id_s
                    .parse::<TabId>()
                    .map_err(|_| SessionDecodeError::InvalidNumber { line: line_no })?;
                let group_id = parse_opt_id(gid_s, line_no)?;
                let scroll_y = scroll_s
                    .parse::<i32>()
                    .map_err(|_| SessionDecodeError::InvalidNumber { line: line_no })?;
                max_tab_id = max_tab_id.max(id);
                session.tabs.push(SessionTab {
                    id,
                    url: unescape_field(url_s),
                    title: unescape_field(title_s),
                    scroll_y,
                    group_id,
                });
            }
            ["CLOSED", id_s, index_s, gid_s, scroll_s, url_s, title_s] => {
                let id = id_s
                    .parse::<TabId>()
                    .map_err(|_| SessionDecodeError::InvalidNumber { line: line_no })?;
                let index = index_s
                    .parse::<usize>()
                    .map_err(|_| SessionDecodeError::InvalidNumber { line: line_no })?;
                let group_id = parse_opt_id(gid_s, line_no)?;
                let scroll_y = scroll_s
                    .parse::<i32>()
                    .map_err(|_| SessionDecodeError::InvalidNumber { line: line_no })?;
                max_tab_id = max_tab_id.max(id);
                if session.closed.len() >= MAX_CLOSED {
                    session.closed.pop_front();
                }
                session.closed.push_back(ClosedTab {
                    id,
                    index,
                    url: unescape_field(url_s),
                    title: unescape_field(title_s),
                    scroll_y,
                    group_id,
                });
            }
            _ => {
                return Err(SessionDecodeError::MalformedLine {
                    line: line_no,
                    reason: "unrecognized record or field count",
                });
            }
        }
    }

    // Sanitize dangling group references and ensure monotonic next IDs.
    for tab in &mut session.tabs {
        if let Some(gid) = tab.group_id {
            if !session.groups.iter().any(|g| g.id == gid) {
                tab.group_id = None;
            }
        }
    }
    if let Some(active) = session.active_tab {
        if !session.tabs.iter().any(|t| t.id == active) {
            session.active_tab = session.tabs.first().map(|t| t.id);
        }
    }
    if session.next_tab_id <= max_tab_id {
        session.next_tab_id = max_tab_id.saturating_add(1);
    }
    if session.next_group_id <= max_group_id {
        session.next_group_id = max_group_id.saturating_add(1);
    }

    Ok(session)
}

fn parse_opt_id(s: &str, line: usize) -> Result<Option<GroupId>, SessionDecodeError> {
    if s == "-" {
        Ok(None)
    } else {
        s.parse::<GroupId>()
            .map(Some)
            .map_err(|_| SessionDecodeError::InvalidNumber { line })
    }
}

fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn unescape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_lifecycle_collapse_and_ungroup() {
        let mut s = TabSession::new();
        let t1 = s.open_tab("https://sexos.dev/docs", "Docs");
        let t2 = s.open_tab("https://sexos.dev/kernel", "Kernel");
        let t3 = s.open_tab("https://example.org/", "Standalone");

        let g = s.create_group("Research", GroupColor::Purple);
        s.assign_tab(t1, Some(g)).unwrap();
        s.assign_tab(t2, Some(g)).unwrap();

        assert_eq!(s.tabs_in_group(g).len(), 2);
        assert_eq!(s.visible_tabs().len(), 3);

        // Collapsing hides the two grouped tabs, leaving the standalone tab visible.
        assert!(s.toggle_collapse(g).unwrap());
        let vis: Vec<TabId> = s.visible_tabs().iter().map(|t| t.id).collect();
        assert_eq!(vis, alloc::vec![t3]);

        // Expanding reveals all tabs again.
        assert!(!s.toggle_collapse(g).unwrap());
        assert_eq!(s.visible_tabs().len(), 3);

        // Ungrouping removes the group and clears membership on open tabs.
        assert_eq!(s.ungroup(g).unwrap(), 2);
        assert!(s.group(g).is_none());
        assert_eq!(s.tab(t1).unwrap().group_id, None);
        assert_eq!(s.tab(t2).unwrap().group_id, None);
        assert_eq!(
            s.assign_tab(t1, Some(g)),
            Err(SessionTabError::GroupNotFound(g))
        );
    }

    #[test]
    fn close_and_reopen_preserves_url_title_scroll_and_group() {
        let mut s = TabSession::new();
        let t1 = s.open_tab("https://a.example/", "Alpha");
        let t2 = s.open_tab("https://b.example/article", "Beta Article");
        let t3 = s.open_tab("https://c.example/", "Gamma");
        let g = s.create_group("Reading", GroupColor::Cyan);
        s.assign_tab(t2, Some(g)).unwrap();
        s.set_scroll_y(t2, 1420).unwrap();
        s.set_active(t2).unwrap();

        let closed = s.close_tab(t2).unwrap();
        assert_eq!(closed.index, 1);
        assert_eq!(closed.scroll_y, 1420);
        assert_eq!(closed.group_id, Some(g));
        // Active tab shifts to the neighbour at index 1 (t3).
        assert_eq!(s.active_tab(), Some(t3));
        assert_eq!(s.tabs().len(), 2);

        // Ctrl+Shift+T reopens at index 1 with all fields intact.
        let reopened_id = s.reopen_last_closed().unwrap();
        assert_eq!(reopened_id, t2);
        assert_eq!(s.active_tab(), Some(t2));
        assert_eq!(s.tabs()[0].id, t1);
        assert_eq!(s.tabs()[1].id, t2);
        assert_eq!(s.tabs()[2].id, t3);

        let restored = s.tab(t2).unwrap();
        assert_eq!(restored.url, "https://b.example/article");
        assert_eq!(restored.title, "Beta Article");
        assert_eq!(restored.scroll_y, 1420);
        assert_eq!(restored.group_id, Some(g));
    }

    #[test]
    fn closed_stack_is_bounded_to_max_closed() {
        let mut s = TabSession::new();
        let total = MAX_CLOSED + 10;
        let mut ids = Vec::new();
        for i in 0..total {
            let id = s.open_tab(format!("https://t.example/{i}"), format!("Tab {i}"));
            s.set_scroll_y(id, (i as i32) * 10).unwrap();
            ids.push(id);
        }
        for &id in &ids {
            s.close_tab(id).unwrap();
        }
        assert_eq!(s.tabs().len(), 0);
        assert_eq!(s.closed_tabs().len(), MAX_CLOSED);

        // Most recently closed comes back first; oldest 10 were evicted.
        let first_back = s.reopen_last_closed().unwrap();
        assert_eq!(first_back, ids[total - 1]);
        assert_eq!(
            s.tab(first_back).unwrap().scroll_y,
            ((total - 1) as i32) * 10
        );

        let mut reopened_count = 1;
        while s.reopen_last_closed().is_some() {
            reopened_count += 1;
        }
        assert_eq!(reopened_count, MAX_CLOSED);
    }

    #[test]
    fn reopen_after_group_ungrouped_clears_stale_group_id() {
        let mut s = TabSession::new();
        let t = s.open_tab("https://x.example/", "X");
        let g = s.create_group("Temp", GroupColor::Orange);
        s.assign_tab(t, Some(g)).unwrap();
        s.close_tab(t).unwrap();
        s.ungroup(g).unwrap();

        let reopened = s.reopen_last_closed().unwrap();
        assert_eq!(s.tab(reopened).unwrap().group_id, None);
    }

    #[test]
    fn encode_decode_session_is_deterministic_and_lossless() {
        let mut s = TabSession::new();
        let t1 = s.open_tab("https://one.example/?a=1&b=2", "Tab\tWith\nEscapes\\Slash");
        let t2 = s.open_tab("https://two.example/", "Second");
        let t3 = s.open_tab("https://three.example/", "Closed One");

        let g1 = s.create_group("Work\tSprint", GroupColor::Blue);
        let g2 = s.create_group("Media", GroupColor::Pink);
        s.assign_tab(t1, Some(g1)).unwrap();
        s.assign_tab(t3, Some(g2)).unwrap();
        s.toggle_collapse(g2).unwrap();
        s.set_scroll_y(t1, 350).unwrap();
        s.set_scroll_y(t3, 980).unwrap();
        s.close_tab(t3).unwrap();
        s.set_active(t2).unwrap();

        let encoded_a = encode_session(&s);
        let decoded = decode_session(&encoded_a).unwrap();
        assert_eq!(decoded, s);

        let encoded_b = decoded.encode_session();
        assert_eq!(encoded_a, encoded_b);
    }

    #[test]
    fn decode_rejects_bad_header_and_corrupt_lines() {
        assert_eq!(decode_session(""), Err(SessionDecodeError::EmptyInput));
        assert_eq!(
            decode_session("WRONG-HEADER\n"),
            Err(SessionDecodeError::InvalidHeader)
        );
        assert_eq!(
            decode_session("SEXWEB-SESSION 1\nGROUP\t1\tneon\t0\tBadColor\n"),
            Err(SessionDecodeError::InvalidColor { line: 2 })
        );
        assert_eq!(
            decode_session("SEXWEB-SESSION 1\nTAB\tnotanumber\t-\t0\tu\tt\n"),
            Err(SessionDecodeError::InvalidNumber { line: 2 })
        );
    }
}
