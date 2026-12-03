// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust `#![no_std]` cache-friendly B+Tree extent map for `sexfiles`.
//!
//! Design properties:
//! - Genuine B+Tree (`MAX_LEAF_ENTRIES = 16`, `MAX_INTERNAL_KEYS = 16`) with
//!   contiguous sorted leaf arrays for cache-line-friendly binary search and
//!   strict $O(\log N)$ logical-to-physical block translation.
//! - Automatic adjacent extent coalescing on insert (merging with predecessor,
//!   successor, or both when logical ranges, physical ranges, and flags are
//!   contiguous and matching).
//! - Full range manipulation: explicit extent split, hole punching
//!   (`punch_hole`), overwrite insertion, and file truncation (`truncate`).
//! - Structural rebalancing (borrow & merge) on deletion and fragmentation
//!   ratio telemetry (`FragmentationStats`).

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;

/// Maximum number of `FileExtent` entries per B+Tree leaf node.
/// 16 × 32 bytes = 512 bytes (8 × 64-byte cache lines).
pub const MAX_LEAF_ENTRIES: usize = 16;
/// Minimum number of entries in a non-root leaf node before rebalancing.
pub const MIN_LEAF_ENTRIES: usize = MAX_LEAF_ENTRIES / 2;
/// Maximum number of separator keys per B+Tree internal node.
pub const MAX_INTERNAL_KEYS: usize = 16;
/// Minimum number of separator keys in a non-root internal node before rebalancing.
pub const MIN_INTERNAL_KEYS: usize = MAX_INTERNAL_KEYS / 2;

/// No special extent flags.
pub const EXTENT_FLAG_NONE: u32 = 0;
/// Extent payload is stored compressed (e.g., LZ4-lite).
pub const EXTENT_FLAG_COMPRESSED: u32 = 1 << 0;
/// Extent payload is encrypted with per-extent AEAD.
pub const EXTENT_FLAG_ENCRYPTED: u32 = 1 << 1;
/// Extent is preallocated but unwritten (reads as zero).
pub const EXTENT_FLAG_UNWRITTEN: u32 = 1 << 2;
/// Extent is copy-on-write shared across snapshots/clones.
pub const EXTENT_FLAG_SHARED: u32 = 1 << 3;

/// Errors returned by [`ExtentBTree`] mutations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtentError {
    /// Attempted to insert an extent with `block_count == 0`.
    ZeroLength,
    /// `logical_block + block_count` or `physical_block + block_count` overflowed `u64`.
    RangeOverflow,
}

/// Contiguous logical-to-physical block extent stored in [`ExtentBTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileExtent {
    pub logical_block: u64,
    pub physical_block: u64,
    pub block_count: u64,
    pub flags: u32,
}

impl FileExtent {
    /// Creates a new extent descriptor.
    #[inline]
    pub const fn new(
        logical_block: u64,
        physical_block: u64,
        block_count: u64,
        flags: u32,
    ) -> Self {
        Self {
            logical_block,
            physical_block,
            block_count,
            flags,
        }
    }

    /// Validates that the extent is non-empty and does not overflow `u64`.
    #[inline]
    pub const fn validate(&self) -> Result<(), ExtentError> {
        if self.block_count == 0 {
            return Err(ExtentError::ZeroLength);
        }
        if self.logical_block.checked_add(self.block_count).is_none()
            || self.physical_block.checked_add(self.block_count).is_none()
        {
            return Err(ExtentError::RangeOverflow);
        }
        Ok(())
    }

    /// Exclusive logical end block (`logical_block + block_count`).
    #[inline]
    pub const fn logical_end(&self) -> u64 {
        self.logical_block.saturating_add(self.block_count)
    }

    /// Exclusive physical end block (`physical_block + block_count`).
    #[inline]
    pub const fn physical_end(&self) -> u64 {
        self.physical_block.saturating_add(self.block_count)
    }

    /// Returns `true` if `logical_block` falls within `[self.logical_block, self.logical_end())`.
    #[inline]
    pub const fn contains_logical(&self, block: u64) -> bool {
        block >= self.logical_block && block < self.logical_end()
    }

    /// Translates `logical_block` to its physical block if covered by this extent.
    #[inline]
    pub const fn map_block(&self, logical_block: u64) -> Option<u64> {
        if self.contains_logical(logical_block) {
            Some(self.physical_block + (logical_block - self.logical_block))
        } else {
            None
        }
    }

    /// Returns `true` if `self` followed immediately by `next` can be coalesced
    /// into a single contiguous extent without changing flags or overflowing.
    #[inline]
    pub const fn can_coalesce_with(&self, next: &FileExtent) -> bool {
        if self.flags != next.flags {
            return false;
        }
        let Some(log_end) = self.logical_block.checked_add(self.block_count) else {
            return false;
        };
        let Some(phys_end) = self.physical_block.checked_add(self.block_count) else {
            return false;
        };
        if log_end != next.logical_block || phys_end != next.physical_block {
            return false;
        }
        let Some(total) = self.block_count.checked_add(next.block_count) else {
            return false;
        };
        self.logical_block.checked_add(total).is_some()
            && self.physical_block.checked_add(total).is_some()
    }
}

/// Result of a point lookup in [`ExtentBTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockMapping {
    /// Physical block corresponding to the queried logical block.
    pub physical_block: u64,
    /// Number of contiguous blocks remaining in this extent starting at the queried block.
    pub contiguous_blocks: u64,
    /// Flags of the covering extent.
    pub flags: u32,
}

/// Fragmentation and tree-shape telemetry for [`ExtentBTree`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FragmentationStats {
    /// Number of extents currently stored in the tree.
    pub extent_count: usize,
    /// Total number of mapped logical blocks across all extents.
    pub total_blocks: u64,
    /// Logical end of the highest mapped extent (`0` if empty).
    pub logical_span_blocks: u64,
    /// Total unmapped hole blocks within `[0, logical_span_blocks)`.
    pub hole_blocks: u64,
    /// Height of the B+Tree (`1` for a single root leaf).
    pub tree_height: usize,
    /// Total number of internal and leaf nodes in the B+Tree.
    pub node_count: usize,
    /// Average extent size in blocks (`0` if empty).
    pub avg_extent_blocks: u64,
    /// Fragmentation ratio in permille (`0..=1000`):
    /// `0` when completely contiguous (0 or 1 extent), `1000` when every mapped
    /// block is an isolated 1-block extent.
    pub fragmentation_permille: u32,
    /// Cumulative number of automatic adjacent coalescing merges performed.
    pub coalesced_merges: u64,
}

#[derive(Clone, Debug)]
struct LeafNode {
    extents: Vec<FileExtent>,
}

impl LeafNode {
    fn new() -> Self {
        Self {
            extents: Vec::with_capacity(MAX_LEAF_ENTRIES + 1),
        }
    }
}

#[derive(Clone, Debug)]
struct InternalNode {
    /// `keys[i]` is the minimum `logical_block` in `children[i + 1]`.
    keys: Vec<u64>,
    children: Vec<Box<Node>>,
}

impl InternalNode {
    fn new() -> Self {
        Self {
            keys: Vec::with_capacity(MAX_INTERNAL_KEYS + 1),
            children: Vec::with_capacity(MAX_INTERNAL_KEYS + 2),
        }
    }
}

#[derive(Clone, Debug)]
enum Node {
    Leaf(LeafNode),
    Internal(InternalNode),
}

impl Node {
    fn is_underflow(&self) -> bool {
        match self {
            Node::Leaf(l) => l.extents.len() < MIN_LEAF_ENTRIES,
            Node::Internal(i) => i.keys.len() < MIN_INTERNAL_KEYS,
        }
    }

    fn can_lend(&self) -> bool {
        match self {
            Node::Leaf(l) => l.extents.len() > MIN_LEAF_ENTRIES,
            Node::Internal(i) => i.keys.len() > MIN_INTERNAL_KEYS,
        }
    }

    fn min_extent(&self) -> Option<FileExtent> {
        let mut cur = self;
        loop {
            match cur {
                Node::Leaf(l) => return l.extents.first().copied(),
                Node::Internal(i) => cur = i.children.first()?.as_ref(),
            }
        }
    }

    fn max_extent(&self) -> Option<FileExtent> {
        let mut cur = self;
        loop {
            match cur {
                Node::Leaf(l) => return l.extents.last().copied(),
                Node::Internal(i) => cur = i.children.last()?.as_ref(),
            }
        }
    }

    fn min_key(&self) -> Option<u64> {
        self.min_extent().map(|e| e.logical_block)
    }

    fn lookup_extent(&self, logical_block: u64) -> Option<FileExtent> {
        let mut cur = self;
        loop {
            match cur {
                Node::Internal(internal) => {
                    let idx = match internal.keys.binary_search(&logical_block) {
                        Ok(i) => i + 1,
                        Err(i) => i,
                    };
                    cur = internal.children[idx].as_ref();
                }
                Node::Leaf(leaf) => {
                    return match leaf
                        .extents
                        .binary_search_by_key(&logical_block, |e| e.logical_block)
                    {
                        Ok(i) => Some(leaf.extents[i]),
                        Err(0) => None,
                        Err(i) => {
                            let cand = leaf.extents[i - 1];
                            if cand.contains_logical(logical_block) {
                                Some(cand)
                            } else {
                                None
                            }
                        }
                    };
                }
            }
        }
    }

    fn get_mut_by_key(&mut self, key: u64) -> Option<&mut FileExtent> {
        let mut cur = self;
        loop {
            match cur {
                Node::Internal(internal) => {
                    let idx = match internal.keys.binary_search(&key) {
                        Ok(i) => i + 1,
                        Err(i) => i,
                    };
                    cur = internal.children[idx].as_mut();
                }
                Node::Leaf(leaf) => {
                    return leaf
                        .extents
                        .binary_search_by_key(&key, |e| e.logical_block)
                        .ok()
                        .map(|i| &mut leaf.extents[i]);
                }
            }
        }
    }

    /// Returns the extent with the largest `logical_block < key`.
    fn predecessor(&self, key: u64) -> Option<FileExtent> {
        match self {
            Node::Leaf(leaf) => {
                let idx = match leaf.extents.binary_search_by_key(&key, |e| e.logical_block) {
                    Ok(i) | Err(i) => i,
                };
                if idx > 0 {
                    Some(leaf.extents[idx - 1])
                } else {
                    None
                }
            }
            Node::Internal(internal) => match internal.keys.binary_search(&key) {
                Ok(i) => internal.children[i].max_extent(),
                Err(i) => {
                    if let Some(found) = internal.children[i].predecessor(key) {
                        Some(found)
                    } else if i > 0 {
                        internal.children[i - 1].max_extent()
                    } else {
                        None
                    }
                }
            },
        }
    }

    /// Returns the extent with the smallest `logical_block > key`.
    fn successor(&self, key: u64) -> Option<FileExtent> {
        match self {
            Node::Leaf(leaf) => match leaf.extents.binary_search_by_key(&key, |e| e.logical_block) {
                Ok(i) => leaf.extents.get(i + 1).copied(),
                Err(i) => leaf.extents.get(i).copied(),
            },
            Node::Internal(internal) => match internal.keys.binary_search(&key) {
                Ok(i) => {
                    if let Some(found) = internal.children[i + 1].successor(key) {
                        Some(found)
                    } else if i + 2 < internal.children.len() {
                        internal.children[i + 2].min_extent()
                    } else {
                        None
                    }
                }
                Err(i) => {
                    if let Some(found) = internal.children[i].successor(key) {
                        Some(found)
                    } else if i + 1 < internal.children.len() {
                        internal.children[i + 1].min_extent()
                    } else {
                        None
                    }
                }
            },
        }
    }

    fn collect_range(&self, start: u64, end_u128: u128, out: &mut Vec<FileExtent>) {
        match self {
            Node::Leaf(leaf) => {
                let pos = match leaf.extents.binary_search_by_key(&start, |e| e.logical_block) {
                    Ok(i) => i,
                    Err(i) => i.saturating_sub(1),
                };
                for ext in &leaf.extents[pos..] {
                    if (ext.logical_block as u128) >= end_u128 {
                        break;
                    }
                    if (ext.logical_end() as u128) > (start as u128) {
                        out.push(*ext);
                    }
                }
            }
            Node::Internal(internal) => {
                let first_child = match internal.keys.binary_search(&start) {
                    Ok(i) => i + 1,
                    Err(i) => i,
                };
                for ci in first_child..internal.children.len() {
                    if ci > 0 && (internal.keys[ci - 1] as u128) >= end_u128 {
                        break;
                    }
                    internal.children[ci].collect_range(start, end_u128, out);
                }
            }
        }
    }

    fn collect_all(&self, out: &mut Vec<FileExtent>) {
        match self {
            Node::Leaf(leaf) => out.extend_from_slice(&leaf.extents),
            Node::Internal(internal) => {
                for child in &internal.children {
                    child.collect_all(out);
                }
            }
        }
    }

    /// Inserts a non-overlapping extent. If this node splits, returns
    /// `Some((promoted_key, right_node))`.
    fn insert_raw(&mut self, extent: FileExtent) -> Option<(u64, Box<Node>)> {
        match self {
            Node::Leaf(leaf) => {
                let idx = match leaf
                    .extents
                    .binary_search_by_key(&extent.logical_block, |e| e.logical_block)
                {
                    Ok(i) => {
                        leaf.extents[i] = extent;
                        return None;
                    }
                    Err(i) => i,
                };
                leaf.extents.insert(idx, extent);
                if leaf.extents.len() > MAX_LEAF_ENTRIES {
                    let mid = leaf.extents.len() / 2;
                    let right_extents = leaf.extents.split_off(mid);
                    let promoted_key = right_extents[0].logical_block;
                    let right_node = Box::new(Node::Leaf(LeafNode {
                        extents: right_extents,
                    }));
                    Some((promoted_key, right_node))
                } else {
                    None
                }
            }
            Node::Internal(internal) => {
                let ci = match internal.keys.binary_search(&extent.logical_block) {
                    Ok(i) => i + 1,
                    Err(i) => i,
                };
                let split = internal.children[ci].insert_raw(extent);
                if let Some((promoted_key, right_child)) = split {
                    internal.keys.insert(ci, promoted_key);
                    internal.children.insert(ci + 1, right_child);
                    if internal.keys.len() > MAX_INTERNAL_KEYS {
                        let mid = internal.keys.len() / 2;
                        let up_key = internal.keys[mid];
                        let right_keys = internal.keys.split_off(mid + 1);
                        internal.keys.pop(); // remove `up_key`
                        let right_children = internal.children.split_off(mid + 1);
                        let right_node = Box::new(Node::Internal(InternalNode {
                            keys: right_keys,
                            children: right_children,
                        }));
                        return Some((up_key, right_node));
                    }
                }
                None
            }
        }
    }

    /// Removes the extent with exact key `logical_block == key` and rebalances
    /// child underflows on the way back up.
    fn remove_by_key(&mut self, key: u64) -> Option<FileExtent> {
        match self {
            Node::Leaf(leaf) => leaf
                .extents
                .binary_search_by_key(&key, |e| e.logical_block)
                .ok()
                .map(|i| leaf.extents.remove(i)),
            Node::Internal(internal) => {
                let ci = match internal.keys.binary_search(&key) {
                    Ok(i) => i + 1,
                    Err(i) => i,
                };
                let removed = internal.children[ci].remove_by_key(key)?;
                if ci > 0 {
                    if let Some(mk) = internal.children[ci].min_key() {
                        internal.keys[ci - 1] = mk;
                    }
                }
                if internal.children[ci].is_underflow() {
                    rebalance_child(internal, ci);
                }
                Some(removed)
            }
        }
    }

    fn stats_walk(&self) -> (usize, usize) {
        match self {
            Node::Leaf(_) => (1, 1),
            Node::Internal(internal) => {
                let mut total_nodes = 1usize;
                let mut height = 0usize;
                for child in &internal.children {
                    let (ch, cn) = child.stats_walk();
                    if ch > height {
                        height = ch;
                    }
                    total_nodes += cn;
                }
                (height + 1, total_nodes)
            }
        }
    }

    fn verify(
        &self,
        is_root: bool,
        lower_bound: Option<u64>,
        upper_bound: Option<u64>,
    ) -> Result<(usize, usize, u64), &'static str> {
        match self {
            Node::Leaf(leaf) => {
                if !is_root && leaf.extents.len() < MIN_LEAF_ENTRIES {
                    return Err("non-root leaf underflow");
                }
                if leaf.extents.len() > MAX_LEAF_ENTRIES {
                    return Err("leaf overflow");
                }
                let mut prev_end: Option<u64> = None;
                let mut blocks: u64 = 0;
                for ext in &leaf.extents {
                    if ext.block_count == 0 {
                        return Err("zero-length extent in leaf");
                    }
                    if let Some(lo) = lower_bound {
                        if ext.logical_block < lo {
                            return Err("extent below lower bound");
                        }
                    }
                    if let Some(hi) = upper_bound {
                        if ext.logical_block >= hi {
                            return Err("extent at/above upper bound");
                        }
                    }
                    if let Some(pe) = prev_end {
                        if ext.logical_block < pe {
                            return Err("overlapping or unsorted extents in leaf");
                        }
                    }
                    prev_end = Some(ext.logical_end());
                    blocks = blocks.saturating_add(ext.block_count);
                }
                Ok((1, leaf.extents.len(), blocks))
            }
            Node::Internal(internal) => {
                if internal.children.len() != internal.keys.len() + 1 {
                    return Err("internal keys/children mismatch");
                }
                if !is_root && internal.keys.len() < MIN_INTERNAL_KEYS {
                    return Err("non-root internal underflow");
                }
                if is_root && internal.keys.is_empty() {
                    return Err("empty internal root");
                }
                if internal.keys.len() > MAX_INTERNAL_KEYS {
                    return Err("internal overflow");
                }
                for w in internal.keys.windows(2) {
                    if w[0] >= w[1] {
                        return Err("internal keys not strictly increasing");
                    }
                }
                let mut expected_height: Option<usize> = None;
                let mut total_extents = 0usize;
                let mut total_blocks = 0u64;
                for (i, child) in internal.children.iter().enumerate() {
                    let lo = if i == 0 {
                        lower_bound
                    } else {
                        Some(internal.keys[i - 1])
                    };
                    let hi = if i < internal.keys.len() {
                        Some(internal.keys[i])
                    } else {
                        upper_bound
                    };
                    let (ch, ce, cb) = child.verify(false, lo, hi)?;
                    match expected_height {
                        None => expected_height = Some(ch),
                        Some(eh) if eh != ch => return Err("unbalanced B+Tree leaf depths"),
                        _ => {}
                    }
                    total_extents += ce;
                    total_blocks = total_blocks.saturating_add(cb);
                }
                Ok((expected_height.unwrap_or(0) + 1, total_extents, total_blocks))
            }
        }
    }
}

fn rebalance_child(parent: &mut InternalNode, ci: usize) {
    // 1. Try borrowing from left sibling.
    if ci > 0 && parent.children[ci - 1].can_lend() {
        let (left_slice, right_slice) = parent.children.split_at_mut(ci);
        let left = left_slice[ci - 1].as_mut();
        let right = right_slice[0].as_mut();
        match (left, right) {
            (Node::Leaf(l), Node::Leaf(r)) => {
                if let Some(moved) = l.extents.pop() {
                    r.extents.insert(0, moved);
                    parent.keys[ci - 1] = r.extents[0].logical_block;
                }
            }
            (Node::Internal(l), Node::Internal(r)) => {
                if let (Some(moved_key), Some(moved_child)) = (l.keys.pop(), l.children.pop()) {
                    let sep = parent.keys[ci - 1];
                    r.keys.insert(0, sep);
                    r.children.insert(0, moved_child);
                    parent.keys[ci - 1] = moved_key;
                }
            }
            _ => {}
        }
        return;
    }

    // 2. Try borrowing from right sibling.
    if ci + 1 < parent.children.len() && parent.children[ci + 1].can_lend() {
        let (left_slice, right_slice) = parent.children.split_at_mut(ci + 1);
        let left = left_slice[ci].as_mut();
        let right = right_slice[0].as_mut();
        match (left, right) {
            (Node::Leaf(l), Node::Leaf(r)) => {
                let moved = r.extents.remove(0);
                l.extents.push(moved);
                parent.keys[ci] = r.extents[0].logical_block;
            }
            (Node::Internal(l), Node::Internal(r)) => {
                let moved_key = r.keys.remove(0);
                let moved_child = r.children.remove(0);
                let sep = parent.keys[ci];
                l.keys.push(sep);
                l.children.push(moved_child);
                parent.keys[ci] = moved_key;
            }
            _ => {}
        }
        return;
    }

    // 3. Merge with an adjacent sibling.
    let left_idx = if ci > 0 { ci - 1 } else { ci };
    let sep_key = parent.keys.remove(left_idx);
    let right_node = parent.children.remove(left_idx + 1);
    let left_node = parent.children[left_idx].as_mut();
    match (left_node, *right_node) {
        (Node::Leaf(l), Node::Leaf(mut r)) => {
            l.extents.append(&mut r.extents);
        }
        (Node::Internal(l), Node::Internal(mut r)) => {
            l.keys.push(sep_key);
            l.keys.append(&mut r.keys);
            l.children.append(&mut r.children);
        }
        _ => {}
    }
}

/// Cache-friendly B+Tree extent map for a single file.
#[derive(Clone, Debug)]
pub struct ExtentBTree {
    root: Box<Node>,
    extent_count: usize,
    total_blocks: u64,
    coalesced_merges: u64,
}

impl Default for ExtentBTree {
    fn default() -> Self {
        Self::new()
    }
}

impl ExtentBTree {
    /// Creates an empty B+Tree extent map.
    pub fn new() -> Self {
        Self {
            root: Box::new(Node::Leaf(LeafNode::new())),
            extent_count: 0,
            total_blocks: 0,
            coalesced_merges: 0,
        }
    }

    /// Returns the number of extents currently stored in the tree.
    #[inline]
    pub const fn len(&self) -> usize {
        self.extent_count
    }

    /// Returns `true` if the file has no mapped extents.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.extent_count == 0
    }

    /// Returns the total number of mapped logical blocks.
    #[inline]
    pub const fn total_blocks(&self) -> u64 {
        self.total_blocks
    }

    /// Looks up the extent covering `logical_block` in $O(\log N)$ time.
    #[inline]
    pub fn lookup_extent(&self, logical_block: u64) -> Option<FileExtent> {
        self.root.lookup_extent(logical_block)
    }

    /// Translates `logical_block` to its physical block and remaining contiguous
    /// run length in $O(\log N)$ time. Returns `None` for unmapped holes.
    #[inline]
    pub fn lookup(&self, logical_block: u64) -> Option<BlockMapping> {
        let ext = self.root.lookup_extent(logical_block)?;
        let offset = logical_block - ext.logical_block;
        Some(BlockMapping {
            physical_block: ext.physical_block + offset,
            contiguous_blocks: ext.block_count - offset,
            flags: ext.flags,
        })
    }

    /// Returns all extents overlapping `[start_block, start_block + block_count)`
    /// in ascending `logical_block` order.
    pub fn lookup_range(&self, start_block: u64, block_count: u64) -> Vec<FileExtent> {
        let mut out = Vec::new();
        if block_count == 0 {
            return out;
        }
        let end_u128 = (start_block as u128) + (block_count as u128);
        self.root.collect_range(start_block, end_u128, &mut out);
        out
    }

    /// Returns all extents in ascending `logical_block` order.
    pub fn extents(&self) -> Vec<FileExtent> {
        let mut out = Vec::with_capacity(self.extent_count);
        self.root.collect_all(&mut out);
        out
    }

    /// Inserts `extent`, overwriting any overlapping logical range and
    /// automatically coalescing with adjacent physically-and-logically
    /// contiguous extents that share the same `flags`.
    pub fn insert(&mut self, extent: FileExtent) -> Result<(), ExtentError> {
        extent.validate()?;

        // Clear any existing mappings in [extent.logical_block, extent.logical_end()).
        let _ = self.punch_hole(extent.logical_block, extent.block_count);

        let prev = self.root.predecessor(extent.logical_block);
        let next = self.root.successor(extent.logical_block);

        let coalesce_prev = prev.is_some_and(|p| p.can_coalesce_with(&extent));
        let coalesce_next = next.is_some_and(|n| extent.can_coalesce_with(&n));

        match (coalesce_prev, coalesce_next) {
            (true, true) => {
                let p = prev.unwrap();
                let n = next.unwrap();
                let combined_count = p
                    .block_count
                    .checked_add(extent.block_count)
                    .and_then(|v| v.checked_add(n.block_count));
                if let Some(new_count) = combined_count {
                    if p.logical_block.checked_add(new_count).is_some()
                        && p.physical_block.checked_add(new_count).is_some()
                    {
                        let _ = self.remove_raw(n.logical_block);
                        if let Some(prev_mut) = self.root.get_mut_by_key(p.logical_block) {
                            prev_mut.block_count = new_count;
                        }
                        self.total_blocks = self
                            .total_blocks
                            .saturating_add(extent.block_count)
                            .saturating_add(n.block_count);
                        self.coalesced_merges = self.coalesced_merges.saturating_add(2);
                        return Ok(());
                    }
                }
                // Fallback if combined length overflows u64: coalesce with prev only.
                if let Some(prev_mut) = self.root.get_mut_by_key(p.logical_block) {
                    prev_mut.block_count += extent.block_count;
                }
                self.total_blocks = self.total_blocks.saturating_add(extent.block_count);
                self.coalesced_merges = self.coalesced_merges.saturating_add(1);
                Ok(())
            }
            (true, false) => {
                let p = prev.unwrap();
                if let Some(prev_mut) = self.root.get_mut_by_key(p.logical_block) {
                    prev_mut.block_count += extent.block_count;
                }
                self.total_blocks = self.total_blocks.saturating_add(extent.block_count);
                self.coalesced_merges = self.coalesced_merges.saturating_add(1);
                Ok(())
            }
            (false, true) => {
                let n = next.unwrap();
                let _ = self.remove_raw(n.logical_block);
                let merged = FileExtent {
                    logical_block: extent.logical_block,
                    physical_block: extent.physical_block,
                    block_count: extent.block_count + n.block_count,
                    flags: extent.flags,
                };
                self.insert_raw(merged);
                self.coalesced_merges = self.coalesced_merges.saturating_add(1);
                Ok(())
            }
            (false, false) => {
                self.insert_raw(extent);
                Ok(())
            }
        }
    }

    /// Explicitly splits the extent covering `split_logical_block` into two
    /// adjacent extents at `split_logical_block` (without re-coalescing).
    ///
    /// Returns `Ok(true)` if an extent was split, or `Ok(false)` if
    /// `split_logical_block` is in a hole or already on an extent boundary.
    pub fn split_extent(&mut self, split_logical_block: u64) -> Result<bool, ExtentError> {
        let Some(ext) = self.root.lookup_extent(split_logical_block) else {
            return Ok(false);
        };
        if split_logical_block == ext.logical_block {
            return Ok(false);
        }
        let left_count = split_logical_block - ext.logical_block;
        let right_count = ext.block_count - left_count;
        let right = FileExtent {
            logical_block: split_logical_block,
            physical_block: ext.physical_block + left_count,
            block_count: right_count,
            flags: ext.flags,
        };
        right.validate()?;

        if let Some(ext_mut) = self.root.get_mut_by_key(ext.logical_block) {
            ext_mut.block_count = left_count;
        }
        // Adjust total_blocks before insert_raw adds right.block_count back.
        self.total_blocks = self.total_blocks.saturating_sub(right_count);
        self.insert_raw(right);
        Ok(true)
    }

    /// Punches a hole over `[start_block, start_block + block_count)`, removing,
    /// trimming, or splitting any overlapping extents.
    ///
    /// Returns the number of mapped blocks freed.
    pub fn punch_hole(&mut self, start_block: u64, block_count: u64) -> u64 {
        if block_count == 0 || self.extent_count == 0 {
            return 0;
        }
        let hole_start = start_block as u128;
        let hole_end = (start_block as u128) + (block_count as u128);
        let overlapping = self.lookup_range(start_block, block_count);
        let mut freed: u64 = 0;

        for ext in overlapping {
            let ext_start = ext.logical_block as u128;
            let ext_end = ext.logical_end() as u128;

            if ext_start >= hole_start && ext_end <= hole_end {
                // Entire extent lies inside the hole.
                if let Some(removed) = self.remove_raw(ext.logical_block) {
                    freed = freed.saturating_add(removed.block_count);
                }
            } else if ext_start < hole_start && ext_end > hole_end {
                // Hole cuts the middle of this extent -> split into left + right.
                let left_len = (hole_start - ext_start) as u64;
                let hole_len = (hole_end - hole_start) as u64;
                let right_offset = (hole_end - ext_start) as u64;
                let right_len = (ext_end - hole_end) as u64;

                if let Some(ext_mut) = self.root.get_mut_by_key(ext.logical_block) {
                    ext_mut.block_count = left_len;
                }
                self.total_blocks = self
                    .total_blocks
                    .saturating_sub(hole_len.saturating_add(right_len));

                let right = FileExtent {
                    logical_block: hole_end as u64,
                    physical_block: ext.physical_block + right_offset,
                    block_count: right_len,
                    flags: ext.flags,
                };
                self.insert_raw(right);
                freed = freed.saturating_add(hole_len);
            } else if ext_start < hole_start {
                // Trim right tail of extent.
                let new_len = (hole_start - ext_start) as u64;
                let trimmed = ext.block_count - new_len;
                if let Some(ext_mut) = self.root.get_mut_by_key(ext.logical_block) {
                    ext_mut.block_count = new_len;
                }
                self.total_blocks = self.total_blocks.saturating_sub(trimmed);
                freed = freed.saturating_add(trimmed);
            } else {
                // Trim left head of extent (key changes -> remove + reinsert).
                let trimmed = (hole_end - ext_start) as u64;
                let remaining = ext.block_count - trimmed;
                let _ = self.remove_raw(ext.logical_block);
                let shifted = FileExtent {
                    logical_block: hole_end as u64,
                    physical_block: ext.physical_block + trimmed,
                    block_count: remaining,
                    flags: ext.flags,
                };
                self.insert_raw(shifted);
                freed = freed.saturating_add(trimmed);
            }
        }

        freed
    }

    /// Truncates the file to `new_block_count` logical blocks, freeing all
    /// mapped blocks at `logical_block >= new_block_count`.
    ///
    /// Returns the number of mapped blocks freed.
    pub fn truncate(&mut self, new_block_count: u64) -> u64 {
        let Some(last) = self.root.max_extent() else {
            return 0;
        };
        let span = last.logical_end();
        if span <= new_block_count {
            return 0;
        }
        self.punch_hole(new_block_count, span - new_block_count)
    }

    /// Computes fragmentation ratio and B+Tree structural statistics.
    pub fn fragmentation_stats(&self) -> FragmentationStats {
        let (tree_height, node_count) = self.root.stats_walk();
        let logical_span_blocks = self
            .root
            .max_extent()
            .map(|e| e.logical_end())
            .unwrap_or(0);
        let hole_blocks = logical_span_blocks.saturating_sub(self.total_blocks);
        let avg_extent_blocks = if self.extent_count == 0 {
            0
        } else {
            self.total_blocks / (self.extent_count as u64)
        };
        let fragmentation_permille = if self.extent_count <= 1 || self.total_blocks <= 1 {
            0
        } else {
            let excess = (self.extent_count as u128) - 1;
            let max_excess = (self.total_blocks as u128) - 1;
            ((excess * 1000) / max_excess).min(1000) as u32
        };

        FragmentationStats {
            extent_count: self.extent_count,
            total_blocks: self.total_blocks,
            logical_span_blocks,
            hole_blocks,
            tree_height,
            node_count,
            avg_extent_blocks,
            fragmentation_permille,
            coalesced_merges: self.coalesced_merges,
        }
    }

    /// Verifies all B+Tree structural invariants (balanced depth, key ordering,
    /// node occupancy bounds, non-overlapping extents, and cached counters).
    pub fn verify_invariants(&self) -> Result<(), &'static str> {
        let (_height, count, blocks) = self.root.verify(true, None, None)?;
        if count != self.extent_count {
            return Err("cached extent_count mismatch");
        }
        if blocks != self.total_blocks {
            return Err("cached total_blocks mismatch");
        }
        Ok(())
    }

    fn insert_raw(&mut self, extent: FileExtent) {
        if let Some((promoted_key, right_child)) = self.root.insert_raw(extent) {
            let old_root = core::mem::replace(
                &mut self.root,
                Box::new(Node::Leaf(LeafNode::new())),
            );
            let mut new_root = InternalNode::new();
            new_root.keys.push(promoted_key);
            new_root.children.push(old_root);
            new_root.children.push(right_child);
            self.root = Box::new(Node::Internal(new_root));
        }
        self.extent_count += 1;
        self.total_blocks = self.total_blocks.saturating_add(extent.block_count);
    }

    fn remove_raw(&mut self, key: u64) -> Option<FileExtent> {
        let removed = self.root.remove_by_key(key)?;
        self.extent_count -= 1;
        self.total_blocks = self.total_blocks.saturating_sub(removed.block_count);

        // Collapse empty internal root if all children merged into one.
        let should_collapse = match self.root.as_ref() {
            Node::Internal(i) => i.keys.is_empty() && i.children.len() == 1,
            Node::Leaf(_) => false,
        };
        if should_collapse {
            let old = core::mem::replace(
                &mut self.root,
                Box::new(Node::Leaf(LeafNode::new())),
            );
            if let Node::Internal(mut i) = *old {
                self.root = i.children.pop().unwrap();
            }
        }
        Some(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn btree_ologn_lookup_across_multi_level_splits() {
        let mut tree = ExtentBTree::new();
        // Insert 400 non-coalescable extents (discontiguous physical blocks) in
        // pseudo-shuffled order to force repeated leaf and internal node splits.
        let count: u64 = 400;
        for step in 0..count {
            let i = (step * 73) % count; // gcd(73, 400) == 1 -> full permutation
            let ext = FileExtent::new(i * 4, 100_000 + i * 17, 4, EXTENT_FLAG_NONE);
            tree.insert(ext).expect("insert");
        }

        tree.verify_invariants().expect("invariants valid after splits");
        let stats = tree.fragmentation_stats();
        assert_eq!(stats.extent_count, count as usize);
        assert_eq!(stats.total_blocks, count * 4);
        assert!(
            stats.tree_height >= 3,
            "400 extents with order 16 must produce height >= 3, got {}",
            stats.tree_height
        );

        // Verify every single logical block maps to its exact physical block.
        for i in 0..count {
            for off in 0..4u64 {
                let lb = i * 4 + off;
                let m = tree.lookup(lb).expect("mapped block");
                assert_eq!(m.physical_block, 100_000 + i * 17 + off);
                assert_eq!(m.contiguous_blocks, 4 - off);
            }
        }
        assert!(tree.lookup(count * 4).is_none());
    }

    #[test]
    fn automatic_adjacent_extent_coalescing_left_right_and_bridge() {
        let mut tree = ExtentBTree::new();

        // Insert [0..10) -> phys [100..110)
        tree.insert(FileExtent::new(0, 100, 10, EXTENT_FLAG_COMPRESSED))
            .unwrap();
        // Insert [20..30) -> phys [120..130) (gap at [10..20))
        tree.insert(FileExtent::new(20, 120, 10, EXTENT_FLAG_COMPRESSED))
            .unwrap();
        assert_eq!(tree.len(), 2);

        // Insert right-coalescing [15..20) -> phys [115..120): merges with [20..30) -> [15..30).
        tree.insert(FileExtent::new(15, 115, 5, EXTENT_FLAG_COMPRESSED))
            .unwrap();
        assert_eq!(tree.len(), 2);
        assert_eq!(
            tree.lookup_extent(15),
            Some(FileExtent::new(15, 115, 15, EXTENT_FLAG_COMPRESSED))
        );

        // Insert bridging extent [10..15) -> phys [110..115): merges BOTH sides into [0..30)!
        tree.insert(FileExtent::new(10, 110, 5, EXTENT_FLAG_COMPRESSED))
            .unwrap();
        assert_eq!(tree.len(), 1);
        assert_eq!(
            tree.lookup_extent(0),
            Some(FileExtent::new(0, 100, 30, EXTENT_FLAG_COMPRESSED))
        );

        // Appending contiguous [30..40) with DIFFERENT flags must NOT coalesce.
        tree.insert(FileExtent::new(30, 130, 10, EXTENT_FLAG_ENCRYPTED))
            .unwrap();
        assert_eq!(tree.len(), 2);

        // Appending logically contiguous [40..50) with DISCONTIGUOUS physical block must NOT coalesce.
        tree.insert(FileExtent::new(40, 500, 10, EXTENT_FLAG_ENCRYPTED))
            .unwrap();
        assert_eq!(tree.len(), 3);

        tree.verify_invariants().expect("invariants valid");
        let stats = tree.fragmentation_stats();
        assert_eq!(stats.coalesced_merges, 3); // 1 right-merge + 2 bridge-merges
        assert_eq!(stats.total_blocks, 50);
    }

    #[test]
    fn split_punch_hole_and_truncate_preserve_mappings_and_invariants() {
        let mut tree = ExtentBTree::new();
        tree.insert(FileExtent::new(0, 1000, 100, EXTENT_FLAG_NONE))
            .unwrap();

        // Explicit split at block 40 -> [0..40) and [40..100).
        assert_eq!(tree.split_extent(40).unwrap(), true);
        assert_eq!(tree.split_extent(40).unwrap(), false); // already boundary
        assert_eq!(tree.len(), 2);
        assert_eq!(tree.lookup(39).unwrap().physical_block, 1039);
        assert_eq!(tree.lookup(40).unwrap().physical_block, 1040);

        // Punch hole in the middle of [40..100): [50..70) -> splits into [40..50) and [70..100).
        let freed = tree.punch_hole(50, 20);
        assert_eq!(freed, 20);
        assert_eq!(tree.len(), 3);
        assert_eq!(tree.total_blocks(), 80);
        assert!(tree.lookup(50).is_none());
        assert!(tree.lookup(69).is_none());
        assert_eq!(tree.lookup(49).unwrap().physical_block, 1049);
        assert_eq!(tree.lookup(70).unwrap().physical_block, 1070);

        // Punch hole spanning across multiple extents: [35..75) trims [0..40) -> [0..35),
        // drops [40..50) (10 blocks), and trims [70..100) -> [75..100) (5 blocks).
        // Total freed = 5 + 10 + 5 = 20 blocks.
        let freed2 = tree.punch_hole(35, 40);
        assert_eq!(freed2, 20);
        assert_eq!(tree.len(), 2);
        assert_eq!(tree.total_blocks(), 60);
        assert_eq!(tree.lookup_extent(0), Some(FileExtent::new(0, 1000, 35, 0)));
        assert_eq!(tree.lookup_extent(75), Some(FileExtent::new(75, 1075, 25, 0)));

        // Truncate to 80 blocks: trims [75..100) -> [75..80) (frees 20 blocks).
        let trunc_freed = tree.truncate(80);
        assert_eq!(trunc_freed, 20);
        assert_eq!(tree.total_blocks(), 40);
        assert!(tree.lookup(80).is_none());
        assert_eq!(tree.lookup(79).unwrap().physical_block, 1079);

        // Truncate to 0: frees remaining 40 blocks and leaves empty tree.
        assert_eq!(tree.truncate(0), 40);
        assert!(tree.is_empty());
        assert_eq!(tree.total_blocks(), 0);
        tree.verify_invariants().expect("invariants valid after truncate");
    }

    #[test]
    fn heavy_delete_and_truncate_rebalances_multi_level_tree() {
        let mut tree = ExtentBTree::new();
        for i in 0..300u64 {
            tree.insert(FileExtent::new(i * 2, 10_000 + i * 11, 2, 0))
                .unwrap();
        }
        tree.verify_invariants().unwrap();
        assert!(tree.fragmentation_stats().tree_height >= 3);

        // Punch holes through 250 extents in the middle to trigger borrow/merge cascades.
        let freed = tree.punch_hole(40, 500);
        assert_eq!(freed, 500);
        tree.verify_invariants().expect("invariants valid after mass delete");
        assert_eq!(tree.len(), 50);

        // Truncate down to 10 blocks -> collapses back to height 1 root leaf.
        let _ = tree.truncate(10);
        tree.verify_invariants().expect("invariants valid after collapse");
        assert_eq!(tree.fragmentation_stats().tree_height, 1);
        assert_eq!(tree.len(), 5);
        assert_eq!(tree.total_blocks(), 10);
    }

    #[test]
    fn fragmentation_stats_reflects_contiguous_vs_fragmented_layouts() {
        let mut contiguous = ExtentBTree::new();
        for i in 0..100u64 {
            contiguous.insert(FileExtent::new(i, 500 + i, 1, 0)).unwrap();
        }
        let c_stats = contiguous.fragmentation_stats();
        assert_eq!(c_stats.extent_count, 1);
        assert_eq!(c_stats.total_blocks, 100);
        assert_eq!(c_stats.hole_blocks, 0);
        assert_eq!(c_stats.fragmentation_permille, 0);
        assert_eq!(c_stats.coalesced_merges, 99);

        let mut fragmented = ExtentBTree::new();
        for i in 0..100u64 {
            // Physically discontiguous 1-block extents with 1-block holes between them.
            fragmented
                .insert(FileExtent::new(i * 2, 10_000 + i * 7, 1, 0))
                .unwrap();
        }
        let f_stats = fragmented.fragmentation_stats();
        assert_eq!(f_stats.extent_count, 100);
        assert_eq!(f_stats.total_blocks, 100);
        assert_eq!(f_stats.logical_span_blocks, 199);
        assert_eq!(f_stats.hole_blocks, 99);
        assert_eq!(f_stats.fragmentation_permille, 1000);
        assert_eq!(f_stats.avg_extent_blocks, 1);
    }

    #[test]
    fn rejects_zero_length_and_overflowing_extents() {
        let mut tree = ExtentBTree::new();
        assert_eq!(
            tree.insert(FileExtent::new(0, 0, 0, 0)),
            Err(ExtentError::ZeroLength)
        );
        assert_eq!(
            tree.insert(FileExtent::new(u64::MAX - 2, 0, 5, 0)),
            Err(ExtentError::RangeOverflow)
        );
        assert_eq!(
            tree.insert(FileExtent::new(0, u64::MAX - 2, 5, 0)),
            Err(ExtentError::RangeOverflow)
        );
        assert!(tree.is_empty());
    }
}
