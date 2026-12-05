// SPDX-License-Identifier: GPL-3.0-only
//! Drag-and-drop (`DragPayload`, `DragSession`, `DropTarget`) and `QuickOpen` fuzzy
//! file/command picker model.

#![forbid(unsafe_code)]

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::geom::{Point, Rect};
use crate::input::{Button, Key, Nav, Pointer, PointerKind};
use crate::theme::Color;

/// Minimum pointer movement (logical pixels) before a press becomes an active drag.
pub const DRAG_THRESHOLD_PX: f32 = 4.0;

/// Typed payload carried by a drag-and-drop session.
#[derive(Clone, Debug, PartialEq)]
pub enum DragPayload {
    /// Plain UTF-8 text.
    Text(String),
    /// One or more file or folder paths.
    FilePaths(Vec<String>),
    /// A theme or swatch colour.
    Color(Color),
    /// Application-defined MIME type and raw bytes.
    Custom { mime: String, data: Vec<u8> },
}

impl DragPayload {
    /// Canonical MIME-like kind tag used for drop-target filtering.
    pub fn kind_tag(&self) -> &str {
        match self {
            DragPayload::Text(_) => "text/plain",
            DragPayload::FilePaths(_) => "text/uri-list",
            DragPayload::Color(_) => "application/x-color",
            DragPayload::Custom { mime, .. } => mime.as_str(),
        }
    }

    /// Whether the payload carries no data.
    pub fn is_empty(&self) -> bool {
        match self {
            DragPayload::Text(s) => s.is_empty(),
            DragPayload::FilePaths(p) => p.is_empty(),
            DragPayload::Color(_) => false,
            DragPayload::Custom { data, .. } => data.is_empty(),
        }
    }
}

/// A rectangular region that can accept drops of specific payload kinds.
#[derive(Clone, Debug, PartialEq)]
pub struct DropTarget {
    pub id: u64,
    pub rect: Rect,
    /// Accepted MIME/kind tags (empty accepts any payload; supports trailing `*`, e.g. `text/*`).
    pub accepted_kinds: Vec<String>,
}

impl DropTarget {
    /// Creates a drop target accepting any payload type.
    pub fn any(id: u64, rect: Rect) -> Self {
        Self { id, rect, accepted_kinds: Vec::new() }
    }

    /// Creates a drop target restricted to `kinds`.
    pub fn accepting<S: Into<String>>(id: u64, rect: Rect, kinds: impl IntoIterator<Item = S>) -> Self {
        Self { id, rect, accepted_kinds: kinds.into_iter().map(Into::into).collect() }
    }

    /// Returns `true` if this target accepts `payload`.
    pub fn accepts(&self, payload: &DragPayload) -> bool {
        if self.accepted_kinds.is_empty() {
            return true;
        }
        let tag = payload.kind_tag();
        self.accepted_kinds.iter().any(|pattern| kind_matches(pattern, tag))
    }
}

fn kind_matches(pattern: &str, tag: &str) -> bool {
    if pattern == "*" || pattern == "*/*" || pattern == tag {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return tag.starts_with(prefix);
    }
    false
}

/// Lifecycle state of a [`DragSession`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragState {
    Idle,
    /// Pointer is down, waiting for movement >= `threshold_px`.
    Pending,
    /// Threshold crossed; payload is actively being dragged.
    Active,
    /// Released over an accepting [`DropTarget`].
    Dropped,
    /// Cancelled via `Esc`, right-click, or release outside any accepting target.
    Cancelled,
}

/// Event produced by updating a [`DragSession`].
#[derive(Clone, Debug, PartialEq)]
pub enum DragOutcome {
    None,
    /// Movement crossed the drag threshold (`>= 4 px`).
    Activated,
    /// The hovered accepting drop target changed.
    Hovered(Option<u64>),
    /// Payload was dropped onto `target_id`.
    Dropped { target_id: u64, payload: DragPayload, at: Point },
    /// Drag was cancelled (e.g., `Esc` or released on no target).
    Cancelled,
}

/// Pointer-driven drag-and-drop state machine with threshold activation (`>= 4 px`),
/// drop-target hit testing, and `Esc` cancellation.
#[derive(Clone, Debug, PartialEq)]
pub struct DragSession {
    state: DragState,
    threshold_px: f32,
    origin: Point,
    current: Point,
    payload: Option<DragPayload>,
    hovered_target: Option<u64>,
}

impl Default for DragSession {
    fn default() -> Self {
        Self::new()
    }
}

impl DragSession {
    pub fn new() -> Self {
        Self {
            state: DragState::Idle,
            threshold_px: DRAG_THRESHOLD_PX,
            origin: Point::default(),
            current: Point::default(),
            payload: None,
            hovered_target: None,
        }
    }

    /// Configures activation distance in logical pixels (enforced `>= 4.0`).
    pub fn with_threshold(mut self, px: f32) -> Self {
        self.threshold_px = if px.is_nan() { DRAG_THRESHOLD_PX } else { px.max(DRAG_THRESHOLD_PX) };
        self
    }

    pub fn threshold_px(&self) -> f32 {
        self.threshold_px
    }

    pub fn state(&self) -> DragState {
        self.state
    }

    pub fn is_active(&self) -> bool {
        self.state == DragState::Active
    }

    pub fn origin(&self) -> Point {
        self.origin
    }

    pub fn current(&self) -> Point {
        self.current
    }

    pub fn hovered_target(&self) -> Option<u64> {
        self.hovered_target
    }

    pub fn payload(&self) -> Option<&DragPayload> {
        self.payload.as_ref()
    }

    /// Begins a potential drag at `origin` with `payload`; activates once movement >= threshold.
    pub fn begin(&mut self, origin: Point, payload: DragPayload) {
        self.state = DragState::Pending;
        self.origin = origin;
        self.current = origin;
        self.payload = Some(payload);
        self.hovered_target = None;
    }

    /// Resets the session back to [`DragState::Idle`].
    pub fn reset(&mut self) {
        self.state = DragState::Idle;
        self.payload = None;
        self.hovered_target = None;
    }

    /// Cancels a pending or active drag immediately.
    pub fn cancel(&mut self) -> DragOutcome {
        if matches!(self.state, DragState::Pending | DragState::Active) {
            self.state = DragState::Cancelled;
            self.payload = None;
            self.hovered_target = None;
            DragOutcome::Cancelled
        } else {
            DragOutcome::None
        }
    }

    /// Hit-tests `point` against `targets`, returning the topmost (last) target that
    /// contains `point` and accepts `payload`.
    pub fn hit_test<'a>(point: Point, payload: &DragPayload, targets: &'a [DropTarget]) -> Option<&'a DropTarget> {
        targets.iter().rev().find(|t| t.rect.contains(point) && t.accepts(payload))
    }

    /// Advances the drag session with a pointer event and the current set of drop targets.
    pub fn update_pointer(&mut self, pointer: Pointer, targets: &[DropTarget]) -> DragOutcome {
        let pos = Point::new(pointer.x, pointer.y);
        match pointer.kind {
            PointerKind::Move => match self.state {
                DragState::Pending => {
                    self.current = pos;
                    let dist = libm::hypotf(pos.x - self.origin.x, pos.y - self.origin.y);
                    if dist >= self.threshold_px {
                        self.state = DragState::Active;
                        self.hovered_target = self
                            .payload
                            .as_ref()
                            .and_then(|p| Self::hit_test(pos, p, targets))
                            .map(|t| t.id);
                        DragOutcome::Activated
                    } else {
                        DragOutcome::None
                    }
                }
                DragState::Active => {
                    self.current = pos;
                    let next = self
                        .payload
                        .as_ref()
                        .and_then(|p| Self::hit_test(pos, p, targets))
                        .map(|t| t.id);
                    if next != self.hovered_target {
                        self.hovered_target = next;
                        DragOutcome::Hovered(next)
                    } else {
                        DragOutcome::None
                    }
                }
                _ => DragOutcome::None,
            },
            PointerKind::Up(Button::Left) => match self.state {
                DragState::Pending => {
                    // Never crossed threshold: treat as a normal click, not a drag.
                    self.reset();
                    DragOutcome::None
                }
                DragState::Active => {
                    self.current = pos;
                    let target_id = self
                        .payload
                        .as_ref()
                        .and_then(|p| Self::hit_test(pos, p, targets))
                        .map(|t| t.id);
                    if let (Some(id), Some(payload)) = (target_id, self.payload.take()) {
                        self.state = DragState::Dropped;
                        self.hovered_target = Some(id);
                        DragOutcome::Dropped { target_id: id, payload, at: pos }
                    } else {
                        self.state = DragState::Cancelled;
                        self.payload = None;
                        self.hovered_target = None;
                        DragOutcome::Cancelled
                    }
                }
                _ => DragOutcome::None,
            },
            PointerKind::Down(Button::Right) => self.cancel(),
            _ => DragOutcome::None,
        }
    }

    /// Handles keyboard input during a drag (`Esc` cancels).
    pub fn handle_key(&mut self, key: Key) -> DragOutcome {
        if key.nav() == Some(Nav::Escape) {
            self.cancel()
        } else {
            DragOutcome::None
        }
    }
}

// ---------------------------------------------------------------------------
// QuickOpen fuzzy file / command picker model
// ---------------------------------------------------------------------------

/// Category of an entry in [`QuickOpen`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickOpenKind {
    File,
    Command,
    Symbol,
    Recent,
}

/// One searchable item in [`QuickOpen`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickOpenItem {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub kind: QuickOpenKind,
    pub keywords: String,
}

impl QuickOpenItem {
    /// Creates a file entry whose `title` is the basename and `subtitle` is the folder path.
    pub fn file(path: impl Into<String>) -> Self {
        let full = path.into();
        let (dir, name) = match full.rsplit_once('/') {
            Some((d, n)) => (d.to_string(), n.to_string()),
            None => (String::new(), full.clone()),
        };
        Self {
            id: full,
            title: name,
            subtitle: dir,
            kind: QuickOpenKind::File,
            keywords: String::new(),
        }
    }

    /// Creates a command entry.
    pub fn command(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: String::new(),
            kind: QuickOpenKind::Command,
            keywords: String::new(),
        }
    }

    pub fn with_subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    pub fn with_keywords(mut self, keywords: impl Into<String>) -> Self {
        self.keywords = keywords.into();
        self
    }

    pub fn with_kind(mut self, kind: QuickOpenKind) -> Self {
        self.kind = kind;
        self
    }
}

/// One ranked match returned by [`QuickOpen`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickOpenMatch {
    /// Index into [`QuickOpen::items`].
    pub index: usize,
    /// Higher score ranks first.
    pub score: i32,
    /// Character indices in `title` that matched the query (for highlight rendering).
    pub matched_positions: Vec<usize>,
}

/// Result of feeding a key into [`QuickOpen::handle_key`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickOpenAction {
    None,
    Changed,
    Accepted(QuickOpenItem),
    Closed,
}

/// Fuzzy file and command picker model (supports `>` prefix for command-only mode).
#[derive(Clone, Debug, Default)]
pub struct QuickOpen {
    open: bool,
    query: String,
    items: Vec<QuickOpenItem>,
    results: Vec<QuickOpenMatch>,
    selected: usize,
}

impl QuickOpen {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_items(&mut self, items: Vec<QuickOpenItem>) {
        self.items = items;
        self.recompute();
    }

    pub fn push_item(&mut self, item: QuickOpenItem) {
        self.items.push(item);
        self.recompute();
    }

    pub fn items(&self) -> &[QuickOpenItem] {
        &self.items
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.recompute();
    }

    /// Opens directly in command-picker mode (`>` prefix).
    pub fn open_commands(&mut self) {
        self.open = true;
        self.query = String::from(">");
        self.recompute();
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn set_query(&mut self, query: &str) {
        self.query = String::from(query);
        self.recompute();
    }

    pub fn results(&self) -> &[QuickOpenMatch] {
        &self.results
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn selected_item(&self) -> Option<&QuickOpenItem> {
        let m = self.results.get(self.selected)?;
        self.items.get(m.index)
    }

    /// Moves the highlight up or down with wrap-around.
    pub fn move_selection(&mut self, delta: isize) {
        let len = self.results.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let next = (self.selected as isize + delta).rem_euclid(len as isize);
        self.selected = next as usize;
    }

    /// Processes a keyboard event while the picker is open.
    pub fn handle_key(&mut self, key: Key) -> QuickOpenAction {
        if !self.open {
            return QuickOpenAction::None;
        }
        match key.nav() {
            Some(Nav::Escape) => {
                self.close();
                return QuickOpenAction::Closed;
            }
            Some(Nav::Enter) => {
                let picked = self.selected_item().cloned();
                self.close();
                return match picked {
                    Some(item) => QuickOpenAction::Accepted(item),
                    None => QuickOpenAction::Closed,
                };
            }
            Some(Nav::Up) => {
                self.move_selection(-1);
                return QuickOpenAction::Changed;
            }
            Some(Nav::Down) => {
                self.move_selection(1);
                return QuickOpenAction::Changed;
            }
            Some(Nav::Backspace) => {
                if self.query.pop().is_some() {
                    self.recompute();
                    return QuickOpenAction::Changed;
                }
                return QuickOpenAction::None;
            }
            _ => {}
        }
        if let Some(ch) = key.insert() {
            self.query.push(ch);
            self.recompute();
            return QuickOpenAction::Changed;
        }
        QuickOpenAction::None
    }

    fn recompute(&mut self) {
        let (commands_only, needle) = match self.query.strip_prefix('>') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, self.query.as_str()),
        };

        let mut matches = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            if commands_only && item.kind != QuickOpenKind::Command {
                continue;
            }
            if needle.is_empty() {
                matches.push(QuickOpenMatch { index, score: 0, matched_positions: Vec::new() });
                continue;
            }
            let title_match = fuzzy_match_positions(needle, &item.title);
            let id_match = fuzzy_match_positions(needle, &item.id).map(|(s, _)| (s - 4, Vec::new()));
            let kw_match = if item.keywords.is_empty() {
                None
            } else {
                fuzzy_match_positions(needle, &item.keywords).map(|(s, _)| (s - 8, Vec::new()))
            };

            let best = [title_match, id_match, kw_match]
                .into_iter()
                .flatten()
                .max_by_key(|(s, _)| *s);

            if let Some((score, matched_positions)) = best {
                matches.push(QuickOpenMatch { index, score, matched_positions });
            }
        }

        matches.sort_by(|a, b| b.score.cmp(&a.score).then(a.index.cmp(&b.index)));
        self.results = matches;
        self.selected = 0;
    }
}

/// Case-insensitive subsequence fuzzy match returning `(score, matched_char_indices)`.
pub fn fuzzy_match_positions(query: &str, text: &str) -> Option<(i32, Vec<usize>)> {
    let q_chars: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    if q_chars.is_empty() {
        return Some((0, Vec::new()));
    }
    let t_chars: Vec<char> = text.chars().collect();
    let t_lower: Vec<char> = t_chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();

    let mut positions = Vec::with_capacity(q_chars.len());
    let mut score = 0i32;
    let mut ti = 0usize;
    let mut prev: Option<usize> = None;

    for qc in q_chars {
        let found = (ti..t_lower.len()).find(|&i| t_lower[i] == qc)?;
        let at_boundary = found == 0
            || !t_chars[found - 1].is_alphanumeric()
            || (t_chars[found].is_uppercase() && t_chars[found - 1].is_lowercase());
        let consecutive = prev == Some(found.wrapping_sub(1));
        score += 2
            + if at_boundary { 10 } else { 0 }
            + if consecutive { 6 } else { 0 }
            + if found == 0 { 4 } else { 0 };
        positions.push(found);
        prev = Some(found);
        ti = found + 1;
    }

    // Prefer shorter candidates on ties.
    Some((score * 4 - t_chars.len() as i32, positions))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::code;
    use alloc::vec;

    #[test]
    fn drag_session_requires_threshold_and_hits_accepting_target() {
        let targets = vec![
            DropTarget::accepting(1, Rect::new(0.0, 0.0, 100.0, 100.0), ["text/plain"]),
            DropTarget::accepting(2, Rect::new(100.0, 0.0, 100.0, 100.0), ["text/uri-list"]),
        ];
        let mut session = DragSession::new();
        assert_eq!(session.threshold_px(), 4.0);

        session.begin(Point::new(10.0, 10.0), DragPayload::FilePaths(vec!["/home/a.rs".into()]));
        assert_eq!(session.state(), DragState::Pending);

        // Move 3 px (< 4 px threshold): still Pending.
        assert_eq!(
            session.update_pointer(Pointer { x: 13.0, y: 10.0, kind: PointerKind::Move }, &targets),
            DragOutcome::None
        );
        assert_eq!(session.state(), DragState::Pending);

        // Move 4 px from origin: activates.
        assert_eq!(
            session.update_pointer(Pointer { x: 14.0, y: 10.0, kind: PointerKind::Move }, &targets),
            DragOutcome::Activated
        );
        assert!(session.is_active());
        // Target 1 rejects FilePaths.
        assert_eq!(session.hovered_target(), None);

        // Move over Target 2 (accepts text/uri-list).
        assert_eq!(
            session.update_pointer(Pointer { x: 150.0, y: 50.0, kind: PointerKind::Move }, &targets),
            DragOutcome::Hovered(Some(2))
        );
        assert_eq!(session.hovered_target(), Some(2));

        // Release on Target 2 -> Dropped.
        let outcome = session.update_pointer(
            Pointer { x: 150.0, y: 50.0, kind: PointerKind::Up(Button::Left) },
            &targets,
        );
        assert_eq!(
            outcome,
            DragOutcome::Dropped {
                target_id: 2,
                payload: DragPayload::FilePaths(vec!["/home/a.rs".into()]),
                at: Point::new(150.0, 50.0),
            }
        );
        assert_eq!(session.state(), DragState::Dropped);
    }

    #[test]
    fn drag_session_cancels_on_escape_and_supports_all_payload_kinds() {
        let mut session = DragSession::new().with_threshold(1.0);
        // Enforces minimum threshold >= 4 px.
        assert_eq!(session.threshold_px(), 4.0);

        let custom = DragPayload::Custom { mime: "application/x-sexos-tab".into(), data: vec![1, 2, 3] };
        assert_eq!(custom.kind_tag(), "application/x-sexos-tab");
        assert!(!custom.is_empty());

        let color = DragPayload::Color(Color::rgb(255, 0, 128));
        assert_eq!(color.kind_tag(), "application/x-color");

        session.begin(Point::new(50.0, 50.0), color);
        let _ = session.update_pointer(Pointer { x: 60.0, y: 50.0, kind: PointerKind::Move }, &[]);
        assert!(session.is_active());

        assert_eq!(session.handle_key(Key::new(code::ESCAPE)), DragOutcome::Cancelled);
        assert_eq!(session.state(), DragState::Cancelled);
        assert!(session.payload().is_none());
    }

    #[test]
    fn quick_open_fuzzy_ranks_files_and_command_prefix_mode() {
        let mut qo = QuickOpen::new();
        qo.set_items(vec![
            QuickOpenItem::file("crates/weft/src/split_view.rs"),
            QuickOpenItem::file("crates/weft/src/dnd.rs"),
            QuickOpenItem::file("crates/spindle-shell/src/jobs.rs"),
            QuickOpenItem::command("view.split", "Split Editor Right").with_keywords("pane horizontal"),
            QuickOpenItem::command("app.reboot", "Reboot System"),
        ]);

        qo.open();
        qo.set_query("sv");
        assert!(!qo.results().is_empty());
        assert_eq!(qo.selected_item().unwrap().title, "split_view.rs");
        assert!(!qo.results()[0].matched_positions.is_empty());

        // `>` prefix restricts to commands only.
        qo.set_query(">split");
        assert_eq!(qo.results().len(), 1);
        assert_eq!(qo.selected_item().unwrap().id, "view.split");

        // Keyboard navigation & accept.
        qo.open();
        assert_eq!(qo.handle_key(Key::typed('j')), QuickOpenAction::Changed);
        assert_eq!(qo.handle_key(Key::typed('o')), QuickOpenAction::Changed);
        assert_eq!(qo.selected_item().unwrap().title, "jobs.rs");
        let accepted = qo.handle_key(Key::new(code::ENTER));
        assert!(matches!(accepted, QuickOpenAction::Accepted(item) if item.title == "jobs.rs"));
        assert!(!qo.is_open());

        // Escape closes without accepting.
        qo.open_commands();
        assert_eq!(qo.handle_key(Key::new(code::ESCAPE)), QuickOpenAction::Closed);
        assert!(!qo.is_open());
    }
}
