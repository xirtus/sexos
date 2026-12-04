// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust RGA (Replicated Growable Array) character/span CRDT for Assuit real-time collaboration.
//!
//! Each character node is uniquely identified by a Lamport [`OpId`] `(clock, replica_id)`.
//! Concurrent inserts after the same predecessor are ordered deterministically by descending
//! [`OpId`] (higher `(clock, replica_id)` placed first), deletes are represented as idempotent
//! tombstones, and out-of-order inserts/deletes are buffered until their causal predecessors
//! arrive. Consequently, [`CrdtDoc::apply_remote_op`] is commutative, associative, and
//! idempotent — guaranteeing Strong Eventual Consistency (SEC) across arbitrary permutations
//! of concurrent operations from 3 or more replicas.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

/// Unique Lamport timestamp identifier for an RGA node: `(clock, replica_id)`.
///
/// Ordered lexicographically by `clock` then `replica_id`. Because every local insert
/// strictly advances `clock = max(local_clock, remote_clock) + 1`, every child node has a
/// strictly larger `OpId` than its causal predecessor (`after`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OpId {
    pub clock: u64,
    pub replica_id: u64,
}

impl OpId {
    #[inline]
    pub const fn new(clock: u64, replica_id: u64) -> Self {
        Self { clock, replica_id }
    }
}

/// Replicated CRDT operation emitted by local edits and applied from remote replicas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CrdtOp {
    /// Insert `ch` with unique `id` immediately after `after` (`None` = start of document).
    Insert {
        id: OpId,
        after: Option<OpId>,
        ch: char,
    },
    /// Tombstone the node identified by `target`.
    Delete { target: OpId },
}

/// Internal RGA node stored in document order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrdtNode {
    pub id: OpId,
    pub after: Option<OpId>,
    pub ch: char,
    pub deleted: bool,
}

/// Contiguous visible text span authored by a single replica.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextSpan {
    /// Zero-based character offset in the visible document.
    pub start: usize,
    /// Character length of this span.
    pub len: usize,
    /// Replica that authored all characters in this span.
    pub replica_id: u64,
    /// Visible text of this span.
    pub text: String,
}

/// Pure-Rust RGA collaborative document state for a single replica.
#[derive(Clone, Debug)]
pub struct CrdtDoc {
    replica_id: u64,
    clock: u64,
    /// All integrated nodes in deterministic RGA total order (including tombstones).
    nodes: Vec<CrdtNode>,
    /// Set of integrated node IDs for O(log N) duplicate and predecessor checks.
    seen_ids: BTreeSet<OpId>,
    /// Inserts waiting for their causal `after` predecessor to arrive.
    pending_inserts: BTreeMap<OpId, CrdtOp>,
    /// Deletes that arrived before their target node was inserted.
    pending_deletes: BTreeSet<OpId>,
}

impl CrdtDoc {
    /// Creates an empty collaborative document owned by `replica_id`.
    pub fn new(replica_id: u64) -> Self {
        Self {
            replica_id,
            clock: 0,
            nodes: Vec::new(),
            seen_ids: BTreeSet::new(),
            pending_inserts: BTreeMap::new(),
            pending_deletes: BTreeSet::new(),
        }
    }

    /// Returns this replica's identifier.
    #[inline]
    pub fn replica_id(&self) -> u64 {
        self.replica_id
    }

    /// Returns the current Lamport clock value.
    #[inline]
    pub fn clock(&self) -> u64 {
        self.clock
    }

    /// Returns the number of visible (non-tombstoned) characters.
    pub fn len(&self) -> usize {
        self.nodes.iter().filter(|n| !n.deleted).count()
    }

    /// Returns `true` if the visible document has no characters.
    pub fn is_empty(&self) -> bool {
        !self.nodes.iter().any(|n| !n.deleted)
    }

    /// Returns total integrated nodes including tombstones.
    #[inline]
    pub fn total_nodes(&self) -> usize {
        self.nodes.len()
    }

    /// Returns the number of tombstoned nodes.
    pub fn tombstone_count(&self) -> usize {
        self.nodes.iter().filter(|n| n.deleted).count()
    }

    /// Returns the number of buffered out-of-order ops awaiting causal predecessors.
    pub fn pending_count(&self) -> usize {
        self.pending_inserts.len() + self.pending_deletes.len()
    }

    /// Returns a read-only view of all integrated nodes (including tombstones).
    #[inline]
    pub fn nodes(&self) -> &[CrdtNode] {
        &self.nodes
    }

    /// Materializes the current visible document text.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for node in &self.nodes {
            if !node.deleted {
                out.push(node.ch);
            }
        }
        out
    }

    /// Groups adjacent visible characters authored by the same replica into [`TextSpan`]s.
    pub fn visible_spans(&self) -> Vec<TextSpan> {
        let mut spans: Vec<TextSpan> = Vec::new();
        let mut visible_offset = 0usize;

        for node in &self.nodes {
            if node.deleted {
                continue;
            }
            if let Some(last) = spans.last_mut() {
                if last.replica_id == node.id.replica_id {
                    last.text.push(node.ch);
                    last.len += 1;
                    visible_offset += 1;
                    continue;
                }
            }
            let mut text = String::new();
            text.push(node.ch);
            spans.push(TextSpan {
                start: visible_offset,
                len: 1,
                replica_id: node.id.replica_id,
                text,
            });
            visible_offset += 1;
        }
        spans
    }

    /// Returns the current visible character offset of `id`, or `None` if missing or tombstoned.
    pub fn visible_offset_of(&self, id: OpId) -> Option<usize> {
        let mut visible = 0usize;
        for node in &self.nodes {
            if node.id == id {
                return if node.deleted { None } else { Some(visible) };
            }
            if !node.deleted {
                visible += 1;
            }
        }
        None
    }

    /// Locally inserts `ch` at `visible_pos` (clamped to `self.len()`), returning the op to broadcast.
    pub fn insert(&mut self, visible_pos: usize, ch: char) -> CrdtOp {
        let after = self.predecessor_for_visible_pos(visible_pos);
        self.clock += 1;
        let id = OpId::new(self.clock, self.replica_id);
        let op = CrdtOp::Insert { id, after, ch };
        let integrated = self.integrate_insert(id, after, ch);
        debug_assert!(integrated, "local insert must always integrate immediately");
        op
    }

    /// Locally inserts a string span `s` starting at `visible_pos`, returning the emitted ops in order.
    pub fn insert_str(&mut self, visible_pos: usize, s: &str) -> Vec<CrdtOp> {
        let mut ops = Vec::with_capacity(s.chars().count());
        let mut pos = visible_pos.min(self.len());
        for ch in s.chars() {
            ops.push(self.insert(pos, ch));
            pos += 1;
        }
        ops
    }

    /// Locally deletes the visible character at `visible_pos`, returning `Some(CrdtOp::Delete)` if in range.
    pub fn delete(&mut self, visible_pos: usize) -> Option<CrdtOp> {
        let mut visible = 0usize;
        for node in &mut self.nodes {
            if node.deleted {
                continue;
            }
            if visible == visible_pos {
                node.deleted = true;
                return Some(CrdtOp::Delete { target: node.id });
            }
            visible += 1;
        }
        None
    }

    /// Locally deletes up to `len` visible characters starting at `visible_pos`.
    pub fn delete_range(&mut self, visible_pos: usize, len: usize) -> Vec<CrdtOp> {
        let mut ops = Vec::with_capacity(len);
        for _ in 0..len {
            if let Some(op) = self.delete(visible_pos) {
                ops.push(op);
            } else {
                break;
            }
        }
        ops
    }

    /// Applies a remote (or replayed) [`CrdtOp`] idempotently and commutatively.
    ///
    /// Returns `true` if the operation changed document or pending state, `false` if it was
    /// already applied (duplicate).
    pub fn apply_remote_op(&mut self, op: CrdtOp) -> bool {
        match op {
            CrdtOp::Insert { id, after, ch } => {
                if self.seen_ids.contains(&id) {
                    return false;
                }
                if id.clock > self.clock {
                    self.clock = id.clock;
                }
                if let Some(parent) = after {
                    if !self.seen_ids.contains(&parent) {
                        return self.pending_inserts.insert(id, op).is_none();
                    }
                }
                let changed = self.integrate_insert(id, after, ch);
                self.drain_pending_inserts();
                changed
            }
            CrdtOp::Delete { target } => {
                if let Some(node) = self.nodes.iter_mut().find(|n| n.id == target) {
                    if node.deleted {
                        false
                    } else {
                        node.deleted = true;
                        true
                    }
                } else {
                    self.pending_deletes.insert(target)
                }
            }
        }
    }

    /// Applies an iterator of remote operations, returning the count of state-changing ops.
    pub fn apply_remote_ops<I: IntoIterator<Item = CrdtOp>>(&mut self, ops: I) -> usize {
        let mut applied = 0usize;
        for op in ops {
            if self.apply_remote_op(op) {
                applied += 1;
            }
        }
        applied
    }

    /// Exports all integrated nodes and tombstones (plus any buffered pending ops) as [`CrdtOp`]s
    /// so another replica can synchronize via [`CrdtDoc::apply_remote_ops`] or [`CrdtDoc::merge`].
    pub fn export_ops(&self) -> Vec<CrdtOp> {
        let mut ops = Vec::with_capacity(
            self.nodes.len() + self.tombstone_count() + self.pending_count(),
        );
        for node in &self.nodes {
            ops.push(CrdtOp::Insert {
                id: node.id,
                after: node.after,
                ch: node.ch,
            });
            if node.deleted {
                ops.push(CrdtOp::Delete { target: node.id });
            }
        }
        for op in self.pending_inserts.values() {
            ops.push(*op);
        }
        for &target in &self.pending_deletes {
            ops.push(CrdtOp::Delete { target });
        }
        ops
    }

    /// Merges all state from `other` into `self` idempotently.
    ///
    /// Returns the number of new operations integrated.
    pub fn merge(&mut self, other: &CrdtDoc) -> usize {
        self.apply_remote_ops(other.export_ops())
    }

    /// Finds the predecessor `OpId` immediately before `visible_pos` (or `None` if `visible_pos == 0`).
    fn predecessor_for_visible_pos(&self, visible_pos: usize) -> Option<OpId> {
        if visible_pos == 0 {
            return None;
        }
        let mut visible = 0usize;
        let mut last_visible_id = None;
        for node in &self.nodes {
            if !node.deleted {
                visible += 1;
                last_visible_id = Some(node.id);
                if visible == visible_pos {
                    return last_visible_id;
                }
            }
        }
        last_visible_id
    }

    /// Integrates an `Insert` whose predecessor (if any) is guaranteed to already be in `self.nodes`.
    ///
    /// RGA rule: start immediately after `after` (or index 0 if `None`), then advance right while
    /// `self.nodes[pos].id > id`. Because Lamport clocks ensure every causal descendant of a node
    /// `X` has `descendant.id > X.id`, skipping any sibling `X` with `X.id > id` automatically
    /// skips `X`'s entire subtree, producing a unique canonical preorder independent of arrival order.
    fn integrate_insert(&mut self, id: OpId, after: Option<OpId>, ch: char) -> bool {
        if !self.seen_ids.insert(id) {
            return false;
        }
        let start = match after {
            None => 0,
            Some(parent_id) => {
                let parent_idx = self
                    .nodes
                    .iter()
                    .position(|n| n.id == parent_id)
                    .expect("predecessor must exist before integrate_insert");
                parent_idx + 1
            }
        };

        let mut pos = start;
        while pos < self.nodes.len() && self.nodes[pos].id > id {
            pos += 1;
        }

        let deleted = self.pending_deletes.remove(&id);
        self.nodes.insert(
            pos,
            CrdtNode {
                id,
                after,
                ch,
                deleted,
            },
        );
        true
    }

    /// Integrates any buffered `pending_inserts` whose predecessors have now arrived.
    fn drain_pending_inserts(&mut self) {
        loop {
            let ready: Vec<CrdtOp> = self
                .pending_inserts
                .values()
                .copied()
                .filter(|op| match op {
                    CrdtOp::Insert { after: None, .. } => true,
                    CrdtOp::Insert {
                        after: Some(parent),
                        ..
                    } => self.seen_ids.contains(parent),
                    CrdtOp::Delete { .. } => false,
                })
                .collect();

            if ready.is_empty() {
                break;
            }

            for op in ready {
                if let CrdtOp::Insert { id, after, ch } = op {
                    self.pending_inserts.remove(&id);
                    self.integrate_insert(id, after, ch);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic xorshift64 PRNG for permutation testing without external crates.
    struct Rng64(u64);
    impl Rng64 {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn shuffle<T>(&mut self, slice: &mut [T]) {
            for i in (1..slice.len()).rev() {
                let j = (self.next() as usize) % (i + 1);
                slice.swap(i, j);
            }
        }
    }

    #[test]
    fn local_insert_delete_and_spans() {
        let mut doc = CrdtDoc::new(1);
        assert!(doc.is_empty());

        doc.insert_str(0, "Hello world");
        assert_eq!(doc.text(), "Hello world");
        assert_eq!(doc.len(), 11);

        doc.insert_str(5, ", Assuit");
        assert_eq!(doc.text(), "Hello, Assuit world");

        let del_ops = doc.delete_range(13, 6); // removes " world"
        assert_eq!(del_ops.len(), 6);
        assert_eq!(doc.text(), "Hello, Assuit");
        assert_eq!(doc.tombstone_count(), 6);
        assert_eq!(doc.total_nodes(), 19);

        let spans = doc.visible_spans();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].replica_id, 1);
        assert_eq!(spans[0].text, "Hello, Assuit");
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[0].len, 13);
    }

    #[test]
    fn concurrent_inserts_at_same_position_are_deterministic() {
        // Two replicas concurrently insert at offset 0 of an empty document.
        let mut r1 = CrdtDoc::new(1);
        let mut r2 = CrdtDoc::new(2);

        let ops1 = r1.insert_str(0, "AAA");
        let ops2 = r2.insert_str(0, "BBB");

        // Replica 1 receives r2's ops; Replica 2 receives r1's ops.
        r1.apply_remote_ops(ops2.iter().copied());
        r2.apply_remote_ops(ops1.iter().copied());

        assert_eq!(r1.text(), r2.text());
        assert_eq!(r1.nodes(), r2.nodes());
        // Higher replica_id (2 > 1) at clock 1 wins leftmost position -> "BBBAAA".
        assert_eq!(r1.text(), "BBBAAA");

        // Visible spans should reflect both authors cleanly.
        let spans = r1.visible_spans();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].replica_id, 2);
        assert_eq!(spans[0].text, "BBB");
        assert_eq!(spans[1].replica_id, 1);
        assert_eq!(spans[1].text, "AAA");
    }

    #[test]
    fn three_replica_all_permutations_converge_to_exact_same_text() {
        // Shared initial document synced across 3 replicas.
        let mut r1 = CrdtDoc::new(1);
        let base_ops = r1.insert_str(0, "The quick fox");

        let mut r2 = CrdtDoc::new(2);
        let mut r3 = CrdtDoc::new(3);
        r2.apply_remote_ops(base_ops.iter().copied());
        r3.apply_remote_ops(base_ops.iter().copied());

        // Concurrent divergent edits on all 3 replicas:
        // - r1 inserts "brown " before "fox" (pos 10) and appends "!"
        let mut ops_r1 = r1.insert_str(10, "brown ");
        ops_r1.extend(r1.insert_str(r1.len(), "!"));

        // - r2 concurrently inserts "red " at pos 10 AND deletes "quick " (pos 4..10)
        let mut ops_r2 = r2.insert_str(10, "red ");
        ops_r2.extend(r2.delete_range(4, 6));

        // - r3 concurrently inserts "Very " at pos 0, deletes "fox" (pos 15..18), inserts "cat"
        let mut ops_r3 = r3.insert_str(0, "Very ");
        ops_r3.extend(r3.delete_range(15, 3));
        ops_r3.extend(r3.insert_str(15, "cat"));

        // Collect every op from all 3 replicas (including base_ops).
        let mut all_ops = Vec::new();
        all_ops.extend_from_slice(&base_ops);
        all_ops.extend_from_slice(&ops_r1);
        all_ops.extend_from_slice(&ops_r2);
        all_ops.extend_from_slice(&ops_r3);

        // Reference convergence: apply in forward order on a fresh replica.
        let mut reference = CrdtDoc::new(99);
        reference.apply_remote_ops(all_ops.iter().copied());
        assert_eq!(reference.pending_count(), 0);
        let expected_text = reference.text();
        let expected_nodes = reference.nodes().to_vec();

        // Also converge r1, r2, r3 via cross-delivery in different orders.
        r1.apply_remote_ops(ops_r2.iter().copied());
        r1.apply_remote_ops(ops_r3.iter().copied());

        r2.apply_remote_ops(ops_r3.iter().copied());
        r2.apply_remote_ops(ops_r1.iter().copied());

        r3.apply_remote_ops(ops_r1.iter().copied());
        r3.apply_remote_ops(ops_r2.iter().copied());

        assert_eq!(r1.text(), expected_text);
        assert_eq!(r2.text(), expected_text);
        assert_eq!(r3.text(), expected_text);
        assert_eq!(r1.nodes(), expected_nodes.as_slice());
        assert_eq!(r2.nodes(), expected_nodes.as_slice());
        assert_eq!(r3.nodes(), expected_nodes.as_slice());

        // Test 32 completely random permutations (including reversed causal order) + duplicates!
        let mut rng = Rng64(0x5E50_5C2D_7123_4567);
        for trial in 0..32 {
            let mut permuted = all_ops.clone();
            if trial == 0 {
                permuted.reverse(); // worst-case reverse causal order
            } else {
                rng.shuffle(&mut permuted);
            }
            let mut replica = CrdtDoc::new(100 + trial);
            replica.apply_remote_ops(permuted.iter().copied());
            assert_eq!(
                replica.pending_count(),
                0,
                "trial {trial}: all pending ops must drain"
            );
            assert_eq!(
                replica.text(),
                expected_text,
                "trial {trial}: text diverged"
            );
            assert_eq!(
                replica.nodes(),
                expected_nodes.as_slice(),
                "trial {trial}: internal node order diverged"
            );
        }
    }

    #[test]
    fn out_of_order_and_duplicate_ops_are_idempotent() {
        let mut r1 = CrdtDoc::new(1);
        let ops = r1.insert_str(0, "abc");
        let del_b = r1.delete(1).expect("delete 'b'");

        let mut r2 = CrdtDoc::new(2);
        // Deliver delete BEFORE any insert arrives!
        assert!(r2.apply_remote_op(del_b));
        // Duplicate delete is a no-op.
        assert!(!r2.apply_remote_op(del_b));
        assert_eq!(r2.pending_count(), 1);

        // Deliver 'c' (depends on 'b') before 'b' and 'a'.
        assert!(r2.apply_remote_op(ops[2]));
        assert!(!r2.apply_remote_op(ops[2])); // duplicate pending insert is a no-op
        assert_eq!(r2.text(), "");

        // Deliver 'b' (depends on 'a') before 'a'.
        assert!(r2.apply_remote_op(ops[1]));
        assert_eq!(r2.text(), "");

        // Deliver 'a' (root insert) — drains 'b' (immediately tombstoned!) and 'c'.
        assert!(r2.apply_remote_op(ops[0]));
        assert_eq!(r2.pending_count(), 0);
        assert_eq!(r2.text(), "ac");

        // Replaying every op again is completely idempotent.
        assert_eq!(r2.apply_remote_ops(ops.iter().copied()), 0);
        assert!(!r2.apply_remote_op(del_b));
        assert_eq!(r2.text(), "ac");
        assert_eq!(r1.text(), r2.text());
    }

    #[test]
    fn state_merge_is_commutative_and_idempotent() {
        let mut a = CrdtDoc::new(10);
        let mut b = CrdtDoc::new(20);
        let mut c = CrdtDoc::new(30);

        a.insert_str(0, "alpha");
        b.insert_str(0, "beta");
        c.insert_str(0, "gamma");
        b.delete(0); // delete 'b' -> "eta"

        let mut m1 = a.clone();
        m1.merge(&b);
        m1.merge(&c);

        let mut m2 = c.clone();
        m2.merge(&a);
        m2.merge(&b);

        assert_eq!(m1.text(), m2.text());
        assert_eq!(m1.nodes(), m2.nodes());
        // Re-merging is a no-op.
        assert_eq!(m1.merge(&m2), 0);
    }

    #[test]
    fn visible_offset_lookup_tracks_tombstones() {
        let mut doc = CrdtDoc::new(1);
        let ops = doc.insert_str(0, "wxyz");
        let id_w = match ops[0] { CrdtOp::Insert { id, .. } => id, _ => unreachable!() };
        let id_x = match ops[1] { CrdtOp::Insert { id, .. } => id, _ => unreachable!() };
        let id_z = match ops[3] { CrdtOp::Insert { id, .. } => id, _ => unreachable!() };

        assert_eq!(doc.visible_offset_of(id_w), Some(0));
        assert_eq!(doc.visible_offset_of(id_x), Some(1));
        assert_eq!(doc.visible_offset_of(id_z), Some(3));

        doc.delete(1); // delete 'x'
        assert_eq!(doc.visible_offset_of(id_w), Some(0));
        assert_eq!(doc.visible_offset_of(id_x), None);
        assert_eq!(doc.visible_offset_of(id_z), Some(2));
    }
}
