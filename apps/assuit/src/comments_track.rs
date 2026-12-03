// SPDX-License-Identifier: GPL-3.0-only
//! Tracked changes (`RevisionLog`) and anchored margin comment threads (`CommentStore`) for Assuit.
//!
//! Pure Rust with zero platform dependencies so both the SexOS UI and host unit tests
//! can record, accept, or reject tracked edits (`Insert`, `Delete`, `FormatChange`) and
//! manage margin comment threads whose text anchors automatically shift across document edits.
#![allow(dead_code)]

/// Unique monotonically assigned identifier for a tracked change revision.
pub type RevisionId = u64;

/// Unique monotonically assigned identifier for a margin comment thread.
pub type CommentId = u64;

/// Unique monotonically assigned identifier for a reply within a comment thread.
pub type ReplyId = u64;

/// Half-open character offset range `[start, end)` within a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextRange {
    pub start: usize,
    pub end: usize,
}

impl TextRange {
    /// Creates a normalized range where `start <= end`.
    #[inline]
    pub const fn new(start: usize, end: usize) -> Self {
        if start <= end {
            Self { start, end }
        } else {
            Self {
                start: end,
                end: start,
            }
        }
    }

    /// Character length of the range.
    #[inline]
    pub const fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Returns `true` if `start == end`.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// Returns `true` if `offset` falls inside `[start, end)` (or equals `start` for a point anchor).
    #[inline]
    pub const fn contains(&self, offset: usize) -> bool {
        if self.is_empty() {
            offset == self.start
        } else {
            offset >= self.start && offset < self.end
        }
    }

    /// Shifts/expands this range after inserting `len` characters at `offset`.
    ///
    /// - Inserts at or before `start` shift the whole range right by `len`.
    /// - Inserts strictly inside `(start, end)` expand `end` by `len`.
    /// - Inserts at or after `end` leave the range unchanged.
    pub fn adjust_for_insert(&mut self, offset: usize, len: usize) {
        if len == 0 {
            return;
        }
        if offset <= self.start {
            self.start = self.start.saturating_add(len);
            self.end = self.end.saturating_add(len);
        } else if offset < self.end {
            self.end = self.end.saturating_add(len);
        }
    }

    /// Shifts/shrinks this range after deleting `len` characters starting at `offset`.
    ///
    /// Applies the exact monotonic boundary mapping for deleting `[offset, offset + len)`
    /// to both `start` and `end`, preserving `start <= end` under all partial or full overlaps.
    pub fn adjust_for_delete(&mut self, offset: usize, len: usize) {
        if len == 0 {
            return;
        }
        let del_end = offset.saturating_add(len);
        self.start = map_offset_after_delete(self.start, offset, del_end);
        self.end = map_offset_after_delete(self.end, offset, del_end);
    }
}

#[inline]
const fn map_offset_after_delete(x: usize, del_start: usize, del_end: usize) -> usize {
    if x <= del_start {
        x
    } else if x >= del_end {
        x - (del_end - del_start)
    } else {
        del_start
    }
}

// ---------------------------------------------------------------------------
// Tracked Changes Engine (`RevisionLog`)
// ---------------------------------------------------------------------------

/// Kind of tracked document suggestion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevisionKind {
    /// Suggested text insertion currently present in the working buffer at `range`.
    Insert { text: String },
    /// Suggested text deletion still shown (strikethrough) in the working buffer at `range`.
    Delete { deleted_text: String },
    /// Suggested formatting change over `range`.
    FormatChange {
        property: String,
        old_value: Option<String>,
        new_value: Option<String>,
    },
}

/// Lifecycle state of a tracked change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevisionStatus {
    Pending,
    Accepted,
    Rejected,
}

/// A single recorded tracked change with author, timestamp, and range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    pub id: RevisionId,
    pub kind: RevisionKind,
    pub author: String,
    pub timestamp: u64,
    pub range: TextRange,
    pub status: RevisionStatus,
}

/// Concrete document mutation produced when accepting or rejecting a tracked change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevisionResolution {
    /// Keep the text at `range` (accepting an `Insert` or rejecting a `Delete`).
    KeepText { range: TextRange },
    /// Remove the text at `range` (rejecting an `Insert` or accepting a `Delete`).
    RemoveText { range: TextRange },
    /// Keep/apply the new formatting property over `range` (accepting a `FormatChange`).
    ApplyFormat {
        range: TextRange,
        property: String,
        value: Option<String>,
    },
    /// Revert to the previous formatting property over `range` (rejecting a `FormatChange`).
    RevertFormat {
        range: TextRange,
        property: String,
        value: Option<String>,
    },
}

/// Applies a [`RevisionResolution`] to a plain-text working document buffer.
///
/// For `RemoveText`, removes the character slice `[range.start, range.end)` from `doc`.
/// Other resolutions do not alter plain text.
pub fn apply_resolution_to_string(doc: &mut String, resolution: &RevisionResolution) {
    if let RevisionResolution::RemoveText { range } = resolution {
        let char_count = doc.chars().count();
        let start = range.start.min(char_count);
        let end = range.end.min(char_count);
        if start < end {
            let byte_start = doc
                .char_indices()
                .nth(start)
                .map(|(b, _)| b)
                .unwrap_or(doc.len());
            let byte_end = doc
                .char_indices()
                .nth(end)
                .map(|(b, _)| b)
                .unwrap_or(doc.len());
            doc.replace_range(byte_start..byte_end, "");
        }
    }
}

/// Tracked changes log supporting per-revision and bulk accept/reject operations.
#[derive(Clone, Debug, Default)]
pub struct RevisionLog {
    next_id: RevisionId,
    revisions: Vec<Revision>,
}

impl RevisionLog {
    /// Creates an empty tracked changes log.
    pub fn new() -> Self {
        Self {
            next_id: 1,
            revisions: Vec::new(),
        }
    }

    /// Records a tracked `Insert` suggestion starting at `offset`.
    ///
    /// Automatically shifts existing pending revisions at or after `offset` right by
    /// `text.chars().count()`.
    pub fn record_insert(
        &mut self,
        author: impl Into<String>,
        timestamp: u64,
        offset: usize,
        text: impl Into<String>,
    ) -> RevisionId {
        let text = text.into();
        let len = text.chars().count();
        for rev in &mut self.revisions {
            if rev.status == RevisionStatus::Pending {
                rev.range.adjust_for_insert(offset, len);
            }
        }
        let id = self.alloc_id();
        self.revisions.push(Revision {
            id,
            kind: RevisionKind::Insert { text },
            author: author.into(),
            timestamp,
            range: TextRange::new(offset, offset.saturating_add(len)),
            status: RevisionStatus::Pending,
        });
        id
    }

    /// Records a tracked `Delete` suggestion covering `[start, start + deleted_text.chars().count())`.
    ///
    /// The deleted text remains in the working buffer (rendered as strikethrough) until
    /// accepted or rejected, so existing ranges do not shift yet.
    pub fn record_delete(
        &mut self,
        author: impl Into<String>,
        timestamp: u64,
        start: usize,
        deleted_text: impl Into<String>,
    ) -> RevisionId {
        let deleted_text = deleted_text.into();
        let len = deleted_text.chars().count();
        let id = self.alloc_id();
        self.revisions.push(Revision {
            id,
            kind: RevisionKind::Delete { deleted_text },
            author: author.into(),
            timestamp,
            range: TextRange::new(start, start.saturating_add(len)),
            status: RevisionStatus::Pending,
        });
        id
    }

    /// Records a tracked `FormatChange` suggestion over `range`.
    pub fn record_format_change(
        &mut self,
        author: impl Into<String>,
        timestamp: u64,
        range: TextRange,
        property: impl Into<String>,
        old_value: Option<String>,
        new_value: Option<String>,
    ) -> RevisionId {
        let id = self.alloc_id();
        self.revisions.push(Revision {
            id,
            kind: RevisionKind::FormatChange {
                property: property.into(),
                old_value,
                new_value,
            },
            author: author.into(),
            timestamp,
            range,
            status: RevisionStatus::Pending,
        });
        id
    }

    /// Looks up a revision by ID.
    pub fn get(&self, rev_id: RevisionId) -> Option<&Revision> {
        self.revisions.iter().find(|r| r.id == rev_id)
    }

    /// Returns all revisions (pending, accepted, and rejected).
    #[inline]
    pub fn revisions(&self) -> &[Revision] {
        &self.revisions
    }

    /// Returns all currently pending revisions.
    pub fn pending(&self) -> Vec<&Revision> {
        self.revisions
            .iter()
            .filter(|r| r.status == RevisionStatus::Pending)
            .collect()
    }

    /// Returns all revisions authored by `author`.
    pub fn by_author(&self, author: &str) -> Vec<&Revision> {
        self.revisions
            .iter()
            .filter(|r| r.author == author)
            .collect()
    }

    /// Accepts a single pending revision, returning the resulting [`RevisionResolution`].
    ///
    /// Returns `None` if `rev_id` does not exist or is already resolved.
    pub fn accept(&mut self, rev_id: RevisionId) -> Option<RevisionResolution> {
        let idx = self
            .revisions
            .iter()
            .position(|r| r.id == rev_id && r.status == RevisionStatus::Pending)?;

        let range = self.revisions[idx].range;
        let resolution = match &self.revisions[idx].kind {
            RevisionKind::Insert { .. } => RevisionResolution::KeepText { range },
            RevisionKind::Delete { .. } => RevisionResolution::RemoveText { range },
            RevisionKind::FormatChange {
                property,
                new_value,
                ..
            } => RevisionResolution::ApplyFormat {
                range,
                property: property.clone(),
                value: new_value.clone(),
            },
        };
        self.revisions[idx].status = RevisionStatus::Accepted;

        if let RevisionResolution::RemoveText { range: removed } = resolution {
            self.shift_pending_after_delete(removed);
        }
        Some(resolution)
    }

    /// Rejects a single pending revision, returning the resulting [`RevisionResolution`].
    ///
    /// Returns `None` if `rev_id` does not exist or is already resolved.
    pub fn reject(&mut self, rev_id: RevisionId) -> Option<RevisionResolution> {
        let idx = self
            .revisions
            .iter()
            .position(|r| r.id == rev_id && r.status == RevisionStatus::Pending)?;

        let range = self.revisions[idx].range;
        let resolution = match &self.revisions[idx].kind {
            RevisionKind::Insert { .. } => RevisionResolution::RemoveText { range },
            RevisionKind::Delete { .. } => RevisionResolution::KeepText { range },
            RevisionKind::FormatChange {
                property,
                old_value,
                ..
            } => RevisionResolution::RevertFormat {
                range,
                property: property.clone(),
                value: old_value.clone(),
            },
        };
        self.revisions[idx].status = RevisionStatus::Rejected;

        if let RevisionResolution::RemoveText { range: removed } = resolution {
            self.shift_pending_after_delete(removed);
        }
        Some(resolution)
    }

    /// Accepts all pending revisions in ID order, returning each `(RevisionId, RevisionResolution)`.
    pub fn accept_all(&mut self) -> Vec<(RevisionId, RevisionResolution)> {
        let pending_ids: Vec<RevisionId> = self
            .revisions
            .iter()
            .filter(|r| r.status == RevisionStatus::Pending)
            .map(|r| r.id)
            .collect();
        let mut results = Vec::with_capacity(pending_ids.len());
        for id in pending_ids {
            if let Some(res) = self.accept(id) {
                results.push((id, res));
            }
        }
        results
    }

    /// Rejects all pending revisions in ID order, returning each `(RevisionId, RevisionResolution)`.
    pub fn reject_all(&mut self) -> Vec<(RevisionId, RevisionResolution)> {
        let pending_ids: Vec<RevisionId> = self
            .revisions
            .iter()
            .filter(|r| r.status == RevisionStatus::Pending)
            .map(|r| r.id)
            .collect();
        let mut results = Vec::with_capacity(pending_ids.len());
        for id in pending_ids {
            if let Some(res) = self.reject(id) {
                results.push((id, res));
            }
        }
        results
    }

    fn alloc_id(&mut self) -> RevisionId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn shift_pending_after_delete(&mut self, removed: TextRange) {
        let len = removed.len();
        if len == 0 {
            return;
        }
        for rev in &mut self.revisions {
            if rev.status == RevisionStatus::Pending {
                rev.range.adjust_for_delete(removed.start, len);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Anchored Margin Comment Threads (`CommentStore`)
// ---------------------------------------------------------------------------

/// Resolution status of a margin comment thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommentStatus {
    Open,
    Resolved,
}

/// A single threaded reply within a [`CommentThread`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommentReply {
    pub id: ReplyId,
    pub author: String,
    pub timestamp: u64,
    pub body: String,
}

/// An anchored margin comment thread with replies and resolve/reopen status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommentThread {
    pub id: CommentId,
    pub anchor: TextRange,
    pub author: String,
    pub timestamp: u64,
    pub body: String,
    pub replies: Vec<CommentReply>,
    pub status: CommentStatus,
}

/// Store of anchored margin comment threads that shift automatically on document edits.
#[derive(Clone, Debug, Default)]
pub struct CommentStore {
    next_comment_id: CommentId,
    next_reply_id: ReplyId,
    threads: Vec<CommentThread>,
}

impl CommentStore {
    /// Creates an empty comment store.
    pub fn new() -> Self {
        Self {
            next_comment_id: 1,
            next_reply_id: 1,
            threads: Vec::new(),
        }
    }

    /// Creates a new open margin comment thread anchored to `anchor`.
    pub fn add_thread(
        &mut self,
        anchor: TextRange,
        author: impl Into<String>,
        timestamp: u64,
        body: impl Into<String>,
    ) -> CommentId {
        let id = self.next_comment_id;
        self.next_comment_id += 1;
        self.threads.push(CommentThread {
            id,
            anchor,
            author: author.into(),
            timestamp,
            body: body.into(),
            replies: Vec::new(),
            status: CommentStatus::Open,
        });
        id
    }

    /// Appends a reply to an existing comment thread, returning its [`ReplyId`].
    pub fn add_reply(
        &mut self,
        thread_id: CommentId,
        author: impl Into<String>,
        timestamp: u64,
        body: impl Into<String>,
    ) -> Option<ReplyId> {
        let thread = self.threads.iter_mut().find(|t| t.id == thread_id)?;
        let reply_id = self.next_reply_id;
        self.next_reply_id += 1;
        thread.replies.push(CommentReply {
            id: reply_id,
            author: author.into(),
            timestamp,
            body: body.into(),
        });
        Some(reply_id)
    }

    /// Marks a comment thread as [`CommentStatus::Resolved`].
    pub fn resolve(&mut self, thread_id: CommentId) -> bool {
        if let Some(thread) = self.threads.iter_mut().find(|t| t.id == thread_id) {
            thread.status = CommentStatus::Resolved;
            true
        } else {
            false
        }
    }

    /// Reopens a resolved comment thread back to [`CommentStatus::Open`].
    pub fn reopen(&mut self, thread_id: CommentId) -> bool {
        if let Some(thread) = self.threads.iter_mut().find(|t| t.id == thread_id) {
            thread.status = CommentStatus::Open;
            true
        } else {
            false
        }
    }

    /// Permanently deletes a comment thread by ID.
    pub fn delete_thread(&mut self, thread_id: CommentId) -> bool {
        if let Some(pos) = self.threads.iter().position(|t| t.id == thread_id) {
            self.threads.remove(pos);
            true
        } else {
            false
        }
    }

    /// Looks up a comment thread by ID.
    pub fn get(&self, thread_id: CommentId) -> Option<&CommentThread> {
        self.threads.iter().find(|t| t.id == thread_id)
    }

    /// Returns all comment threads.
    #[inline]
    pub fn threads(&self) -> &[CommentThread] {
        &self.threads
    }

    /// Returns all open comment threads.
    pub fn open_threads(&self) -> Vec<&CommentThread> {
        self.threads
            .iter()
            .filter(|t| t.status == CommentStatus::Open)
            .collect()
    }

    /// Returns all resolved comment threads.
    pub fn resolved_threads(&self) -> Vec<&CommentThread> {
        self.threads
            .iter()
            .filter(|t| t.status == CommentStatus::Resolved)
            .collect()
    }

    /// Returns all threads where `author` is either the thread creator or a reply author.
    pub fn filter_by_author(&self, author: &str) -> Vec<&CommentThread> {
        self.threads
            .iter()
            .filter(|t| t.author == author || t.replies.iter().any(|r| r.author == author))
            .collect()
    }

    /// Returns all threads started directly by `author`.
    pub fn threads_by_root_author(&self, author: &str) -> Vec<&CommentThread> {
        self.threads
            .iter()
            .filter(|t| t.author == author)
            .collect()
    }

    /// Returns all comment threads whose anchor contains `offset`.
    pub fn threads_at_offset(&self, offset: usize) -> Vec<&CommentThread> {
        self.threads
            .iter()
            .filter(|t| t.anchor.contains(offset))
            .collect()
    }

    /// Automatically shifts/expands all comment anchors after inserting `len` chars at `offset`.
    pub fn adjust_for_insert(&mut self, offset: usize, len: usize) {
        for thread in &mut self.threads {
            thread.anchor.adjust_for_insert(offset, len);
        }
    }

    /// Automatically shifts/shrinks all comment anchors after deleting `len` chars at `offset`.
    pub fn adjust_for_delete(&mut self, offset: usize, len: usize) {
        for thread in &mut self.threads {
            thread.anchor.adjust_for_delete(offset, len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_log_accept_and_reject_single_revisions() {
        // Working document starts as "Hello brave new world"
        // - "brave " at 6..12 is a tracked Insert by Alice
        // - "new "   at 12..16 is a tracked Delete by Bob
        // - "world"  at 16..21 has a tracked FormatChange (bold) by Carol
        let mut doc = String::from("Hello new world");
        let mut log = RevisionLog::new();

        // Record Bob's delete of "new " at 6..10 first, then Alice's insert of "brave " at 6.
        let rev_del = log.record_delete("bob", 100, 6, "new ");
        let rev_ins = log.record_insert("alice", 101, 6, "brave ");
        doc.insert_str(6, "brave ");
        assert_eq!(doc, "Hello brave new world");
        // Bob's delete range should have automatically shifted from 6..10 to 12..16.
        assert_eq!(log.get(rev_del).unwrap().range, TextRange::new(12, 16));

        let rev_fmt = log.record_format_change(
            "carol",
            102,
            TextRange::new(16, 21),
            "bold",
            Some("false".into()),
            Some("true".into()),
        );

        assert_eq!(log.pending().len(), 3);
        assert_eq!(log.by_author("alice").len(), 1);

        // Accept Alice's insert -> keeps "brave ".
        let res_ins = log.accept(rev_ins).unwrap();
        assert_eq!(
            res_ins,
            RevisionResolution::KeepText {
                range: TextRange::new(6, 12)
            }
        );
        apply_resolution_to_string(&mut doc, &res_ins);
        assert_eq!(doc, "Hello brave new world");
        // Accepting an already-accepted revision returns None.
        assert!(log.accept(rev_ins).is_none());

        // Accept Bob's delete -> removes "new " at 12..16 and shifts Carol's format range to 12..17.
        let res_del = log.accept(rev_del).unwrap();
        assert_eq!(
            res_del,
            RevisionResolution::RemoveText {
                range: TextRange::new(12, 16)
            }
        );
        apply_resolution_to_string(&mut doc, &res_del);
        assert_eq!(doc, "Hello brave world");
        assert_eq!(log.get(rev_fmt).unwrap().range, TextRange::new(12, 17));

        // Reject Carol's format change -> reverts bold to "false" over 12..17.
        let res_fmt = log.reject(rev_fmt).unwrap();
        assert_eq!(
            res_fmt,
            RevisionResolution::RevertFormat {
                range: TextRange::new(12, 17),
                property: "bold".into(),
                value: Some("false".into()),
            }
        );
        assert!(log.pending().is_empty());
        assert_eq!(log.get(rev_ins).unwrap().status, RevisionStatus::Accepted);
        assert_eq!(log.get(rev_del).unwrap().status, RevisionStatus::Accepted);
        assert_eq!(log.get(rev_fmt).unwrap().status, RevisionStatus::Rejected);
    }

    #[test]
    fn revision_log_accept_all_and_reject_all() {
        // Base text: "The cat sat"
        // Tracked changes:
        //  - Insert "big " at 4 -> "The big cat sat"
        //  - Delete "sat" at 12..15
        //  - Insert "slept" at 15 -> "The big cat satslept"
        //  - FormatChange italic on 0..3
        let mut working_accept = String::from("The cat sat");
        let mut log_accept = RevisionLog::new();
        log_accept.record_insert("alice", 1, 4, "big ");
        working_accept.insert_str(4, "big ");
        log_accept.record_delete("bob", 2, 12, "sat");
        log_accept.record_insert("bob", 3, 15, "slept");
        working_accept.insert_str(15, "slept");
        log_accept.record_format_change(
            "carol",
            4,
            TextRange::new(0, 3),
            "italic",
            None,
            Some("true".into()),
        );
        assert_eq!(working_accept, "The big cat satslept");

        let mut working_reject = working_accept.clone();
        let mut log_reject = log_accept.clone();

        // accept_all: keeps "big ", removes "sat", keeps "slept" -> "The big cat slept"
        let accepted = log_accept.accept_all();
        assert_eq!(accepted.len(), 4);
        for (_, res) in &accepted {
            apply_resolution_to_string(&mut working_accept, res);
        }
        assert_eq!(working_accept, "The big cat slept");
        assert!(log_accept.pending().is_empty());

        // reject_all: removes "big ", keeps "sat", removes "slept" -> "The cat sat" (original!)
        let rejected = log_reject.reject_all();
        assert_eq!(rejected.len(), 4);
        for (_, res) in &rejected {
            apply_resolution_to_string(&mut working_reject, res);
        }
        assert_eq!(working_reject, "The cat sat");
        assert!(log_reject.pending().is_empty());
    }

    #[test]
    fn comment_store_threads_replies_status_and_author_filtering() {
        let mut store = CommentStore::new();
        let t1 = store.add_thread(TextRange::new(0, 5), "alice", 10, "Clarify intro?");
        let t2 = store.add_thread(TextRange::new(10, 20), "bob", 11, "Fix citation");

        let r1 = store.add_reply(t1, "bob", 12, "Updated wording.").unwrap();
        let r2 = store.add_reply(t1, "carol", 13, "Looks good!").unwrap();
        assert_ne!(r1, r2);
        assert_eq!(store.get(t1).unwrap().replies.len(), 2);

        // Author filtering (root + reply participation vs root only).
        assert_eq!(store.filter_by_author("bob").len(), 2);
        assert_eq!(store.threads_by_root_author("bob").len(), 1);
        assert_eq!(store.filter_by_author("carol").len(), 1);
        assert_eq!(store.threads_by_root_author("carol").len(), 0);

        // Resolve and reopen.
        assert_eq!(store.open_threads().len(), 2);
        assert_eq!(store.resolved_threads().len(), 0);
        assert!(store.resolve(t1));
        assert_eq!(store.open_threads().len(), 1);
        assert_eq!(store.resolved_threads().len(), 1);
        assert_eq!(store.get(t1).unwrap().status, CommentStatus::Resolved);

        assert!(store.reopen(t1));
        assert_eq!(store.open_threads().len(), 2);
        assert_eq!(store.get(t1).unwrap().status, CommentStatus::Open);

        // Offset lookup and deletion.
        assert_eq!(store.threads_at_offset(3).len(), 1);
        assert_eq!(store.threads_at_offset(3)[0].id, t1);
        assert!(store.delete_thread(t2));
        assert_eq!(store.threads().len(), 1);
    }

    #[test]
    fn comment_anchors_shift_correctly_across_inserts_and_deletes() {
        let mut store = CommentStore::new();
        // Anchor A: [10, 20)
        // Anchor B: [25, 35)
        // Anchor C: [5, 8)
        let a = store.add_thread(TextRange::new(10, 20), "alice", 1, "A");
        let b = store.add_thread(TextRange::new(25, 35), "bob", 2, "B");
        let c = store.add_thread(TextRange::new(5, 8), "carol", 3, "C");

        // 1. Insert 4 chars at offset 6 (inside C, before A and B):
        //    C expands to [5, 12), A shifts to [14, 24), B shifts to [29, 39).
        store.adjust_for_insert(6, 4);
        assert_eq!(store.get(c).unwrap().anchor, TextRange::new(5, 12));
        assert_eq!(store.get(a).unwrap().anchor, TextRange::new(14, 24));
        assert_eq!(store.get(b).unwrap().anchor, TextRange::new(29, 39));

        // 2. Insert 3 chars at offset 14 (exact start of A):
        //    C unchanged [5, 12), A shifts right to [17, 27), B shifts right to [32, 42).
        store.adjust_for_insert(14, 3);
        assert_eq!(store.get(c).unwrap().anchor, TextRange::new(5, 12));
        assert_eq!(store.get(a).unwrap().anchor, TextRange::new(17, 27));
        assert_eq!(store.get(b).unwrap().anchor, TextRange::new(32, 42));

        // 3. Delete 5 chars at offset 15..20 (overlaps start of A):
        //    C unchanged [5, 12), A becomes [15, 22), B shifts left to [27, 37).
        store.adjust_for_delete(15, 5);
        assert_eq!(store.get(c).unwrap().anchor, TextRange::new(5, 12));
        assert_eq!(store.get(a).unwrap().anchor, TextRange::new(15, 22));
        assert_eq!(store.get(b).unwrap().anchor, TextRange::new(27, 37));

        // 4. Delete 3 chars inside A at offset 17..20:
        //    A shrinks to [15, 19), B shifts left to [24, 34).
        store.adjust_for_delete(17, 3);
        assert_eq!(store.get(a).unwrap().anchor, TextRange::new(15, 19));
        assert_eq!(store.get(b).unwrap().anchor, TextRange::new(24, 34));

        // 5. Delete encompassing all of A (offset 14..22, len 8):
        //    A collapses cleanly to point anchor [14, 14), B shifts left by 8 to [16, 26).
        store.adjust_for_delete(14, 8);
        assert_eq!(store.get(a).unwrap().anchor, TextRange::new(14, 14));
        assert!(store.get(a).unwrap().anchor.is_empty());
        assert_eq!(store.get(b).unwrap().anchor, TextRange::new(16, 26));
    }
}
