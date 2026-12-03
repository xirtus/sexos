// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust `#![no_std]` CoW snapshot tree differ and incremental send/receive
//! stream codec for `sexfiles`.
//!
//! Design properties:
//! - Models immutable Copy-on-Write filesystem snapshots ([`SnapshotTree`])
//!   with per-inode metadata and normalized, non-overlapping byte extents.
//! - Computes minimal extent-level deltas ([`diff_snapshots`]) between a base
//!   and target snapshot, skipping unchanged CoW byte ranges and trimming
//!   identical leading/trailing bytes within modified extents.
//! - Encodes and decodes self-describing incremental send streams
//!   ([`encode_send_stream`], [`decode_send_stream`]) suitable for Time-Machine
//!   / ZFS-send style replication over X9.
//! - Protects every stream with dual integrity verification: fast FNV-1a 64-bit
//!   header/stream checksums plus a pure-Rust SHA-256 cryptographic digest.
//! - Applies streams atomically ([`apply_send_stream`]) onto a base snapshot
//!   so corrupted or mismatched streams never mutate the caller's state.

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// Stream wire magic (`"SXSD"` — SexFiles Snapshot Diff).
pub const SEND_STREAM_MAGIC: [u8; 4] = *b"SXSD";
/// Current wire format version.
pub const SEND_STREAM_VERSION: u16 = 1;
/// Header flag indicating dual FNV-1a + SHA-256 stream integrity trailer.
pub const STREAM_FLAG_INTEGRITY_DUAL: u16 = 1 << 0;
/// Encoded header size in bytes.
pub const STREAM_HEADER_LEN: usize = 48;
/// Encoded trailer size in bytes (`u64` FNV-1a + `[u8; 32]` SHA-256).
pub const STREAM_TRAILER_LEN: usize = 40;

const OP_TAG_CREATE_INODE: u8 = 1;
const OP_TAG_DELETE_INODE: u8 = 2;
const OP_TAG_RENAME_INODE: u8 = 3;
const OP_TAG_WRITE_EXTENT: u8 = 4;
const OP_TAG_PUNCH_HOLE: u8 = 5;
const OP_TAG_SET_META: u8 = 6;

const KIND_TAG_FILE: u8 = 1;
const KIND_TAG_DIRECTORY: u8 = 2;
const KIND_TAG_SYMLINK: u8 = 3;

const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Unique inode identifier within a [`SnapshotTree`].
pub type InodeId = u64;

/// Inode file type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InodeKind {
    File,
    Directory,
    Symlink,
}

impl InodeKind {
    const fn to_tag(self) -> u8 {
        match self {
            Self::File => KIND_TAG_FILE,
            Self::Directory => KIND_TAG_DIRECTORY,
            Self::Symlink => KIND_TAG_SYMLINK,
        }
    }

    const fn from_tag(tag: u8) -> Result<Self, SnapshotDiffError> {
        match tag {
            KIND_TAG_FILE => Ok(Self::File),
            KIND_TAG_DIRECTORY => Ok(Self::Directory),
            KIND_TAG_SYMLINK => Ok(Self::Symlink),
            other => Err(SnapshotDiffError::InvalidInodeKind(other)),
        }
    }
}

/// Inode metadata tracked across snapshots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InodeMeta {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub mtime_ns: u64,
    pub flags: u32,
}

/// Errors returned by snapshot diffing, stream encoding/decoding, or apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotDiffError {
    InvalidMagic,
    UnsupportedVersion(u16),
    TruncatedStream,
    TrailingBytes,
    HeaderChecksumMismatch,
    Fnv1aChecksumMismatch,
    Sha256ChecksumMismatch,
    InvalidOpTag(u8),
    InvalidInodeKind(u8),
    InvalidUtf8,
    OpCountMismatch,
    BaseSnapshotMismatch { expected: u64, actual: u64 },
    InodeNotFound(InodeId),
    InodeAlreadyExists(InodeId),
    OffsetOverflow,
    PayloadTooLarge,
}

/// A single inode within a [`SnapshotTree`].
///
/// Extents are maintained in normalized form: sorted by logical byte offset,
/// non-empty, non-overlapping, and coalesced whenever two extents are adjacent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotInode {
    pub id: InodeId,
    pub parent: InodeId,
    pub name: String,
    pub kind: InodeKind,
    pub meta: InodeMeta,
    pub extents: BTreeMap<u64, Vec<u8>>,
}

impl SnapshotInode {
    /// Creates an empty inode with no extents.
    pub fn new(
        id: InodeId,
        parent: InodeId,
        name: impl Into<String>,
        kind: InodeKind,
        meta: InodeMeta,
    ) -> Self {
        Self {
            id,
            parent,
            name: name.into(),
            kind,
            meta,
            extents: BTreeMap::new(),
        }
    }

    /// Writes `data` at logical byte `offset`, splitting/overwriting any
    /// overlapping extents and coalescing adjacent extents.
    pub fn write_extent(&mut self, offset: u64, data: &[u8]) -> Result<(), SnapshotDiffError> {
        if data.is_empty() {
            return Ok(());
        }
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or(SnapshotDiffError::OffsetOverflow)?;

        self.punch_hole(offset, data.len() as u64)?;
        self.extents.insert(offset, data.to_vec());
        self.coalesce_around(offset, end);
        Ok(())
    }

    /// Punches a sparse hole over `[offset, offset + len)`, trimming or
    /// splitting any overlapping extents.
    pub fn punch_hole(&mut self, offset: u64, len: u64) -> Result<(), SnapshotDiffError> {
        if len == 0 {
            return Ok(());
        }
        let hole_end = offset
            .checked_add(len)
            .ok_or(SnapshotDiffError::OffsetOverflow)?;

        let overlapping: Vec<u64> = self
            .extents
            .iter()
            .filter_map(|(&ext_start, ext_data)| {
                let ext_end = ext_start.saturating_add(ext_data.len() as u64);
                if ext_end > offset && ext_start < hole_end {
                    Some(ext_start)
                } else {
                    None
                }
            })
            .collect();

        for ext_start in overlapping {
            if let Some(ext_data) = self.extents.remove(&ext_start) {
                let ext_end = ext_start + ext_data.len() as u64;
                if ext_start < offset {
                    let prefix_len = (offset - ext_start) as usize;
                    self.extents
                        .insert(ext_start, ext_data[..prefix_len].to_vec());
                }
                if ext_end > hole_end {
                    let suffix_off = (hole_end - ext_start) as usize;
                    self.extents
                        .insert(hole_end, ext_data[suffix_off..].to_vec());
                }
            }
        }
        Ok(())
    }

    /// Returns the total stored (non-hole) byte count across all extents.
    pub fn allocated_bytes(&self) -> u64 {
        self.extents
            .values()
            .fold(0u64, |acc, v| acc.saturating_add(v.len() as u64))
    }

    /// Reads the byte slice covering `[start, end)` if fully covered by a
    /// single normalized extent.
    fn slice_covered(&self, start: u64, end: u64) -> Option<&[u8]> {
        let (&ext_start, ext_data) = self.extents.range(..=start).next_back()?;
        let ext_end = ext_start.checked_add(ext_data.len() as u64)?;
        if end <= ext_end {
            let rel_start = (start - ext_start) as usize;
            let rel_end = (end - ext_start) as usize;
            Some(&ext_data[rel_start..rel_end])
        } else {
            None
        }
    }

    /// Coalesces any extents immediately adjacent to `[offset, end)`.
    fn coalesce_around(&mut self, offset: u64, end: u64) {
        // Merge with immediate predecessor if contiguous.
        let mut cur_start = offset;
        if let Some((&prev_start, prev_data)) = self.extents.range(..offset).next_back() {
            if prev_start.saturating_add(prev_data.len() as u64) == offset {
                if let Some(cur_data) = self.extents.remove(&offset) {
                    if let Some(prev_mut) = self.extents.get_mut(&prev_start) {
                        prev_mut.extend_from_slice(&cur_data);
                    }
                    cur_start = prev_start;
                }
            }
        }
        // Merge with immediate successor if contiguous.
        if let Some(next_data) = self.extents.remove(&end) {
            if let Some(cur_mut) = self.extents.get_mut(&cur_start) {
                cur_mut.extend_from_slice(&next_data);
            }
        }
    }
}

/// Immutable point-in-time CoW snapshot tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotTree {
    pub snapshot_id: u64,
    pub generation: u64,
    pub inodes: BTreeMap<InodeId, SnapshotInode>,
}

impl SnapshotTree {
    /// Creates an empty snapshot tree with the given ID and generation.
    pub fn new(snapshot_id: u64, generation: u64) -> Self {
        Self {
            snapshot_id,
            generation,
            inodes: BTreeMap::new(),
        }
    }

    /// Inserts an inode into the tree. Returns an error if the ID already exists.
    pub fn insert_inode(&mut self, inode: SnapshotInode) -> Result<(), SnapshotDiffError> {
        if self.inodes.contains_key(&inode.id) {
            return Err(SnapshotDiffError::InodeAlreadyExists(inode.id));
        }
        self.inodes.insert(inode.id, inode);
        Ok(())
    }

    /// Returns a shared reference to an inode by ID.
    pub fn get_inode(&self, id: InodeId) -> Option<&SnapshotInode> {
        self.inodes.get(&id)
    }

    /// Returns a mutable reference to an inode by ID.
    pub fn get_inode_mut(&mut self, id: InodeId) -> Option<&mut SnapshotInode> {
        self.inodes.get_mut(&id)
    }

    /// Removes an inode by ID.
    pub fn remove_inode(&mut self, id: InodeId) -> Result<SnapshotInode, SnapshotDiffError> {
        self.inodes
            .remove(&id)
            .ok_or(SnapshotDiffError::InodeNotFound(id))
    }

    /// Writes an extent to an existing inode.
    pub fn write_extent(
        &mut self,
        id: InodeId,
        offset: u64,
        data: &[u8],
    ) -> Result<(), SnapshotDiffError> {
        let inode = self
            .inodes
            .get_mut(&id)
            .ok_or(SnapshotDiffError::InodeNotFound(id))?;
        inode.write_extent(offset, data)
    }

    /// Punches a hole in an existing inode.
    pub fn punch_hole(
        &mut self,
        id: InodeId,
        offset: u64,
        len: u64,
    ) -> Result<(), SnapshotDiffError> {
        let inode = self
            .inodes
            .get_mut(&id)
            .ok_or(SnapshotDiffError::InodeNotFound(id))?;
        inode.punch_hole(offset, len)
    }

    /// Renames or reparents an existing inode.
    pub fn rename_inode(
        &mut self,
        id: InodeId,
        new_parent: InodeId,
        new_name: impl Into<String>,
    ) -> Result<(), SnapshotDiffError> {
        let inode = self
            .inodes
            .get_mut(&id)
            .ok_or(SnapshotDiffError::InodeNotFound(id))?;
        inode.parent = new_parent;
        inode.name = new_name.into();
        Ok(())
    }

    /// Updates metadata on an existing inode.
    pub fn set_meta(&mut self, id: InodeId, meta: InodeMeta) -> Result<(), SnapshotDiffError> {
        let inode = self
            .inodes
            .get_mut(&id)
            .ok_or(SnapshotDiffError::InodeNotFound(id))?;
        inode.meta = meta;
        Ok(())
    }

    /// Computes a canonical SHA-256 digest of the entire snapshot tree state.
    pub fn tree_sha256(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(&self.snapshot_id.to_le_bytes());
        h.update(&self.generation.to_le_bytes());
        h.update(&(self.inodes.len() as u64).to_le_bytes());
        for inode in self.inodes.values() {
            h.update(&inode.id.to_le_bytes());
            h.update(&inode.parent.to_le_bytes());
            h.update(&[inode.kind.to_tag()]);
            h.update(&(inode.name.len() as u32).to_le_bytes());
            h.update(inode.name.as_bytes());
            encode_meta_into_hasher(&mut h, &inode.meta);
            h.update(&(inode.extents.len() as u64).to_le_bytes());
            for (&off, data) in &inode.extents {
                h.update(&off.to_le_bytes());
                h.update(&(data.len() as u64).to_le_bytes());
                h.update(data);
            }
        }
        h.finalize()
    }
}

/// Minimal incremental delta operation between two CoW snapshots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotDiffOp {
    CreateInode {
        inode: InodeId,
        parent: InodeId,
        name: String,
        kind: InodeKind,
        meta: InodeMeta,
    },
    DeleteInode {
        inode: InodeId,
    },
    RenameInode {
        inode: InodeId,
        new_parent: InodeId,
        new_name: String,
    },
    WriteExtent {
        inode: InodeId,
        offset: u64,
        data: Vec<u8>,
    },
    PunchHole {
        inode: InodeId,
        offset: u64,
        len: u64,
    },
    SetMeta {
        inode: InodeId,
        meta: InodeMeta,
    },
}

/// Decoded and verified incremental send stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedSendStream {
    pub version: u16,
    pub flags: u16,
    pub base_snapshot_id: u64,
    pub target_snapshot_id: u64,
    pub target_generation: u64,
    pub payload_fnv1a: u64,
    pub stream_sha256: [u8; 32],
    pub ops: Vec<SnapshotDiffOp>,
}

/// Computes the minimal extent-level delta required to transform `base` into
/// `target`.
pub fn diff_snapshots(base: &SnapshotTree, target: &SnapshotTree) -> Vec<SnapshotDiffOp> {
    let mut ops = Vec::new();

    // 1. Delete inodes absent from target (reverse ID order for determinism).
    for &id in base.inodes.keys().rev() {
        if !target.inodes.contains_key(&id) {
            ops.push(SnapshotDiffOp::DeleteInode { inode: id });
        }
    }

    // 2. Create new inodes or diff existing inodes in ascending ID order.
    for (&id, target_inode) in &target.inodes {
        match base.inodes.get(&id) {
            None => {
                ops.push(SnapshotDiffOp::CreateInode {
                    inode: id,
                    parent: target_inode.parent,
                    name: target_inode.name.clone(),
                    kind: target_inode.kind,
                    meta: target_inode.meta,
                });
                for (&offset, data) in &target_inode.extents {
                    if !data.is_empty() {
                        ops.push(SnapshotDiffOp::WriteExtent {
                            inode: id,
                            offset,
                            data: data.clone(),
                        });
                    }
                }
            }
            Some(base_inode) => {
                if base_inode.kind != target_inode.kind {
                    ops.push(SnapshotDiffOp::DeleteInode { inode: id });
                    ops.push(SnapshotDiffOp::CreateInode {
                        inode: id,
                        parent: target_inode.parent,
                        name: target_inode.name.clone(),
                        kind: target_inode.kind,
                        meta: target_inode.meta,
                    });
                    for (&offset, data) in &target_inode.extents {
                        if !data.is_empty() {
                            ops.push(SnapshotDiffOp::WriteExtent {
                                inode: id,
                                offset,
                                data: data.clone(),
                            });
                        }
                    }
                    continue;
                }

                if base_inode.parent != target_inode.parent || base_inode.name != target_inode.name
                {
                    ops.push(SnapshotDiffOp::RenameInode {
                        inode: id,
                        new_parent: target_inode.parent,
                        new_name: target_inode.name.clone(),
                    });
                }

                diff_inode_extents(id, base_inode, target_inode, &mut ops);

                if base_inode.meta != target_inode.meta {
                    ops.push(SnapshotDiffOp::SetMeta {
                        inode: id,
                        meta: target_inode.meta,
                    });
                }
            }
        }
    }

    ops
}

/// Computes minimal `PunchHole` and `WriteExtent` operations between two
/// versions of the same inode.
fn diff_inode_extents(
    inode: InodeId,
    base: &SnapshotInode,
    target: &SnapshotInode,
    ops: &mut Vec<SnapshotDiffOp>,
) {
    if base.extents == target.extents {
        return;
    }

    let mut points = Vec::with_capacity((base.extents.len() + target.extents.len()) * 2);
    for (&start, data) in &base.extents {
        if !data.is_empty() {
            points.push(start);
            points.push(start.saturating_add(data.len() as u64));
        }
    }
    for (&start, data) in &target.extents {
        if !data.is_empty() {
            points.push(start);
            points.push(start.saturating_add(data.len() as u64));
        }
    }
    points.sort_unstable();
    points.dedup();

    let mut pending_hole: Option<(u64, u64)> = None;
    let mut pending_write: Option<(u64, Vec<u8>)> = None;

    let flush_hole = |pending: &mut Option<(u64, u64)>, out: &mut Vec<SnapshotDiffOp>| {
        if let Some((off, len)) = pending.take() {
            if len > 0 {
                out.push(SnapshotDiffOp::PunchHole {
                    inode,
                    offset: off,
                    len,
                });
            }
        }
    };

    let flush_write = |pending: &mut Option<(u64, Vec<u8>)>, out: &mut Vec<SnapshotDiffOp>| {
        if let Some((off, data)) = pending.take() {
            if !data.is_empty() {
                out.push(SnapshotDiffOp::WriteExtent {
                    inode,
                    offset: off,
                    data,
                });
            }
        }
    };

    for pair in points.windows(2) {
        let a = pair[0];
        let b = pair[1];
        if a >= b {
            continue;
        }
        let base_slice = base.slice_covered(a, b);
        let target_slice = target.slice_covered(a, b);

        match (base_slice, target_slice) {
            (None, None) => {
                flush_hole(&mut pending_hole, ops);
                flush_write(&mut pending_write, ops);
            }
            (Some(_), None) => {
                flush_write(&mut pending_write, ops);
                let seg_len = b - a;
                match &mut pending_hole {
                    Some((h_off, h_len)) if *h_off + *h_len == a => {
                        *h_len += seg_len;
                    }
                    _ => {
                        flush_hole(&mut pending_hole, ops);
                        pending_hole = Some((a, seg_len));
                    }
                }
            }
            (None, Some(t)) => {
                flush_hole(&mut pending_hole, ops);
                match &mut pending_write {
                    Some((w_off, w_data)) if *w_off + (w_data.len() as u64) == a => {
                        w_data.extend_from_slice(t);
                    }
                    _ => {
                        flush_write(&mut pending_write, ops);
                        pending_write = Some((a, t.to_vec()));
                    }
                }
            }
            (Some(bs), Some(ts)) => {
                flush_hole(&mut pending_hole, ops);
                if bs == ts {
                    flush_write(&mut pending_write, ops);
                } else {
                    // Trim identical leading and trailing bytes to minimize wire bytes.
                    let prefix = bs.iter().zip(ts.iter()).take_while(|(x, y)| x == y).count();
                    let suffix = bs[prefix..]
                        .iter()
                        .rev()
                        .zip(ts[prefix..].iter().rev())
                        .take_while(|(x, y)| x == y)
                        .count();
                    let diff_start = a + prefix as u64;
                    let diff_slice = &ts[prefix..(ts.len() - suffix)];

                    match &mut pending_write {
                        Some((w_off, w_data)) if *w_off + (w_data.len() as u64) == diff_start => {
                            w_data.extend_from_slice(diff_slice);
                        }
                        _ => {
                            flush_write(&mut pending_write, ops);
                            pending_write = Some((diff_start, diff_slice.to_vec()));
                        }
                    }
                    if suffix > 0 {
                        flush_write(&mut pending_write, ops);
                    }
                }
            }
        }
    }

    flush_hole(&mut pending_hole, ops);
    flush_write(&mut pending_write, ops);
}

/// Encodes a sequence of [`SnapshotDiffOp`] records into a checksummed
/// incremental send stream.
pub fn encode_send_stream(
    base_snapshot_id: u64,
    target_snapshot_id: u64,
    target_generation: u64,
    ops: &[SnapshotDiffOp],
) -> Result<Vec<u8>, SnapshotDiffError> {
    let op_count = u32::try_from(ops.len()).map_err(|_| SnapshotDiffError::PayloadTooLarge)?;
    let mut payload = Vec::new();

    for op in ops {
        match op {
            SnapshotDiffOp::CreateInode {
                inode,
                parent,
                name,
                kind,
                meta,
            } => {
                let name_len =
                    u32::try_from(name.len()).map_err(|_| SnapshotDiffError::PayloadTooLarge)?;
                payload.push(OP_TAG_CREATE_INODE);
                payload.extend_from_slice(&inode.to_le_bytes());
                payload.extend_from_slice(&parent.to_le_bytes());
                payload.push(kind.to_tag());
                encode_meta(&mut payload, meta);
                payload.extend_from_slice(&name_len.to_le_bytes());
                payload.extend_from_slice(name.as_bytes());
            }
            SnapshotDiffOp::DeleteInode { inode } => {
                payload.push(OP_TAG_DELETE_INODE);
                payload.extend_from_slice(&inode.to_le_bytes());
            }
            SnapshotDiffOp::RenameInode {
                inode,
                new_parent,
                new_name,
            } => {
                let name_len =
                    u32::try_from(new_name.len()).map_err(|_| SnapshotDiffError::PayloadTooLarge)?;
                payload.push(OP_TAG_RENAME_INODE);
                payload.extend_from_slice(&inode.to_le_bytes());
                payload.extend_from_slice(&new_parent.to_le_bytes());
                payload.extend_from_slice(&name_len.to_le_bytes());
                payload.extend_from_slice(new_name.as_bytes());
            }
            SnapshotDiffOp::WriteExtent {
                inode,
                offset,
                data,
            } => {
                let data_len =
                    u32::try_from(data.len()).map_err(|_| SnapshotDiffError::PayloadTooLarge)?;
                payload.push(OP_TAG_WRITE_EXTENT);
                payload.extend_from_slice(&inode.to_le_bytes());
                payload.extend_from_slice(&offset.to_le_bytes());
                payload.extend_from_slice(&data_len.to_le_bytes());
                payload.extend_from_slice(data);
            }
            SnapshotDiffOp::PunchHole { inode, offset, len } => {
                payload.push(OP_TAG_PUNCH_HOLE);
                payload.extend_from_slice(&inode.to_le_bytes());
                payload.extend_from_slice(&offset.to_le_bytes());
                payload.extend_from_slice(&len.to_le_bytes());
            }
            SnapshotDiffOp::SetMeta { inode, meta } => {
                payload.push(OP_TAG_SET_META);
                payload.extend_from_slice(&inode.to_le_bytes());
                encode_meta(&mut payload, meta);
            }
        }
    }

    let payload_len =
        u32::try_from(payload.len()).map_err(|_| SnapshotDiffError::PayloadTooLarge)?;
    let mut out = Vec::with_capacity(STREAM_HEADER_LEN + payload.len() + STREAM_TRAILER_LEN);
    out.extend_from_slice(&SEND_STREAM_MAGIC);
    out.extend_from_slice(&SEND_STREAM_VERSION.to_le_bytes());
    out.extend_from_slice(&STREAM_FLAG_INTEGRITY_DUAL.to_le_bytes());
    out.extend_from_slice(&base_snapshot_id.to_le_bytes());
    out.extend_from_slice(&target_snapshot_id.to_le_bytes());
    out.extend_from_slice(&target_generation.to_le_bytes());
    out.extend_from_slice(&op_count.to_le_bytes());
    out.extend_from_slice(&payload_len.to_le_bytes());

    let header_fnv = fnv1a_64(&out);
    out.extend_from_slice(&header_fnv.to_le_bytes());
    debug_assert_eq!(out.len(), STREAM_HEADER_LEN);

    out.extend_from_slice(&payload);

    let stream_fnv = fnv1a_64(&out);
    let stream_sha = sha256(&out);
    out.extend_from_slice(&stream_fnv.to_le_bytes());
    out.extend_from_slice(&stream_sha);

    Ok(out)
}

/// Decodes and cryptographically verifies an incremental send stream.
pub fn decode_send_stream(bytes: &[u8]) -> Result<DecodedSendStream, SnapshotDiffError> {
    if bytes.len() < STREAM_HEADER_LEN + STREAM_TRAILER_LEN {
        return Err(SnapshotDiffError::TruncatedStream);
    }

    if bytes[0..4] != SEND_STREAM_MAGIC {
        return Err(SnapshotDiffError::InvalidMagic);
    }

    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != SEND_STREAM_VERSION {
        return Err(SnapshotDiffError::UnsupportedVersion(version));
    }

    let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
    let base_snapshot_id = read_u64_le(&bytes[8..16]);
    let target_snapshot_id = read_u64_le(&bytes[16..24]);
    let target_generation = read_u64_le(&bytes[24..32]);
    let op_count = read_u32_le(&bytes[32..36]);
    let payload_len = read_u32_le(&bytes[36..40]) as usize;
    let stored_header_fnv = read_u64_le(&bytes[40..48]);

    let computed_header_fnv = fnv1a_64(&bytes[0..40]);
    if stored_header_fnv != computed_header_fnv {
        return Err(SnapshotDiffError::HeaderChecksumMismatch);
    }

    let expected_total = STREAM_HEADER_LEN
        .checked_add(payload_len)
        .and_then(|v| v.checked_add(STREAM_TRAILER_LEN))
        .ok_or(SnapshotDiffError::PayloadTooLarge)?;

    if bytes.len() < expected_total {
        return Err(SnapshotDiffError::TruncatedStream);
    }
    if bytes.len() > expected_total {
        return Err(SnapshotDiffError::TrailingBytes);
    }

    let body_end = STREAM_HEADER_LEN + payload_len;
    let stored_fnv = read_u64_le(&bytes[body_end..body_end + 8]);
    let computed_fnv = fnv1a_64(&bytes[..body_end]);
    if stored_fnv != computed_fnv {
        return Err(SnapshotDiffError::Fnv1aChecksumMismatch);
    }

    let mut stored_sha = [0u8; 32];
    stored_sha.copy_from_slice(&bytes[body_end + 8..body_end + 40]);
    let computed_sha = sha256(&bytes[..body_end]);
    if stored_sha != computed_sha {
        return Err(SnapshotDiffError::Sha256ChecksumMismatch);
    }

    let mut cur = Cursor::new(&bytes[STREAM_HEADER_LEN..body_end]);
    let mut ops = Vec::with_capacity(op_count as usize);

    for _ in 0..op_count {
        let tag = cur.read_u8()?;
        let op = match tag {
            OP_TAG_CREATE_INODE => {
                let inode = cur.read_u64()?;
                let parent = cur.read_u64()?;
                let kind = InodeKind::from_tag(cur.read_u8()?)?;
                let meta = cur.read_meta()?;
                let name_len = cur.read_u32()? as usize;
                let name = cur.read_string(name_len)?;
                SnapshotDiffOp::CreateInode {
                    inode,
                    parent,
                    name,
                    kind,
                    meta,
                }
            }
            OP_TAG_DELETE_INODE => {
                let inode = cur.read_u64()?;
                SnapshotDiffOp::DeleteInode { inode }
            }
            OP_TAG_RENAME_INODE => {
                let inode = cur.read_u64()?;
                let new_parent = cur.read_u64()?;
                let name_len = cur.read_u32()? as usize;
                let new_name = cur.read_string(name_len)?;
                SnapshotDiffOp::RenameInode {
                    inode,
                    new_parent,
                    new_name,
                }
            }
            OP_TAG_WRITE_EXTENT => {
                let inode = cur.read_u64()?;
                let offset = cur.read_u64()?;
                let data_len = cur.read_u32()? as usize;
                let data = cur.read_bytes(data_len)?.to_vec();
                SnapshotDiffOp::WriteExtent {
                    inode,
                    offset,
                    data,
                }
            }
            OP_TAG_PUNCH_HOLE => {
                let inode = cur.read_u64()?;
                let offset = cur.read_u64()?;
                let len = cur.read_u64()?;
                SnapshotDiffOp::PunchHole { inode, offset, len }
            }
            OP_TAG_SET_META => {
                let inode = cur.read_u64()?;
                let meta = cur.read_meta()?;
                SnapshotDiffOp::SetMeta { inode, meta }
            }
            other => return Err(SnapshotDiffError::InvalidOpTag(other)),
        };
        ops.push(op);
    }

    if !cur.is_empty() {
        return Err(SnapshotDiffError::OpCountMismatch);
    }

    Ok(DecodedSendStream {
        version,
        flags,
        base_snapshot_id,
        target_snapshot_id,
        target_generation,
        payload_fnv1a: stored_fnv,
        stream_sha256: stored_sha,
        ops,
    })
}

/// Applies a decoded slice of [`SnapshotDiffOp`] records to `tree` in place.
pub fn apply_diff_ops(
    tree: &mut SnapshotTree,
    ops: &[SnapshotDiffOp],
) -> Result<(), SnapshotDiffError> {
    for op in ops {
        match op {
            SnapshotDiffOp::CreateInode {
                inode,
                parent,
                name,
                kind,
                meta,
            } => {
                tree.insert_inode(SnapshotInode::new(
                    *inode,
                    *parent,
                    name.clone(),
                    *kind,
                    *meta,
                ))?;
            }
            SnapshotDiffOp::DeleteInode { inode } => {
                tree.remove_inode(*inode)?;
            }
            SnapshotDiffOp::RenameInode {
                inode,
                new_parent,
                new_name,
            } => {
                tree.rename_inode(*inode, *new_parent, new_name.clone())?;
            }
            SnapshotDiffOp::WriteExtent {
                inode,
                offset,
                data,
            } => {
                tree.write_extent(*inode, *offset, data)?;
            }
            SnapshotDiffOp::PunchHole { inode, offset, len } => {
                tree.punch_hole(*inode, *offset, *len)?;
            }
            SnapshotDiffOp::SetMeta { inode, meta } => {
                tree.set_meta(*inode, *meta)?;
            }
        }
    }
    Ok(())
}

/// Verifies and applies an encoded incremental send stream onto `base`,
/// returning the resulting target [`SnapshotTree`].
///
/// Leaves `base` untouched if verification or application fails.
pub fn apply_send_stream(
    base: &SnapshotTree,
    stream: &[u8],
) -> Result<SnapshotTree, SnapshotDiffError> {
    let decoded = decode_send_stream(stream)?;
    if base.snapshot_id != decoded.base_snapshot_id {
        return Err(SnapshotDiffError::BaseSnapshotMismatch {
            expected: decoded.base_snapshot_id,
            actual: base.snapshot_id,
        });
    }

    let mut next = base.clone();
    apply_diff_ops(&mut next, &decoded.ops)?;
    next.snapshot_id = decoded.target_snapshot_id;
    next.generation = decoded.target_generation;
    Ok(next)
}

/// Computes the 64-bit FNV-1a checksum of `data`.
pub fn fnv1a_64(data: &[u8]) -> u64 {
    let mut hash = FNV1A_OFFSET_BASIS;
    for &b in data {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

/// Computes the SHA-256 digest of `data` using a pure-Rust `#![no_std]`
/// implementation.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

fn encode_meta(buf: &mut Vec<u8>, meta: &InodeMeta) {
    buf.extend_from_slice(&meta.mode.to_le_bytes());
    buf.extend_from_slice(&meta.uid.to_le_bytes());
    buf.extend_from_slice(&meta.gid.to_le_bytes());
    buf.extend_from_slice(&meta.size.to_le_bytes());
    buf.extend_from_slice(&meta.mtime_ns.to_le_bytes());
    buf.extend_from_slice(&meta.flags.to_le_bytes());
}

fn encode_meta_into_hasher(h: &mut Sha256, meta: &InodeMeta) {
    h.update(&meta.mode.to_le_bytes());
    h.update(&meta.uid.to_le_bytes());
    h.update(&meta.gid.to_le_bytes());
    h.update(&meta.size.to_le_bytes());
    h.update(&meta.mtime_ns.to_le_bytes());
    h.update(&meta.flags.to_le_bytes());
}

#[inline]
fn read_u32_le(s: &[u8]) -> u32 {
    u32::from_le_bytes([s[0], s[1], s[2], s[3]])
}

#[inline]
fn read_u64_le(s: &[u8]) -> u64 {
    u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    const fn is_empty(&self) -> bool {
        self.pos == self.buf.len()
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], SnapshotDiffError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(SnapshotDiffError::TruncatedStream)?;
        if end > self.buf.len() {
            return Err(SnapshotDiffError::TruncatedStream);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, SnapshotDiffError> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u32(&mut self) -> Result<u32, SnapshotDiffError> {
        Ok(read_u32_le(self.read_bytes(4)?))
    }

    fn read_u64(&mut self) -> Result<u64, SnapshotDiffError> {
        Ok(read_u64_le(self.read_bytes(8)?))
    }

    fn read_meta(&mut self) -> Result<InodeMeta, SnapshotDiffError> {
        Ok(InodeMeta {
            mode: self.read_u32()?,
            uid: self.read_u32()?,
            gid: self.read_u32()?,
            size: self.read_u64()?,
            mtime_ns: self.read_u64()?,
            flags: self.read_u32()?,
        })
    }

    fn read_string(&mut self, len: usize) -> Result<String, SnapshotDiffError> {
        let bytes = self.read_bytes(len)?;
        let s = core::str::from_utf8(bytes).map_err(|_| SnapshotDiffError::InvalidUtf8)?;
        Ok(String::from(s))
    }
}

/// Minimal pure-Rust `#![no_std]` SHA-256 implementation (FIPS 180-4).
struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_len: u64,
}

impl Sha256 {
    const H0: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    const K: [u32; 64] = [
        0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
        0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
        0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
        0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
        0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
        0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
        0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
        0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
        0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
        0xc671_78f2,
    ];

    const fn new() -> Self {
        Self {
            state: Self::H0,
            block: [0u8; 64],
            block_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut input: &[u8]) {
        self.total_len = self.total_len.wrapping_add(input.len() as u64);

        if self.block_len > 0 {
            let take = (64 - self.block_len).min(input.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&input[..take]);
            self.block_len += take;
            input = &input[take..];
            if self.block_len == 64 {
                let blk = self.block;
                self.compress(&blk);
                self.block_len = 0;
            }
        }

        while input.len() >= 64 {
            let mut blk = [0u8; 64];
            blk.copy_from_slice(&input[..64]);
            self.compress(&blk);
            input = &input[64..];
        }

        if !input.is_empty() {
            self.block[..input.len()].copy_from_slice(input);
            self.block_len = input.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.block[self.block_len] = 0x80;
        self.block_len += 1;

        if self.block_len > 56 {
            for b in &mut self.block[self.block_len..64] {
                *b = 0;
            }
            let blk = self.block;
            self.compress(&blk);
            self.block = [0u8; 64];
            self.block_len = 0;
        } else {
            for b in &mut self.block[self.block_len..56] {
                *b = 0;
            }
        }

        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let blk = self.block;
        self.compress(&blk);

        let mut out = [0u8; 32];
        for (i, &word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(Self::K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn meta(size: u64, mtime_ns: u64) -> InodeMeta {
        InodeMeta {
            mode: 0o644,
            uid: 1000,
            gid: 1000,
            size,
            mtime_ns,
            flags: 0,
        }
    }

    fn make_base_tree() -> SnapshotTree {
        let mut tree = SnapshotTree::new(10, 1);
        tree.insert_inode(SnapshotInode::new(
            1,
            0,
            "/",
            InodeKind::Directory,
            InodeMeta {
                mode: 0o755,
                uid: 0,
                gid: 0,
                size: 0,
                mtime_ns: 100,
                flags: 0,
            },
        ))
        .unwrap();

        let mut notes = SnapshotInode::new(2, 1, "notes.txt", InodeKind::File, meta(4096, 110));
        notes.write_extent(0, &vec![b'A'; 4096]).unwrap();
        tree.insert_inode(notes).unwrap();

        let mut old_log = SnapshotInode::new(3, 1, "old.log", InodeKind::File, meta(512, 120));
        old_log.write_extent(0, &vec![b'L'; 512]).unwrap();
        tree.insert_inode(old_log).unwrap();

        let mut sparse = SnapshotInode::new(4, 1, "sparse.bin", InodeKind::File, meta(16384, 130));
        sparse.write_extent(0, &vec![0x11; 4096]).unwrap();
        sparse.write_extent(8192, &vec![0x22; 4096]).unwrap();
        tree.insert_inode(sparse).unwrap();

        tree
    }

    #[test]
    fn sha256_matches_nist_test_vectors() {
        // SHA-256("")
        let empty = sha256(b"");
        assert_eq!(
            empty,
            [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99,
                0x6f, 0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95,
                0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55
            ]
        );
        // SHA-256("abc")
        let abc = sha256(b"abc");
        assert_eq!(
            abc,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d,
                0xae, 0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10,
                0xff, 0x61, 0xf2, 0x00, 0x15, 0xad
            ]
        );
    }

    #[test]
    fn identical_snapshots_produce_empty_diff_and_exact_convergence() {
        let base = make_base_tree();
        let mut target = base.clone();
        target.snapshot_id = 11;
        target.generation = 2;

        let ops = diff_snapshots(&base, &target);
        assert!(ops.is_empty());

        let stream = encode_send_stream(base.snapshot_id, target.snapshot_id, target.generation, &ops)
            .unwrap();
        let received = apply_send_stream(&base, &stream).unwrap();
        assert_eq!(received, target);
        assert_eq!(received.tree_sha256(), target.tree_sha256());
    }

    #[test]
    fn full_diff_encode_decode_apply_exact_tree_convergence() {
        let base = make_base_tree();
        let mut target = base.clone();
        target.snapshot_id = 11;
        target.generation = 2;

        // 1. Delete inode 3.
        target.remove_inode(3).unwrap();

        // 2. Rename + tiny 16-byte in-place patch inside 4096-byte inode 2 + meta update.
        target.rename_inode(2, 1, "notes-v2.txt").unwrap();
        target.write_extent(2, 1024, b"PATCHED_16_BYTES").unwrap();
        target.set_meta(2, meta(4096, 210)).unwrap();

        // 3. Punch a hole in inode 4 and append a new tail extent.
        target.punch_hole(4, 1024, 2048).unwrap();
        target.write_extent(4, 12288, &vec![0x33; 1024]).unwrap();
        target.set_meta(4, meta(16384, 220)).unwrap();

        // 4. Create a brand new inode 5.
        let mut created = SnapshotInode::new(5, 1, "new.dat", InodeKind::File, meta(256, 230));
        created.write_extent(0, &vec![0x55; 256]).unwrap();
        target.insert_inode(created).unwrap();

        let ops = diff_snapshots(&base, &target);

        // Verify minimal extent-level delta: inode 2 should only transmit the 16 changed bytes,
        // NOT the full 4096-byte extent.
        let inode2_writes: Vec<&SnapshotDiffOp> = ops
            .iter()
            .filter(|op| matches!(op, SnapshotDiffOp::WriteExtent { inode: 2, .. }))
            .collect();
        assert_eq!(inode2_writes.len(), 1);
        match inode2_writes[0] {
            SnapshotDiffOp::WriteExtent { offset, data, .. } => {
                assert_eq!(*offset, 1024);
                assert_eq!(data.as_slice(), b"PATCHED_16_BYTES");
            }
            _ => unreachable!(),
        }

        // Verify all 6 op variants are exercised.
        assert!(ops.iter().any(|o| matches!(o, SnapshotDiffOp::CreateInode { inode: 5, .. })));
        assert!(ops.iter().any(|o| matches!(o, SnapshotDiffOp::DeleteInode { inode: 3 })));
        assert!(ops.iter().any(|o| matches!(o, SnapshotDiffOp::RenameInode { inode: 2, .. })));
        assert!(ops.iter().any(|o| matches!(o, SnapshotDiffOp::PunchHole { inode: 4, offset: 1024, len: 2048 })));
        assert!(ops.iter().any(|o| matches!(o, SnapshotDiffOp::SetMeta { inode: 2, .. })));

        // Encode -> decode -> apply -> exact convergence.
        let stream = encode_send_stream(
            base.snapshot_id,
            target.snapshot_id,
            target.generation,
            &ops,
        )
        .unwrap();
        let decoded = decode_send_stream(&stream).unwrap();
        assert_eq!(decoded.ops, ops);
        assert_eq!(decoded.base_snapshot_id, 10);
        assert_eq!(decoded.target_snapshot_id, 11);
        assert_eq!(decoded.target_generation, 2);

        let received = apply_send_stream(&base, &stream).unwrap();
        assert_eq!(received, target);
        assert_eq!(received.tree_sha256(), target.tree_sha256());
    }

    #[test]
    fn multi_hop_incremental_chain_converges_cleanly() {
        let s0 = make_base_tree();

        let mut s1 = s0.clone();
        s1.snapshot_id = 11;
        s1.generation = 2;
        s1.write_extent(2, 0, b"HEADER_V1").unwrap();

        let mut s2 = s1.clone();
        s2.snapshot_id = 12;
        s2.generation = 3;
        s2.punch_hole(2, 0, 512).unwrap();
        s2.write_extent(2, 4096, b"TAIL_V2").unwrap();
        s2.set_meta(2, meta(4103, 300)).unwrap();

        let stream_0_1 = encode_send_stream(10, 11, 2, &diff_snapshots(&s0, &s1)).unwrap();
        let stream_1_2 = encode_send_stream(11, 12, 3, &diff_snapshots(&s1, &s2)).unwrap();

        let r1 = apply_send_stream(&s0, &stream_0_1).unwrap();
        assert_eq!(r1, s1);
        let r2 = apply_send_stream(&r1, &stream_1_2).unwrap();
        assert_eq!(r2, s2);
    }

    #[test]
    fn corrupted_streams_are_rejected_without_mutating_base() {
        let base = make_base_tree();
        let mut target = base.clone();
        target.snapshot_id = 11;
        target.generation = 2;
        target.write_extent(2, 100, b"CORRUPTION_CHECK").unwrap();

        let ops = diff_snapshots(&base, &target);
        let stream = encode_send_stream(10, 11, 2, &ops).unwrap();

        // 1. Bad magic.
        let mut bad_magic = stream.clone();
        bad_magic[0] ^= 0xff;
        assert_eq!(
            decode_send_stream(&bad_magic),
            Err(SnapshotDiffError::InvalidMagic)
        );

        // 2. Bad header checksum (flipped target_snapshot_id).
        let mut bad_hdr = stream.clone();
        bad_hdr[16] ^= 0x01;
        assert_eq!(
            decode_send_stream(&bad_hdr),
            Err(SnapshotDiffError::HeaderChecksumMismatch)
        );

        // 3. Flipped payload byte -> FNV-1a mismatch.
        let mut bad_payload = stream.clone();
        bad_payload[STREAM_HEADER_LEN + 2] ^= 0x80;
        assert_eq!(
            decode_send_stream(&bad_payload),
            Err(SnapshotDiffError::Fnv1aChecksumMismatch)
        );

        // 4. Flipped SHA-256 trailer byte -> SHA-256 mismatch.
        let mut bad_sha = stream.clone();
        let last = bad_sha.len() - 1;
        bad_sha[last] ^= 0x01;
        assert_eq!(
            decode_send_stream(&bad_sha),
            Err(SnapshotDiffError::Sha256ChecksumMismatch)
        );

        // 5. Truncated stream.
        assert_eq!(
            decode_send_stream(&stream[..stream.len() - 5]),
            Err(SnapshotDiffError::TruncatedStream)
        );

        // 6. Trailing garbage byte.
        let mut trailing = stream.clone();
        trailing.push(0x00);
        assert_eq!(
            decode_send_stream(&trailing),
            Err(SnapshotDiffError::TrailingBytes)
        );

        // 7. Base snapshot ID mismatch on apply.
        let wrong_base = SnapshotTree::new(999, 1);
        assert_eq!(
            apply_send_stream(&wrong_base, &stream),
            Err(SnapshotDiffError::BaseSnapshotMismatch {
                expected: 10,
                actual: 999
            })
        );
    }

    #[test]
    fn inode_kind_replacement_diff_converges() {
        let base = make_base_tree();
        let mut target = base.clone();
        target.snapshot_id = 20;
        target.generation = 2;

        // Replace inode 3 (File) with a Symlink of the same ID.
        target.remove_inode(3).unwrap();
        let mut sym = SnapshotInode::new(3, 1, "old.log", InodeKind::Symlink, meta(10, 500));
        sym.write_extent(0, b"/new/log.0").unwrap();
        target.insert_inode(sym).unwrap();

        let ops = diff_snapshots(&base, &target);
        let stream = encode_send_stream(10, 20, 2, &ops).unwrap();
        let received = apply_send_stream(&base, &stream).unwrap();
        assert_eq!(received, target);
    }
}
