// SPDX-License-Identifier: GPL-3.0-only
//! Polyamour Scene Command Undo/Redo & Incremental Crash-Recovery Checkpoints.
//!
//! Provides:
//! - Bounded [`SceneHistory`] with coalesced transform drags, nested grouped undo
//!   transactions, redo-stack truncation on new edits, and exact dirty-flag save-point
//!   tracking across undo/redo and capacity eviction.
//! - Compact binary [`CheckpointRecord`] serialization (`Full` base snapshot and
//!   `Delta` incremental history frames) protected by a 64-bit FNV-1a integrity
//!   checksum, plus [`recover_from_journal`] for clean crash recovery even when the
//!   final journal frame was torn mid-write.

use sex_3d::math::{Quat, Vec3};
use sex_3d::scene::{Scene, Transform};
use std::collections::VecDeque;

/// Wire magic for Polyamour checkpoint frames (`"PLCP"`).
pub const CHECKPOINT_MAGIC: [u8; 4] = *b"PLCP";
/// Current binary checkpoint format version.
pub const CHECKPOINT_VERSION: u16 = 1;

const KIND_FULL: u8 = 1;
const KIND_DELTA: u8 = 2;

const CMD_TRANSFORM: u8 = 1;
const CMD_SET_NAME: u8 = 2;
const CMD_SET_VISIBILITY: u8 = 3;
const CMD_ADD_OBJECT: u8 = 4;
const CMD_REMOVE_OBJECT: u8 = 5;
const CMD_SET_MATERIAL_COLOR: u8 = 6;
const CMD_BATCH: u8 = 7;

/// Compact TRS transform compatible with [`sex_3d::scene::Transform`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectTransform {
    pub location: [f32; 3],
    /// Quaternion `(x, y, z, w)`.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Default for ObjectTransform {
    fn default() -> Self {
        Self {
            location: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

impl From<Transform> for ObjectTransform {
    fn from(t: Transform) -> Self {
        Self {
            location: [t.location.x, t.location.y, t.location.z],
            rotation: [t.rotation.x, t.rotation.y, t.rotation.z, t.rotation.w],
            scale: [t.scale.x, t.scale.y, t.scale.z],
        }
    }
}

impl From<ObjectTransform> for Transform {
    fn from(t: ObjectTransform) -> Self {
        Transform {
            location: Vec3::new(t.location[0], t.location[1], t.location[2]),
            rotation: Quat {
                x: t.rotation[0],
                y: t.rotation[1],
                z: t.rotation[2],
                w: t.rotation[3],
            },
            scale: Vec3::new(t.scale[0], t.scale[1], t.scale[2]),
        }
    }
}

/// Compact snapshot of one 3D scene object for history and checkpointing.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneObjectSnapshot {
    pub id: u32,
    pub name: String,
    pub transform: ObjectTransform,
    pub visible: bool,
    pub material_id: Option<u32>,
}

/// Lightweight 3D scene state that [`SceneCommand`]s apply to and checkpoints serialize.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneSnapshot {
    pub objects: Vec<SceneObjectSnapshot>,
    pub material_colors: Vec<(u32, [f32; 4])>,
}

impl SceneSnapshot {
    /// Captures a [`SceneSnapshot`] from a live [`sex_3d::scene::Scene`].
    pub fn from_sex3d_scene(scene: &Scene) -> Self {
        let objects = scene
            .objects
            .iter()
            .enumerate()
            .map(|(idx, obj)| SceneObjectSnapshot {
                id: idx as u32,
                name: obj.name.clone(),
                transform: ObjectTransform::from(obj.transform),
                visible: obj.visible,
                material_id: obj.materials.first().copied().map(|m| m as u32),
            })
            .collect();
        let material_colors = scene
            .materials
            .iter()
            .enumerate()
            .map(|(idx, mat)| (idx as u32, mat.base_color))
            .collect();
        Self {
            objects,
            material_colors,
        }
    }

    pub fn object(&self, id: u32) -> Option<&SceneObjectSnapshot> {
        self.objects.iter().find(|o| o.id == id)
    }

    pub fn object_mut(&mut self, id: u32) -> Option<&mut SceneObjectSnapshot> {
        self.objects.iter_mut().find(|o| o.id == id)
    }

    pub fn material_color(&self, material_id: u32) -> Option<[f32; 4]> {
        self.material_colors
            .iter()
            .find(|(id, _)| *id == material_id)
            .map(|(_, c)| *c)
    }

    /// Applies `cmd` in the forward (do/redo) direction.
    pub fn apply_forward(&mut self, cmd: &SceneCommand) {
        match cmd {
            SceneCommand::TransformObject {
                object_id, after, ..
            } => {
                if let Some(obj) = self.object_mut(*object_id) {
                    obj.transform = *after;
                }
            }
            SceneCommand::SetObjectName {
                object_id, after, ..
            } => {
                if let Some(obj) = self.object_mut(*object_id) {
                    obj.name = after.clone();
                }
            }
            SceneCommand::SetVisibility {
                object_id, after, ..
            } => {
                if let Some(obj) = self.object_mut(*object_id) {
                    obj.visible = *after;
                }
            }
            SceneCommand::AddObject { object } => {
                if let Some(existing) = self.object_mut(object.id) {
                    *existing = object.clone();
                } else {
                    self.objects.push(object.clone());
                }
            }
            SceneCommand::RemoveObject { object } => {
                self.objects.retain(|o| o.id != object.id);
            }
            SceneCommand::SetMaterialColor {
                material_id, after, ..
            } => {
                if let Some((_, c)) = self
                    .material_colors
                    .iter_mut()
                    .find(|(id, _)| *id == *material_id)
                {
                    *c = *after;
                } else {
                    self.material_colors.push((*material_id, *after));
                }
            }
            SceneCommand::Batch(cmds) => {
                for c in cmds {
                    self.apply_forward(c);
                }
            }
        }
    }

    /// Applies `cmd` in the reverse (undo) direction.
    pub fn apply_inverse(&mut self, cmd: &SceneCommand) {
        match cmd {
            SceneCommand::TransformObject {
                object_id, before, ..
            } => {
                if let Some(obj) = self.object_mut(*object_id) {
                    obj.transform = *before;
                }
            }
            SceneCommand::SetObjectName {
                object_id, before, ..
            } => {
                if let Some(obj) = self.object_mut(*object_id) {
                    obj.name = before.clone();
                }
            }
            SceneCommand::SetVisibility {
                object_id, before, ..
            } => {
                if let Some(obj) = self.object_mut(*object_id) {
                    obj.visible = *before;
                }
            }
            SceneCommand::AddObject { object } => {
                self.objects.retain(|o| o.id != object.id);
            }
            SceneCommand::RemoveObject { object } => {
                if let Some(existing) = self.object_mut(object.id) {
                    *existing = object.clone();
                } else {
                    self.objects.push(object.clone());
                }
            }
            SceneCommand::SetMaterialColor {
                material_id,
                before,
                ..
            } => {
                if let Some((_, c)) = self
                    .material_colors
                    .iter_mut()
                    .find(|(id, _)| *id == *material_id)
                {
                    *c = *before;
                } else {
                    self.material_colors.push((*material_id, *before));
                }
            }
            SceneCommand::Batch(cmds) => {
                for c in cmds.iter().rev() {
                    self.apply_inverse(c);
                }
            }
        }
    }
}

/// Reversible 3D scene edit command.
#[derive(Clone, Debug, PartialEq)]
pub enum SceneCommand {
    TransformObject {
        object_id: u32,
        before: ObjectTransform,
        after: ObjectTransform,
    },
    SetObjectName {
        object_id: u32,
        before: String,
        after: String,
    },
    SetVisibility {
        object_id: u32,
        before: bool,
        after: bool,
    },
    AddObject {
        object: SceneObjectSnapshot,
    },
    RemoveObject {
        object: SceneObjectSnapshot,
    },
    SetMaterialColor {
        material_id: u32,
        before: [f32; 4],
        after: [f32; 4],
    },
    Batch(Vec<SceneCommand>),
}

/// One undoable entry in [`SceneHistory`].
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    /// Revision immediately before this entry was applied.
    pub prev_revision: u64,
    /// Revision produced by applying this entry.
    pub revision: u64,
    /// Human-readable operator label (e.g. `"Move Cube"`, `"Group Align"`).
    pub label: String,
    /// The reversible command payload.
    pub command: SceneCommand,
    /// Optional coalescing key for interactive drag gestures.
    pub merge_key: Option<u64>,
}

#[derive(Clone, Debug)]
struct OpenTransaction {
    label: String,
    depth: usize,
    commands: Vec<SceneCommand>,
}

/// Bounded undo/redo command stack with drag coalescing, grouped transactions,
/// and exact save-point dirty tracking.
#[derive(Clone, Debug)]
pub struct SceneHistory {
    max_entries: usize,
    undo_stack: VecDeque<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
    next_revision: u64,
    current_revision: u64,
    saved_revision: Option<u64>,
    active_txn: Option<OpenTransaction>,
}

impl SceneHistory {
    /// Creates a new bounded history holding at most `max_entries` undo steps (minimum 1).
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            next_revision: 1,
            current_revision: 0,
            saved_revision: Some(0),
            active_txn: None,
        }
    }

    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    pub fn current_revision(&self) -> u64 {
        self.current_revision
    }

    /// Returns `true` if the current revision differs from the last saved revision.
    pub fn is_dirty(&self) -> bool {
        self.saved_revision != Some(self.current_revision)
    }

    /// Marks the current revision as the clean save-point.
    pub fn mark_saved(&mut self) {
        self.saved_revision = Some(self.current_revision);
    }

    /// Computes a deterministic coalescing key for a `(drag_id, object_id)` transform drag.
    pub fn drag_merge_key(drag_id: u64, object_id: u32) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for b in drag_id.to_le_bytes() {
            h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
        for b in object_id.to_le_bytes() {
            h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    /// Pushes a command onto the history (or appends to the active transaction if one is open).
    /// Truncates the redo stack and coalesces consecutive matching transform drags unless
    /// the top entry is the current save-point.
    pub fn push(
        &mut self,
        label: impl Into<String>,
        command: SceneCommand,
        merge_key: Option<u64>,
    ) -> u64 {
        if let Some(txn) = self.active_txn.as_mut() {
            txn.commands.push(command);
            return self.current_revision;
        }

        // Truncate redo stack; if the save-point was on the truncated redo branch, invalidate it.
        if !self.redo_stack.is_empty() {
            if let Some(saved) = self.saved_revision {
                if self.redo_stack.iter().any(|e| e.revision == saved) {
                    self.saved_revision = None;
                }
            }
            self.redo_stack.clear();
        }

        // Coalesce consecutive transform drags with the same merge key, without crossing a save-point.
        if let (Some(key), SceneCommand::TransformObject { object_id, after, .. }) =
            (merge_key, &command)
        {
            if self.saved_revision != Some(self.current_revision) {
                if let Some(top) = self.undo_stack.back_mut() {
                    if top.merge_key == Some(key) {
                        if let SceneCommand::TransformObject {
                            object_id: top_obj,
                            after: top_after,
                            ..
                        } = &mut top.command
                        {
                            if *top_obj == *object_id {
                                *top_after = *after;
                                let rev = self.next_revision;
                                self.next_revision += 1;
                                top.revision = rev;
                                self.current_revision = rev;
                                return rev;
                            }
                        }
                    }
                }
            }
        }

        let rev = self.next_revision;
        self.next_revision += 1;
        let entry = HistoryEntry {
            prev_revision: self.current_revision,
            revision: rev,
            label: label.into(),
            command,
            merge_key,
        };
        self.undo_stack.push_back(entry);
        self.current_revision = rev;

        // Enforce bounded capacity.
        while self.undo_stack.len() > self.max_entries {
            if let Some(evicted) = self.undo_stack.pop_front() {
                if self.saved_revision == Some(evicted.prev_revision)
                    && self.current_revision != evicted.prev_revision
                {
                    self.saved_revision = None;
                }
            }
        }

        rev
    }

    /// Convenience helper for interactive viewport transform drags.
    pub fn push_transform_drag(
        &mut self,
        object_id: u32,
        drag_id: u64,
        before: ObjectTransform,
        after: ObjectTransform,
        label: impl Into<String>,
    ) -> u64 {
        let key = Self::drag_merge_key(drag_id, object_id);
        self.push(
            label,
            SceneCommand::TransformObject {
                object_id,
                before,
                after,
            },
            Some(key),
        )
    }

    /// Begins a grouped undo transaction. Nested calls increment the transaction depth and
    /// flatten into a single [`HistoryEntry`] when the outermost transaction commits.
    pub fn begin_transaction(&mut self, label: impl Into<String>) {
        if let Some(txn) = self.active_txn.as_mut() {
            txn.depth += 1;
        } else {
            self.active_txn = Some(OpenTransaction {
                label: label.into(),
                depth: 1,
                commands: Vec::new(),
            });
        }
    }

    /// Commits one level of the active transaction. Returns the new revision if the outermost
    /// transaction committed at least one command, or `None` if nested or empty.
    pub fn commit_transaction(&mut self) -> Option<u64> {
        let txn = self.active_txn.as_mut()?;
        if txn.depth > 1 {
            txn.depth -= 1;
            return None;
        }
        let finished = self.active_txn.take()?;
        if finished.commands.is_empty() {
            return None;
        }
        let cmd = if finished.commands.len() == 1 {
            finished.commands.into_iter().next().unwrap()
        } else {
            SceneCommand::Batch(finished.commands)
        };
        Some(self.push(finished.label, cmd, None))
    }

    /// Aborts the entire active transaction and returns its accumulated commands in reverse
    /// order so the caller can roll back any already-applied scene mutations.
    pub fn rollback_transaction(&mut self) -> Vec<SceneCommand> {
        let Some(mut txn) = self.active_txn.take() else {
            return Vec::new();
        };
        txn.commands.reverse();
        txn.commands
    }

    /// Pops the top undo entry, moves it to the redo stack, and applies its inverse to `scene`.
    pub fn undo_on(&mut self, scene: &mut SceneSnapshot) -> Option<u64> {
        let entry = self.undo_stack.pop_back()?;
        scene.apply_inverse(&entry.command);
        self.current_revision = entry.prev_revision;
        self.redo_stack.push(entry);
        Some(self.current_revision)
    }

    /// Pops the top redo entry, moves it back to the undo stack, and applies it forward to `scene`.
    pub fn redo_on(&mut self, scene: &mut SceneSnapshot) -> Option<u64> {
        let entry = self.redo_stack.pop()?;
        scene.apply_forward(&entry.command);
        self.current_revision = entry.revision;
        self.undo_stack.push_back(entry);
        Some(self.current_revision)
    }

    /// Collects the contiguous undo entries needed to advance from `base_revision` to
    /// `self.current_revision`, for emitting an incremental checkpoint delta.
    pub fn entries_since(&self, base_revision: u64) -> Option<Vec<HistoryEntry>> {
        if base_revision == self.current_revision {
            return Some(Vec::new());
        }
        let start_idx = self
            .undo_stack
            .iter()
            .position(|e| e.prev_revision == base_revision)?;
        let entries: Vec<HistoryEntry> = self.undo_stack.iter().skip(start_idx).cloned().collect();
        // Verify contiguous chain from base_revision to current_revision.
        let mut expected = base_revision;
        for e in &entries {
            if e.prev_revision != expected {
                return None;
            }
            expected = e.revision;
        }
        if expected == self.current_revision {
            Some(entries)
        } else {
            None
        }
    }
}

/// A serialized checkpoint frame: either a full base scene or an incremental delta.
#[derive(Clone, Debug, PartialEq)]
pub enum CheckpointRecord {
    Full {
        revision: u64,
        snapshot: SceneSnapshot,
    },
    Delta {
        from_revision: u64,
        to_revision: u64,
        entries: Vec<HistoryEntry>,
    },
}

/// Errors returned during checkpoint verification or journal recovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckpointError {
    TooShort,
    BadMagic,
    UnsupportedVersion(u16),
    ChecksumMismatch,
    UnexpectedEof,
    InvalidTag(u8),
    InvalidUtf8,
    TrailingBytes,
    NoBaseCheckpoint,
    RevisionGap { expected: u64, found: u64 },
}

/// Result of recovering a 3D scene from a checkpoint journal.
#[derive(Clone, Debug, PartialEq)]
pub struct RecoveryResult {
    pub snapshot: SceneSnapshot,
    pub revision: u64,
    pub deltas_applied: usize,
    pub corrupted_tail_frames: usize,
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Serializes a [`CheckpointRecord`] into a compact binary frame with magic, version,
/// length-prefixed payload, and trailing 64-bit FNV-1a checksum.
pub fn serialize_checkpoint(record: &CheckpointRecord) -> Vec<u8> {
    let mut payload = Vec::new();
    match record {
        CheckpointRecord::Full { revision, snapshot } => {
            payload.push(KIND_FULL);
            write_u64(&mut payload, *revision);
            write_snapshot(&mut payload, snapshot);
        }
        CheckpointRecord::Delta {
            from_revision,
            to_revision,
            entries,
        } => {
            payload.push(KIND_DELTA);
            write_u64(&mut payload, *from_revision);
            write_u64(&mut payload, *to_revision);
            write_u32(&mut payload, entries.len() as u32);
            for e in entries {
                write_entry(&mut payload, e);
            }
        }
    }

    let mut frame = Vec::with_capacity(4 + 2 + 4 + payload.len() + 8);
    frame.extend_from_slice(&CHECKPOINT_MAGIC);
    frame.extend_from_slice(&CHECKPOINT_VERSION.to_le_bytes());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&payload);
    let checksum = fnv1a64(&frame);
    frame.extend_from_slice(&checksum.to_le_bytes());
    frame
}

/// Verifies header, length, and FNV-1a checksum of a checkpoint frame and deserializes it.
pub fn deserialize_and_verify_checkpoint(bytes: &[u8]) -> Result<CheckpointRecord, CheckpointError> {
    // Minimum size: 4 (magic) + 2 (version) + 4 (len) + 1 (kind) + 8 (checksum) = 19 bytes.
    if bytes.len() < 19 {
        return Err(CheckpointError::TooShort);
    }
    if bytes[0..4] != CHECKPOINT_MAGIC {
        return Err(CheckpointError::BadMagic);
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != CHECKPOINT_VERSION {
        return Err(CheckpointError::UnsupportedVersion(version));
    }
    let payload_len = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]) as usize;
    let expected_total = 10usize
        .checked_add(payload_len)
        .and_then(|n| n.checked_add(8))
        .ok_or(CheckpointError::UnexpectedEof)?;
    if bytes.len() < expected_total {
        return Err(CheckpointError::UnexpectedEof);
    }
    if bytes.len() > expected_total {
        return Err(CheckpointError::TrailingBytes);
    }

    let body = &bytes[..10 + payload_len];
    let stored_checksum = u64::from_le_bytes(bytes[10 + payload_len..].try_into().unwrap());
    if fnv1a64(body) != stored_checksum {
        return Err(CheckpointError::ChecksumMismatch);
    }

    let mut r = Reader {
        buf: &bytes[10..10 + payload_len],
        pos: 0,
    };
    let kind = r.read_u8()?;
    let record = match kind {
        KIND_FULL => {
            let revision = r.read_u64()?;
            let snapshot = r.read_snapshot()?;
            CheckpointRecord::Full { revision, snapshot }
        }
        KIND_DELTA => {
            let from_revision = r.read_u64()?;
            let to_revision = r.read_u64()?;
            let count = r.read_u32()? as usize;
            let mut entries = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                entries.push(r.read_entry()?);
            }
            CheckpointRecord::Delta {
                from_revision,
                to_revision,
                entries,
            }
        }
        other => return Err(CheckpointError::InvalidTag(other)),
    };

    if r.pos != r.buf.len() {
        return Err(CheckpointError::TrailingBytes);
    }
    Ok(record)
}

/// Recovers a 3D scene from a sequence of checkpoint journal frames.
///
/// Locates the latest valid [`CheckpointRecord::Full`] frame and replays all subsequent
/// valid contiguous [`CheckpointRecord::Delta`] frames. If one or more trailing frames were
/// torn or corrupted during a crash, recovery stops cleanly at the last valid revision and
/// reports `corrupted_tail_frames`.
pub fn recover_from_journal(frames: &[&[u8]]) -> Result<RecoveryResult, CheckpointError> {
    let mut parsed: Vec<Result<CheckpointRecord, CheckpointError>> = frames
        .iter()
        .map(|f| deserialize_and_verify_checkpoint(f))
        .collect();

    // Find the latest valid Full base checkpoint.
    let base_idx = parsed
        .iter()
        .rposition(|res| matches!(res, Ok(CheckpointRecord::Full { .. })))
        .ok_or(CheckpointError::NoBaseCheckpoint)?;

    let (mut snapshot, mut revision) = match parsed[base_idx].take_full() {
        Some((snap, rev)) => (snap, rev),
        None => return Err(CheckpointError::NoBaseCheckpoint),
    };

    let mut deltas_applied = 0usize;
    let mut corrupted_tail_frames = 0usize;

    for idx in (base_idx + 1)..parsed.len() {
        match &parsed[idx] {
            Ok(CheckpointRecord::Delta {
                from_revision,
                to_revision,
                entries,
            }) => {
                if *from_revision != revision {
                    return Err(CheckpointError::RevisionGap {
                        expected: revision,
                        found: *from_revision,
                    });
                }
                for entry in entries {
                    snapshot.apply_forward(&entry.command);
                }
                revision = *to_revision;
                deltas_applied += 1;
            }
            Ok(CheckpointRecord::Full { .. }) => {
                // Should not occur after the latest valid Full frame.
                unreachable!()
            }
            Err(_) => {
                // Torn/corrupted tail frame after a crash: stop replaying and count remaining tail frames.
                corrupted_tail_frames = parsed.len() - idx;
                break;
            }
        }
    }

    Ok(RecoveryResult {
        snapshot,
        revision,
        deltas_applied,
        corrupted_tail_frames,
    })
}

trait TakeFull {
    fn take_full(&mut self) -> Option<(SceneSnapshot, u64)>;
}

impl TakeFull for Result<CheckpointRecord, CheckpointError> {
    fn take_full(&mut self) -> Option<(SceneSnapshot, u64)> {
        if let Ok(CheckpointRecord::Full { revision, snapshot }) = self {
            let rev = *revision;
            let snap = std::mem::take(snapshot);
            Some((snap, rev))
        } else {
            None
        }
    }
}

// ---- Compact binary encoder/decoder helpers ----

fn write_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    write_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn write_transform(out: &mut Vec<u8>, t: &ObjectTransform) {
    for f in t.location {
        write_f32(out, f);
    }
    for f in t.rotation {
        write_f32(out, f);
    }
    for f in t.scale {
        write_f32(out, f);
    }
}

fn write_object(out: &mut Vec<u8>, o: &SceneObjectSnapshot) {
    write_u32(out, o.id);
    write_str(out, &o.name);
    write_transform(out, &o.transform);
    out.push(u8::from(o.visible));
    match o.material_id {
        Some(m) => {
            out.push(1);
            write_u32(out, m);
        }
        None => out.push(0),
    }
}

fn write_snapshot(out: &mut Vec<u8>, s: &SceneSnapshot) {
    write_u32(out, s.objects.len() as u32);
    for o in &s.objects {
        write_object(out, o);
    }
    write_u32(out, s.material_colors.len() as u32);
    for (id, color) in &s.material_colors {
        write_u32(out, *id);
        for c in *color {
            write_f32(out, c);
        }
    }
}

fn write_command(out: &mut Vec<u8>, cmd: &SceneCommand) {
    match cmd {
        SceneCommand::TransformObject {
            object_id,
            before,
            after,
        } => {
            out.push(CMD_TRANSFORM);
            write_u32(out, *object_id);
            write_transform(out, before);
            write_transform(out, after);
        }
        SceneCommand::SetObjectName {
            object_id,
            before,
            after,
        } => {
            out.push(CMD_SET_NAME);
            write_u32(out, *object_id);
            write_str(out, before);
            write_str(out, after);
        }
        SceneCommand::SetVisibility {
            object_id,
            before,
            after,
        } => {
            out.push(CMD_SET_VISIBILITY);
            write_u32(out, *object_id);
            out.push(u8::from(*before));
            out.push(u8::from(*after));
        }
        SceneCommand::AddObject { object } => {
            out.push(CMD_ADD_OBJECT);
            write_object(out, object);
        }
        SceneCommand::RemoveObject { object } => {
            out.push(CMD_REMOVE_OBJECT);
            write_object(out, object);
        }
        SceneCommand::SetMaterialColor {
            material_id,
            before,
            after,
        } => {
            out.push(CMD_SET_MATERIAL_COLOR);
            write_u32(out, *material_id);
            for c in *before {
                write_f32(out, c);
            }
            for c in *after {
                write_f32(out, c);
            }
        }
        SceneCommand::Batch(cmds) => {
            out.push(CMD_BATCH);
            write_u32(out, cmds.len() as u32);
            for c in cmds {
                write_command(out, c);
            }
        }
    }
}

fn write_entry(out: &mut Vec<u8>, e: &HistoryEntry) {
    write_u64(out, e.prev_revision);
    write_u64(out, e.revision);
    write_str(out, &e.label);
    match e.merge_key {
        Some(k) => {
            out.push(1);
            write_u64(out, k);
        }
        None => out.push(0),
    }
    write_command(out, &e.command);
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], CheckpointError> {
        let end = self.pos.checked_add(n).ok_or(CheckpointError::UnexpectedEof)?;
        if end > self.buf.len() {
            return Err(CheckpointError::UnexpectedEof);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, CheckpointError> {
        Ok(self.take(1)?[0])
    }

    fn read_bool(&mut self) -> Result<bool, CheckpointError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(CheckpointError::InvalidTag(other)),
        }
    }

    fn read_u32(&mut self) -> Result<u32, CheckpointError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, CheckpointError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes(b.try_into().unwrap()))
    }

    fn read_f32(&mut self) -> Result<f32, CheckpointError> {
        let b = self.take(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_str(&mut self) -> Result<String, CheckpointError> {
        let len = self.read_u32()? as usize;
        let b = self.take(len)?;
        std::str::from_utf8(b)
            .map(String::from)
            .map_err(|_| CheckpointError::InvalidUtf8)
    }

    fn read_transform(&mut self) -> Result<ObjectTransform, CheckpointError> {
        let location = [self.read_f32()?, self.read_f32()?, self.read_f32()?];
        let rotation = [
            self.read_f32()?,
            self.read_f32()?,
            self.read_f32()?,
            self.read_f32()?,
        ];
        let scale = [self.read_f32()?, self.read_f32()?, self.read_f32()?];
        Ok(ObjectTransform {
            location,
            rotation,
            scale,
        })
    }

    fn read_object(&mut self) -> Result<SceneObjectSnapshot, CheckpointError> {
        let id = self.read_u32()?;
        let name = self.read_str()?;
        let transform = self.read_transform()?;
        let visible = self.read_bool()?;
        let material_id = if self.read_bool()? {
            Some(self.read_u32()?)
        } else {
            None
        };
        Ok(SceneObjectSnapshot {
            id,
            name,
            transform,
            visible,
            material_id,
        })
    }

    fn read_snapshot(&mut self) -> Result<SceneSnapshot, CheckpointError> {
        let obj_count = self.read_u32()? as usize;
        let mut objects = Vec::with_capacity(obj_count.min(1024));
        for _ in 0..obj_count {
            objects.push(self.read_object()?);
        }
        let mat_count = self.read_u32()? as usize;
        let mut material_colors = Vec::with_capacity(mat_count.min(1024));
        for _ in 0..mat_count {
            let id = self.read_u32()?;
            let color = [
                self.read_f32()?,
                self.read_f32()?,
                self.read_f32()?,
                self.read_f32()?,
            ];
            material_colors.push((id, color));
        }
        Ok(SceneSnapshot {
            objects,
            material_colors,
        })
    }

    fn read_command(&mut self) -> Result<SceneCommand, CheckpointError> {
        match self.read_u8()? {
            CMD_TRANSFORM => Ok(SceneCommand::TransformObject {
                object_id: self.read_u32()?,
                before: self.read_transform()?,
                after: self.read_transform()?,
            }),
            CMD_SET_NAME => Ok(SceneCommand::SetObjectName {
                object_id: self.read_u32()?,
                before: self.read_str()?,
                after: self.read_str()?,
            }),
            CMD_SET_VISIBILITY => Ok(SceneCommand::SetVisibility {
                object_id: self.read_u32()?,
                before: self.read_bool()?,
                after: self.read_bool()?,
            }),
            CMD_ADD_OBJECT => Ok(SceneCommand::AddObject {
                object: self.read_object()?,
            }),
            CMD_REMOVE_OBJECT => Ok(SceneCommand::RemoveObject {
                object: self.read_object()?,
            }),
            CMD_SET_MATERIAL_COLOR => Ok(SceneCommand::SetMaterialColor {
                material_id: self.read_u32()?,
                before: [
                    self.read_f32()?,
                    self.read_f32()?,
                    self.read_f32()?,
                    self.read_f32()?,
                ],
                after: [
                    self.read_f32()?,
                    self.read_f32()?,
                    self.read_f32()?,
                    self.read_f32()?,
                ],
            }),
            CMD_BATCH => {
                let n = self.read_u32()? as usize;
                let mut cmds = Vec::with_capacity(n.min(1024));
                for _ in 0..n {
                    cmds.push(self.read_command()?);
                }
                Ok(SceneCommand::Batch(cmds))
            }
            other => Err(CheckpointError::InvalidTag(other)),
        }
    }

    fn read_entry(&mut self) -> Result<HistoryEntry, CheckpointError> {
        let prev_revision = self.read_u64()?;
        let revision = self.read_u64()?;
        let label = self.read_str()?;
        let merge_key = if self.read_bool()? {
            Some(self.read_u64()?)
        } else {
            None
        };
        let command = self.read_command()?;
        Ok(HistoryEntry {
            prev_revision,
            revision,
            label,
            command,
            merge_key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_scene() -> SceneSnapshot {
        SceneSnapshot {
            objects: vec![SceneObjectSnapshot {
                id: 1,
                name: String::from("Cube"),
                transform: ObjectTransform::default(),
                visible: true,
                material_id: Some(0),
            }],
            material_colors: vec![(0, [0.8, 0.8, 0.8, 1.0])],
        }
    }

    #[test]
    fn coalesces_transform_drags_and_separates_distinct_gestures() {
        let mut scene = sample_scene();
        let mut history = SceneHistory::new(32);

        let t0 = ObjectTransform::default();
        let t1 = ObjectTransform {
            location: [1.0, 0.0, 0.0],
            ..t0
        };
        let t2 = ObjectTransform {
            location: [2.5, 1.0, 0.0],
            ..t0
        };
        let t3 = ObjectTransform {
            location: [4.0, 2.0, -1.0],
            ..t0
        };

        // Drag gesture #10: 3 updates coalesce into 1 undo entry.
        scene.object_mut(1).unwrap().transform = t1;
        history.push_transform_drag(1, 10, t0, t1, "Move Cube");
        scene.object_mut(1).unwrap().transform = t2;
        history.push_transform_drag(1, 10, t1, t2, "Move Cube");
        scene.object_mut(1).unwrap().transform = t3;
        history.push_transform_drag(1, 10, t2, t3, "Move Cube");

        assert_eq!(history.undo_len(), 1);
        assert!(history.is_dirty());

        // Distinct drag gesture #11 creates a second undo entry.
        let t4 = ObjectTransform {
            location: [4.0, 2.0, 5.0],
            ..t0
        };
        scene.object_mut(1).unwrap().transform = t4;
        history.push_transform_drag(1, 11, t3, t4, "Lift Cube");
        assert_eq!(history.undo_len(), 2);

        // Undo gesture #11 -> t3, undo gesture #10 -> back to t0 in one step!
        history.undo_on(&mut scene).unwrap();
        assert_eq!(scene.object(1).unwrap().transform, t3);
        history.undo_on(&mut scene).unwrap();
        assert_eq!(scene.object(1).unwrap().transform, t0);
        assert!(!history.is_dirty());
    }

    #[test]
    fn grouped_transactions_and_rollback() {
        let mut scene = sample_scene();
        let mut history = SceneHistory::new(16);

        // Nested grouped transaction flattens into a single undoable step.
        history.begin_transaction("Style & Rename");
        let rename = SceneCommand::SetObjectName {
            object_id: 1,
            before: String::from("Cube"),
            after: String::from("HeroCube"),
        };
        scene.apply_forward(&rename);
        history.push("Rename", rename, None);

        history.begin_transaction("Inner Visibility");
        let hide = SceneCommand::SetVisibility {
            object_id: 1,
            before: true,
            after: false,
        };
        scene.apply_forward(&hide);
        history.push("Hide", hide, None);
        assert!(history.commit_transaction().is_none()); // inner commit does not emit yet

        let rev = history.commit_transaction();
        assert!(rev.is_some());
        assert_eq!(history.undo_len(), 1);
        assert_eq!(scene.object(1).unwrap().name, "HeroCube");
        assert!(!scene.object(1).unwrap().visible);

        // Single undo reverts both rename and visibility.
        history.undo_on(&mut scene).unwrap();
        assert_eq!(scene.object(1).unwrap().name, "Cube");
        assert!(scene.object(1).unwrap().visible);

        // Rollback discards uncommitted edits and returns them in reverse order.
        history.begin_transaction("Cancelled Edit");
        let color = SceneCommand::SetMaterialColor {
            material_id: 0,
            before: [0.8, 0.8, 0.8, 1.0],
            after: [1.0, 0.0, 0.0, 1.0],
        };
        scene.apply_forward(&color);
        history.push("Tint", color, None);
        for cmd in history.rollback_transaction() {
            scene.apply_inverse(&cmd);
        }
        assert_eq!(scene.material_color(0), Some([0.8, 0.8, 0.8, 1.0]));
        assert_eq!(history.undo_len(), 0);
    }

    #[test]
    fn bounded_eviction_redo_truncation_and_dirty_save_point() {
        let mut scene = sample_scene();
        let mut history = SceneHistory::new(2);

        let cmd1 = SceneCommand::SetObjectName {
            object_id: 1,
            before: String::from("Cube"),
            after: String::from("A"),
        };
        scene.apply_forward(&cmd1);
        history.push("Rename A", cmd1, None);
        history.mark_saved();
        assert!(!history.is_dirty());

        let cmd2 = SceneCommand::SetObjectName {
            object_id: 1,
            before: String::from("A"),
            after: String::from("B"),
        };
        scene.apply_forward(&cmd2);
        history.push("Rename B", cmd2, None);
        assert!(history.is_dirty());

        // Undo back to save-point -> clean again.
        history.undo_on(&mut scene).unwrap();
        assert!(!history.is_dirty());
        assert_eq!(history.redo_len(), 1);

        // New edit truncates redo stack.
        let cmd3 = SceneCommand::SetObjectName {
            object_id: 1,
            before: String::from("A"),
            after: String::from("C"),
        };
        scene.apply_forward(&cmd3);
        history.push("Rename C", cmd3, None);
        assert_eq!(history.redo_len(), 0);
        assert!(history.is_dirty());

        // Push 2 more edits to evict the save-point from the bounded capacity=2 stack.
        let cmd4 = SceneCommand::SetObjectName {
            object_id: 1,
            before: String::from("C"),
            after: String::from("D"),
        };
        scene.apply_forward(&cmd4);
        history.push("Rename D", cmd4, None);

        let cmd5 = SceneCommand::SetObjectName {
            object_id: 1,
            before: String::from("D"),
            after: String::from("E"),
        };
        scene.apply_forward(&cmd5);
        history.push("Rename E", cmd5, None);

        assert_eq!(history.undo_len(), 2);
        // Even after undoing everything left in the stack, the evicted save-point is unreachable.
        history.undo_on(&mut scene).unwrap();
        history.undo_on(&mut scene).unwrap();
        assert!(history.is_dirty());
    }

    #[test]
    fn incremental_checkpoint_serialize_verify_and_crash_recovery() {
        let mut scene = sample_scene();
        let mut history = SceneHistory::new(64);

        // Base full checkpoint at rev 0.
        let base_rev = history.current_revision();
        let base_bytes = serialize_checkpoint(&CheckpointRecord::Full {
            revision: base_rev,
            snapshot: scene.clone(),
        });
        assert_eq!(
            deserialize_and_verify_checkpoint(&base_bytes).unwrap(),
            CheckpointRecord::Full {
                revision: 0,
                snapshot: scene.clone()
            }
        );

        // Apply edits for delta #1.
        let add_sphere = SceneCommand::AddObject {
            object: SceneObjectSnapshot {
                id: 2,
                name: String::from("Sphere"),
                transform: ObjectTransform {
                    location: [3.0, 0.0, 1.5],
                    ..ObjectTransform::default()
                },
                visible: true,
                material_id: None,
            },
        };
        scene.apply_forward(&add_sphere);
        history.push("Add Sphere", add_sphere, None);

        let d1_rev = history.current_revision();
        let d1_entries = history.entries_since(base_rev).unwrap();
        let delta1_bytes = serialize_checkpoint(&CheckpointRecord::Delta {
            from_revision: base_rev,
            to_revision: d1_rev,
            entries: d1_entries,
        });

        // Apply edits for delta #2.
        let tint = SceneCommand::SetMaterialColor {
            material_id: 0,
            before: [0.8, 0.8, 0.8, 1.0],
            after: [0.1, 0.6, 0.9, 1.0],
        };
        scene.apply_forward(&tint);
        history.push("Tint Cube", tint, None);

        let d2_rev = history.current_revision();
        let d2_entries = history.entries_since(d1_rev).unwrap();
        let delta2_bytes = serialize_checkpoint(&CheckpointRecord::Delta {
            from_revision: d1_rev,
            to_revision: d2_rev,
            entries: d2_entries,
        });

        // Bit-flip corruption must be rejected by FNV-1a checksum.
        let mut tampered = delta2_bytes.clone();
        tampered[12] ^= 0xFF;
        assert_eq!(
            deserialize_and_verify_checkpoint(&tampered),
            Err(CheckpointError::ChecksumMismatch)
        );

        // Full recovery from base + delta1 + delta2 matches live scene exactly.
        let recovered = recover_from_journal(&[&base_bytes, &delta1_bytes, &delta2_bytes]).unwrap();
        assert_eq!(recovered.snapshot, scene);
        assert_eq!(recovered.revision, d2_rev);
        assert_eq!(recovered.deltas_applied, 2);
        assert_eq!(recovered.corrupted_tail_frames, 0);

        // Crash mid-write: truncated tail frame still recovers cleanly up to delta1!
        let torn_delta2 = &delta2_bytes[..delta2_bytes.len() - 5];
        let partial = recover_from_journal(&[&base_bytes, &delta1_bytes, torn_delta2]).unwrap();
        assert_eq!(partial.revision, d1_rev);
        assert_eq!(partial.deltas_applied, 1);
        assert_eq!(partial.corrupted_tail_frames, 1);
        assert!(partial.snapshot.object(2).is_some());
        assert_eq!(partial.snapshot.material_color(0), Some([0.8, 0.8, 0.8, 1.0]));
    }
}
