// SPDX-License-Identifier: GPL-3.0-only
//! WebAssembly Component Model Canonical ABI core (`#![no_std]` + `alloc`).
//!
//! Implements the two foundational safety-critical pillars of the Component Model:
//! 1. **Resource Handle Lifecycle (`ResourceTable`, `ResourceRep`, `OwnHandle`, `BorrowHandle`)**:
//!    Tracks per-owner active borrow counts (`lend_count`) and unconditionally refuses
//!    `drop_own` (or `transfer_own`) while any active `BorrowHandle` still borrows the
//!    resource — eliminating cross-component use-after-free bugs.
//! 2. **Canonical ABI `lift` / `lower` Codec (`CanonType`, `CanonVal`, `CanonMemory`)**:
//!    Exact alignment, bounds, UTF-8, Unicode scalar, and discriminant validation for
//!    primitives, UTF-8 `string`, `list<T>`, `option<T>`, `result<T, E>`, `record`,
//!    `variant`, and resource handles (`own<R>` / `borrow<R>`).

use alloc::{
    boxed::Box,
    collections::BTreeMap,
    string::String,
    vec::Vec,
};
use core::fmt;

/// Maximum nesting depth allowed during recursive Canonical ABI `lift`/`lower`.
pub const MAX_CANON_DEPTH: usize = 32;

// ---------------------------------------------------------------------------
// Resource Table & Own/Borrow Lifecycle
// ---------------------------------------------------------------------------

/// Identifies a component resource type (e.g. `wasi:io/streams.input-stream`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceTypeId(pub u32);

/// Underlying 32-bit representation (`rep`) stored in a component resource table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceRep(pub u32);

/// Owned resource handle (`own<T>`). Dropping it destroys the underlying resource
/// only when its active borrow count (`lend_count`) is zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OwnHandle {
    pub id: u32,
    pub ty: ResourceTypeId,
}

/// Borrowed resource handle (`borrow<T>`). Keeps its owner alive until dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BorrowHandle {
    pub id: u32,
    pub ty: ResourceTypeId,
}

/// Errors returned by [`ResourceTable`] handle operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceError {
    /// Handle ID does not exist (never allocated or already dropped).
    InvalidHandle,
    /// Handle exists as the wrong kind (e.g., `borrow` passed where `own` expected).
    WrongHandleKind,
    /// Resource type ID does not match the handle's recorded type.
    TypeMismatch {
        expected: ResourceTypeId,
        actual: ResourceTypeId,
    },
    /// Refused `drop_own` / `transfer_own` because active `BorrowHandle`s still exist.
    ActiveBorrowsRemain { own_id: u32, borrow_count: u32 },
    /// Handle table reached its configured capacity or counter limit.
    TableFull,
}

impl fmt::Display for ResourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHandle => f.write_str("invalid or already-dropped resource handle"),
            Self::WrongHandleKind => f.write_str("wrong resource handle kind (own vs borrow)"),
            Self::TypeMismatch { .. } => f.write_str("resource handle type mismatch"),
            Self::ActiveBorrowsRemain { .. } => {
                f.write_str("cannot drop owned resource while active borrows exist")
            }
            Self::TableFull => f.write_str("resource handle table full"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum TableEntry {
    Own {
        ty: ResourceTypeId,
        rep: ResourceRep,
        lend_count: u32,
    },
    Borrow {
        ty: ResourceTypeId,
        rep: ResourceRep,
        owner_id: u32,
    },
}

/// Component Model resource table with strict Own/Borrow use-after-free protection.
#[derive(Clone, Debug)]
pub struct ResourceTable {
    entries: BTreeMap<u32, TableEntry>,
    next_id: u32,
    max_entries: usize,
}

impl Default for ResourceTable {
    fn default() -> Self {
        Self::new(4096)
    }
}

impl ResourceTable {
    /// Creates a new `ResourceTable` bounded to `max_entries` live handles.
    pub const fn new(max_entries: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            next_id: 1,
            max_entries,
        }
    }

    /// Number of currently live handles (both `own` and `borrow`).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no handles are currently live.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn alloc_id(&mut self) -> Result<u32, ResourceError> {
        if self.entries.len() >= self.max_entries {
            return Err(ResourceError::TableFull);
        }
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).ok_or(ResourceError::TableFull)?;
        Ok(id)
    }

    /// Allocates a new `own<ty>` handle backed by `rep`.
    pub fn new_own(
        &mut self,
        ty: ResourceTypeId,
        rep: ResourceRep,
    ) -> Result<OwnHandle, ResourceError> {
        let id = self.alloc_id()?;
        self.entries.insert(
            id,
            TableEntry::Own {
                ty,
                rep,
                lend_count: 0,
            },
        );
        Ok(OwnHandle { id, ty })
    }

    /// Creates a `borrow<ty>` handle lending from `own`, incrementing `own`'s borrow count.
    pub fn borrow(&mut self, own: OwnHandle) -> Result<BorrowHandle, ResourceError> {
        // Validate owner and read its rep first.
        let (owner_ty, rep, next_lend) = match self.entries.get(&own.id) {
            Some(TableEntry::Own {
                ty,
                rep,
                lend_count,
            }) => {
                if *ty != own.ty {
                    return Err(ResourceError::TypeMismatch {
                        expected: own.ty,
                        actual: *ty,
                    });
                }
                let next = lend_count.checked_add(1).ok_or(ResourceError::TableFull)?;
                (*ty, *rep, next)
            }
            Some(TableEntry::Borrow { .. }) => return Err(ResourceError::WrongHandleKind),
            None => return Err(ResourceError::InvalidHandle),
        };

        let borrow_id = self.alloc_id()?;
        if let Some(TableEntry::Own { lend_count, .. }) = self.entries.get_mut(&own.id) {
            *lend_count = next_lend;
        }
        self.entries.insert(
            borrow_id,
            TableEntry::Borrow {
                ty: owner_ty,
                rep,
                owner_id: own.id,
            },
        );
        Ok(BorrowHandle {
            id: borrow_id,
            ty: owner_ty,
        })
    }

    /// Resolves the [`ResourceRep`] of a live `OwnHandle`.
    pub fn rep_own(&self, own: OwnHandle) -> Result<ResourceRep, ResourceError> {
        match self.entries.get(&own.id) {
            Some(TableEntry::Own { ty, rep, .. }) => {
                if *ty != own.ty {
                    return Err(ResourceError::TypeMismatch {
                        expected: own.ty,
                        actual: *ty,
                    });
                }
                Ok(*rep)
            }
            Some(TableEntry::Borrow { .. }) => Err(ResourceError::WrongHandleKind),
            None => Err(ResourceError::InvalidHandle),
        }
    }

    /// Resolves the [`ResourceRep`] of a live `BorrowHandle`.
    pub fn rep_borrow(&self, borrow: BorrowHandle) -> Result<ResourceRep, ResourceError> {
        match self.entries.get(&borrow.id) {
            Some(TableEntry::Borrow { ty, rep, .. }) => {
                if *ty != borrow.ty {
                    return Err(ResourceError::TypeMismatch {
                        expected: borrow.ty,
                        actual: *ty,
                    });
                }
                Ok(*rep)
            }
            Some(TableEntry::Own { .. }) => Err(ResourceError::WrongHandleKind),
            None => Err(ResourceError::InvalidHandle),
        }
    }

    /// Returns the number of currently active borrows on `own`.
    pub fn lend_count(&self, own: OwnHandle) -> Result<u32, ResourceError> {
        match self.entries.get(&own.id) {
            Some(TableEntry::Own { ty, lend_count, .. }) => {
                if *ty != own.ty {
                    return Err(ResourceError::TypeMismatch {
                        expected: own.ty,
                        actual: *ty,
                    });
                }
                Ok(*lend_count)
            }
            Some(TableEntry::Borrow { .. }) => Err(ResourceError::WrongHandleKind),
            None => Err(ResourceError::InvalidHandle),
        }
    }

    /// Drops an active `BorrowHandle`, decrementing its owner's `lend_count`.
    pub fn drop_borrow(&mut self, borrow: BorrowHandle) -> Result<(), ResourceError> {
        let owner_id = match self.entries.get(&borrow.id) {
            Some(TableEntry::Borrow { ty, owner_id, .. }) => {
                if *ty != borrow.ty {
                    return Err(ResourceError::TypeMismatch {
                        expected: borrow.ty,
                        actual: *ty,
                    });
                }
                *owner_id
            }
            Some(TableEntry::Own { .. }) => return Err(ResourceError::WrongHandleKind),
            None => return Err(ResourceError::InvalidHandle),
        };

        self.entries.remove(&borrow.id);
        if let Some(TableEntry::Own { lend_count, .. }) = self.entries.get_mut(&owner_id) {
            *lend_count = lend_count.saturating_sub(1);
        }
        Ok(())
    }

    /// Drops an `OwnHandle` and returns its [`ResourceRep`] for destruction.
    ///
    /// **Use-after-free protection**: unconditionally refuses with
    /// [`ResourceError::ActiveBorrowsRemain`] if `lend_count > 0`, leaving the
    /// owner handle intact in the table.
    pub fn drop_own(&mut self, own: OwnHandle) -> Result<ResourceRep, ResourceError> {
        let rep = match self.entries.get(&own.id) {
            Some(TableEntry::Own {
                ty,
                rep,
                lend_count,
            }) => {
                if *ty != own.ty {
                    return Err(ResourceError::TypeMismatch {
                        expected: own.ty,
                        actual: *ty,
                    });
                }
                if *lend_count > 0 {
                    return Err(ResourceError::ActiveBorrowsRemain {
                        own_id: own.id,
                        borrow_count: *lend_count,
                    });
                }
                *rep
            }
            Some(TableEntry::Borrow { .. }) => return Err(ResourceError::WrongHandleKind),
            None => return Err(ResourceError::InvalidHandle),
        };

        self.entries.remove(&own.id);
        Ok(rep)
    }

    /// Transfers ownership out of this table (identical borrow-count guard to [`Self::drop_own`]).
    pub fn transfer_own(&mut self, own: OwnHandle) -> Result<ResourceRep, ResourceError> {
        self.drop_own(own)
    }
}

// ---------------------------------------------------------------------------
// Canonical ABI Types, Values, Memory, and Lift/Lower Codec
// ---------------------------------------------------------------------------

/// Errors returned by Canonical ABI `lift`, `lower`, or memory operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanonError {
    /// Memory range `[ptr, ptr + len)` exceeds linear memory bounds.
    OutOfBounds {
        ptr: u32,
        len: u32,
        mem_len: usize,
    },
    /// Pointer is not aligned to the Canonical ABI alignment of its type.
    UnalignedPointer { ptr: u32, align: u32 },
    /// Lifted `string` bytes are not valid UTF-8.
    InvalidUtf8,
    /// Lifted `char` code point is not a valid Unicode scalar value.
    InvalidChar(u32),
    /// Lifted `option`, `result`, or `variant` discriminant is out of range.
    InvalidDiscriminant { discriminant: u32, max: u32 },
    /// Value variant does not match the provided [`CanonType`].
    TypeMismatch,
    /// Guest `cabi_realloc` allocation failed (out of linear memory).
    AllocationFailed,
    /// Integer overflow computing byte offsets or sizes.
    ArithmeticOverflow,
    /// Type nesting exceeded [`MAX_CANON_DEPTH`].
    MaxDepthExceeded,
}

impl fmt::Display for CanonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfBounds { .. } => f.write_str("canonical ABI pointer out of bounds"),
            Self::UnalignedPointer { .. } => f.write_str("canonical ABI pointer unaligned"),
            Self::InvalidUtf8 => f.write_str("canonical ABI string is not valid UTF-8"),
            Self::InvalidChar(_) => f.write_str("canonical ABI char is not a valid Unicode scalar"),
            Self::InvalidDiscriminant { .. } => f.write_str("canonical ABI discriminant out of range"),
            Self::TypeMismatch => f.write_str("canonical ABI value does not match type"),
            Self::AllocationFailed => f.write_str("canonical ABI cabi_realloc out of memory"),
            Self::ArithmeticOverflow => f.write_str("canonical ABI offset arithmetic overflow"),
            Self::MaxDepthExceeded => f.write_str("canonical ABI type nesting depth exceeded"),
        }
    }
}

/// Canonical ABI type descriptor for layout calculation and `lift`/`lower` codec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CanonType {
    Bool,
    U8,
    S8,
    U16,
    S16,
    U32,
    S32,
    U64,
    S64,
    F32,
    F64,
    Char,
    String,
    List(Box<CanonType>),
    Option(Box<CanonType>),
    Result {
        ok: Option<Box<CanonType>>,
        err: Option<Box<CanonType>>,
    },
    Record(Vec<CanonType>),
    Variant(Vec<Option<CanonType>>),
    Own(ResourceTypeId),
    Borrow(ResourceTypeId),
}

/// Canonical ABI value representation.
#[derive(Clone, Debug, PartialEq)]
pub enum CanonVal {
    Bool(bool),
    U8(u8),
    S8(i8),
    U16(u16),
    S16(i16),
    U32(u32),
    S32(i32),
    U64(u64),
    S64(i64),
    F32(f32),
    F64(f64),
    Char(char),
    String(String),
    List(Vec<CanonVal>),
    Option(Option<Box<CanonVal>>),
    Result(Result<Option<Box<CanonVal>>, Option<Box<CanonVal>>>),
    Record(Vec<CanonVal>),
    Variant {
        discriminant: u32,
        payload: Option<Box<CanonVal>>,
    },
    Own(OwnHandle),
    Borrow(BorrowHandle),
}

/// Rounds `offset` up to the next multiple of power-of-two `align`.
#[inline]
pub fn align_to(offset: u32, align: u32) -> Result<u32, CanonError> {
    if align == 0 || !align.is_power_of_two() {
        return Err(CanonError::UnalignedPointer { ptr: offset, align });
    }
    let mask = align - 1;
    offset
        .checked_add(mask)
        .map(|v| v & !mask)
        .ok_or(CanonError::ArithmeticOverflow)
}

/// Discriminant byte width for a `variant` with `case_count` cases per the Component Model spec.
#[inline]
pub const fn discriminant_size(case_count: usize) -> u32 {
    if case_count <= 256 {
        1
    } else if case_count <= 65_536 {
        2
    } else {
        4
    }
}

impl CanonType {
    /// Canonical ABI alignment in bytes (always a power of two >= 1).
    pub fn align(&self) -> u32 {
        match self {
            Self::Bool | Self::U8 | Self::S8 => 1,
            Self::U16 | Self::S16 => 2,
            Self::U32
            | Self::S32
            | Self::F32
            | Self::Char
            | Self::String
            | Self::List(_)
            | Self::Own(_)
            | Self::Borrow(_) => 4,
            Self::U64 | Self::S64 | Self::F64 => 8,
            Self::Option(inner) => inner.align().max(1),
            Self::Result { ok, err } => {
                let oa = ok.as_deref().map(Self::align).unwrap_or(1);
                let ea = err.as_deref().map(Self::align).unwrap_or(1);
                oa.max(ea).max(1)
            }
            Self::Record(fields) => fields.iter().map(Self::align).max().unwrap_or(1),
            Self::Variant(cases) => {
                let da = discriminant_size(cases.len());
                let pa = cases
                    .iter()
                    .filter_map(|c| c.as_ref().map(Self::align))
                    .max()
                    .unwrap_or(1);
                da.max(pa)
            }
        }
    }

    /// Canonical ABI byte size in linear memory.
    pub fn size(&self) -> Result<u32, CanonError> {
        match self {
            Self::Bool | Self::U8 | Self::S8 => Ok(1),
            Self::U16 | Self::S16 => Ok(2),
            Self::U32 | Self::S32 | Self::F32 | Self::Char | Self::Own(_) | Self::Borrow(_) => {
                Ok(4)
            }
            Self::U64 | Self::S64 | Self::F64 | Self::String | Self::List(_) => Ok(8),
            Self::Option(inner) => {
                let align = self.align();
                let payload_off = align_to(1, inner.align())?;
                let end = payload_off
                    .checked_add(inner.size()?)
                    .ok_or(CanonError::ArithmeticOverflow)?;
                align_to(end, align)
            }
            Self::Result { ok, err } => {
                let align = self.align();
                let payload_align = ok
                    .as_deref()
                    .map(Self::align)
                    .unwrap_or(1)
                    .max(err.as_deref().map(Self::align).unwrap_or(1));
                let payload_off = align_to(1, payload_align)?;
                let ok_size = match ok.as_deref() {
                    Some(t) => t.size()?,
                    None => 0,
                };
                let err_size = match err.as_deref() {
                    Some(t) => t.size()?,
                    None => 0,
                };
                let end = payload_off
                    .checked_add(ok_size.max(err_size))
                    .ok_or(CanonError::ArithmeticOverflow)?;
                align_to(end, align)
            }
            Self::Record(fields) => {
                let align = self.align();
                let mut off = 0u32;
                for f in fields {
                    off = align_to(off, f.align())?;
                    off = off
                        .checked_add(f.size()?)
                        .ok_or(CanonError::ArithmeticOverflow)?;
                }
                align_to(off, align)
            }
            Self::Variant(cases) => {
                let align = self.align();
                let disc = discriminant_size(cases.len());
                let payload_align = cases
                    .iter()
                    .filter_map(|c| c.as_ref().map(Self::align))
                    .max()
                    .unwrap_or(1);
                let payload_off = align_to(disc, payload_align)?;
                let mut max_payload = 0u32;
                for c in cases.iter().flatten() {
                    max_payload = max_payload.max(c.size()?);
                }
                let end = payload_off
                    .checked_add(max_payload)
                    .ok_or(CanonError::ArithmeticOverflow)?;
                align_to(end, align)
            }
        }
    }
}

/// Linear memory buffer with a bump `cabi_realloc` allocator for Canonical ABI lowering/lifting.
#[derive(Clone, Debug)]
pub struct CanonMemory {
    data: Vec<u8>,
    bump: u32,
}

impl CanonMemory {
    /// Allocates a zeroed linear memory buffer of `size` bytes (reserving offset 0 as null).
    pub fn new(size: usize) -> Self {
        Self {
            data: alloc::vec![0u8; size],
            bump: 8.min(size as u32),
        }
    }

    /// Creates a `CanonMemory` from an existing byte buffer, starting `cabi_realloc` at `bump`.
    pub fn from_bytes(data: Vec<u8>, bump: u32) -> Self {
        Self { data, bump }
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.data
    }

    /// Canonical ABI `cabi_realloc(old_ptr, old_size, align, new_size)`.
    pub fn cabi_realloc(
        &mut self,
        old_ptr: u32,
        old_size: u32,
        align: u32,
        new_size: u32,
    ) -> Result<u32, CanonError> {
        if align == 0 || !align.is_power_of_two() {
            return Err(CanonError::UnalignedPointer { ptr: 0, align });
        }
        if new_size == 0 {
            return Ok(align);
        }
        let start = align_to(self.bump, align)?;
        let end = start
            .checked_add(new_size)
            .ok_or(CanonError::AllocationFailed)?;
        if (end as usize) > self.data.len() {
            return Err(CanonError::AllocationFailed);
        }
        if old_size > 0 {
            let old_end = old_ptr
                .checked_add(old_size)
                .ok_or(CanonError::ArithmeticOverflow)?;
            if (old_end as usize) > self.data.len() {
                return Err(CanonError::OutOfBounds {
                    ptr: old_ptr,
                    len: old_size,
                    mem_len: self.data.len(),
                });
            }
            let copy_len = (old_size.min(new_size)) as usize;
            self.data
                .copy_within(old_ptr as usize..old_ptr as usize + copy_len, start as usize);
        }
        self.bump = end;
        Ok(start)
    }

    /// Validates alignment and bounds, returning an immutable byte slice.
    pub fn checked_slice(&self, ptr: u32, len: u32, align: u32) -> Result<&[u8], CanonError> {
        if align == 0 || !align.is_power_of_two() || (ptr & (align - 1)) != 0 {
            return Err(CanonError::UnalignedPointer { ptr, align });
        }
        let end = ptr
            .checked_add(len)
            .ok_or(CanonError::OutOfBounds {
                ptr,
                len,
                mem_len: self.data.len(),
            })?;
        if (end as usize) > self.data.len() {
            return Err(CanonError::OutOfBounds {
                ptr,
                len,
                mem_len: self.data.len(),
            });
        }
        Ok(&self.data[ptr as usize..end as usize])
    }

    /// Validates alignment and bounds, returning a mutable byte slice.
    pub fn checked_slice_mut(
        &mut self,
        ptr: u32,
        len: u32,
        align: u32,
    ) -> Result<&mut [u8], CanonError> {
        if align == 0 || !align.is_power_of_two() || (ptr & (align - 1)) != 0 {
            return Err(CanonError::UnalignedPointer { ptr, align });
        }
        let mem_len = self.data.len();
        let end = ptr.checked_add(len).ok_or(CanonError::OutOfBounds {
            ptr,
            len,
            mem_len,
        })?;
        if (end as usize) > mem_len {
            return Err(CanonError::OutOfBounds {
                ptr,
                len,
                mem_len,
            });
        }
        Ok(&mut self.data[ptr as usize..end as usize])
    }

    fn read_u8(&self, ptr: u32) -> Result<u8, CanonError> {
        Ok(self.checked_slice(ptr, 1, 1)?[0])
    }
    fn read_u16(&self, ptr: u32) -> Result<u16, CanonError> {
        let b = self.checked_slice(ptr, 2, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn read_u32(&self, ptr: u32) -> Result<u32, CanonError> {
        let b = self.checked_slice(ptr, 4, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn read_u64(&self, ptr: u32) -> Result<u64, CanonError> {
        let b = self.checked_slice(ptr, 8, 8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn write_u8(&mut self, ptr: u32, v: u8) -> Result<(), CanonError> {
        self.checked_slice_mut(ptr, 1, 1)?[0] = v;
        Ok(())
    }
    fn write_u16(&mut self, ptr: u32, v: u16) -> Result<(), CanonError> {
        self.checked_slice_mut(ptr, 2, 2)?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    fn write_u32(&mut self, ptr: u32, v: u32) -> Result<(), CanonError> {
        self.checked_slice_mut(ptr, 4, 4)?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    fn write_u64(&mut self, ptr: u32, v: u64) -> Result<(), CanonError> {
        self.checked_slice_mut(ptr, 8, 8)?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
}

/// Allocates an aligned slot via `cabi_realloc` and lowers `val` into `mem`.
pub fn lower_alloc(
    mem: &mut CanonMemory,
    ty: &CanonType,
    val: &CanonVal,
) -> Result<u32, CanonError> {
    let size = ty.size()?;
    let align = ty.align();
    let ptr = mem.cabi_realloc(0, 0, align, size)?;
    lower(mem, ptr, ty, val)?;
    Ok(ptr)
}

/// Lowers `val` into linear memory `mem` at `ptr` according to `ty`, enforcing
/// exact alignment and bounds checks.
pub fn lower(
    mem: &mut CanonMemory,
    ptr: u32,
    ty: &CanonType,
    val: &CanonVal,
) -> Result<(), CanonError> {
    lower_inner(mem, ptr, ty, val, 0)
}

fn lower_inner(
    mem: &mut CanonMemory,
    ptr: u32,
    ty: &CanonType,
    val: &CanonVal,
    depth: usize,
) -> Result<(), CanonError> {
    if depth > MAX_CANON_DEPTH {
        return Err(CanonError::MaxDepthExceeded);
    }
    let align = ty.align();
    let size = ty.size()?;
    // Pre-validate the entire slot's alignment and bounds.
    let _ = mem.checked_slice(ptr, size, align)?;

    match (ty, val) {
        (CanonType::Bool, CanonVal::Bool(v)) => mem.write_u8(ptr, u8::from(*v)),
        (CanonType::U8, CanonVal::U8(v)) => mem.write_u8(ptr, *v),
        (CanonType::S8, CanonVal::S8(v)) => mem.write_u8(ptr, *v as u8),
        (CanonType::U16, CanonVal::U16(v)) => mem.write_u16(ptr, *v),
        (CanonType::S16, CanonVal::S16(v)) => mem.write_u16(ptr, *v as u16),
        (CanonType::U32, CanonVal::U32(v)) => mem.write_u32(ptr, *v),
        (CanonType::S32, CanonVal::S32(v)) => mem.write_u32(ptr, *v as u32),
        (CanonType::U64, CanonVal::U64(v)) => mem.write_u64(ptr, *v),
        (CanonType::S64, CanonVal::S64(v)) => mem.write_u64(ptr, *v as u64),
        (CanonType::F32, CanonVal::F32(v)) => mem.write_u32(ptr, v.to_bits()),
        (CanonType::F64, CanonVal::F64(v)) => mem.write_u64(ptr, v.to_bits()),
        (CanonType::Char, CanonVal::Char(c)) => mem.write_u32(ptr, *c as u32),
        (CanonType::Own(expected_ty), CanonVal::Own(h)) => {
            if h.ty != *expected_ty {
                return Err(CanonError::TypeMismatch);
            }
            mem.write_u32(ptr, h.id)
        }
        (CanonType::Borrow(expected_ty), CanonVal::Borrow(h)) => {
            if h.ty != *expected_ty {
                return Err(CanonError::TypeMismatch);
            }
            mem.write_u32(ptr, h.id)
        }
        (CanonType::String, CanonVal::String(s)) => {
            let bytes = s.as_bytes();
            let byte_len = u32::try_from(bytes.len()).map_err(|_| CanonError::ArithmeticOverflow)?;
            let data_ptr = if byte_len == 0 {
                0
            } else {
                let p = mem.cabi_realloc(0, 0, 1, byte_len)?;
                mem.checked_slice_mut(p, byte_len, 1)?.copy_from_slice(bytes);
                p
            };
            mem.write_u32(ptr, data_ptr)?;
            mem.write_u32(
                ptr.checked_add(4).ok_or(CanonError::ArithmeticOverflow)?,
                byte_len,
            )
        }
        (CanonType::List(elem_ty), CanonVal::List(elems)) => {
            let elem_align = elem_ty.align();
            let elem_size = elem_ty.size()?;
            let count = u32::try_from(elems.len()).map_err(|_| CanonError::ArithmeticOverflow)?;
            let total_bytes = count
                .checked_mul(elem_size)
                .ok_or(CanonError::ArithmeticOverflow)?;
            let data_ptr = if count == 0 {
                elem_align
            } else {
                let p = mem.cabi_realloc(0, 0, elem_align, total_bytes)?;
                for (i, item) in elems.iter().enumerate() {
                    let elem_off = (i as u32)
                        .checked_mul(elem_size)
                        .and_then(|o| p.checked_add(o))
                        .ok_or(CanonError::ArithmeticOverflow)?;
                    lower_inner(mem, elem_off, elem_ty, item, depth + 1)?;
                }
                p
            };
            mem.write_u32(ptr, data_ptr)?;
            mem.write_u32(
                ptr.checked_add(4).ok_or(CanonError::ArithmeticOverflow)?,
                count,
            )
        }
        (CanonType::Option(inner_ty), CanonVal::Option(opt)) => match opt {
            None => mem.write_u8(ptr, 0),
            Some(inner_val) => {
                mem.write_u8(ptr, 1)?;
                let payload_off = align_to(1, inner_ty.align())?;
                let payload_ptr = ptr
                    .checked_add(payload_off)
                    .ok_or(CanonError::ArithmeticOverflow)?;
                lower_inner(mem, payload_ptr, inner_ty, inner_val, depth + 1)
            }
        },
        (CanonType::Result { ok, err }, CanonVal::Result(res)) => {
            let payload_align = ok
                .as_deref()
                .map(CanonType::align)
                .unwrap_or(1)
                .max(err.as_deref().map(CanonType::align).unwrap_or(1));
            let payload_off = align_to(1, payload_align)?;
            let payload_ptr = ptr
                .checked_add(payload_off)
                .ok_or(CanonError::ArithmeticOverflow)?;
            match res {
                Ok(val_opt) => {
                    mem.write_u8(ptr, 0)?;
                    match (ok.as_deref(), val_opt.as_deref()) {
                        (Some(t), Some(v)) => lower_inner(mem, payload_ptr, t, v, depth + 1),
                        (None, None) => Ok(()),
                        _ => Err(CanonError::TypeMismatch),
                    }
                }
                Err(val_opt) => {
                    mem.write_u8(ptr, 1)?;
                    match (err.as_deref(), val_opt.as_deref()) {
                        (Some(t), Some(v)) => lower_inner(mem, payload_ptr, t, v, depth + 1),
                        (None, None) => Ok(()),
                        _ => Err(CanonError::TypeMismatch),
                    }
                }
            }
        }
        (CanonType::Record(field_tys), CanonVal::Record(field_vals)) => {
            if field_tys.len() != field_vals.len() {
                return Err(CanonError::TypeMismatch);
            }
            let mut off = 0u32;
            for (ft, fv) in field_tys.iter().zip(field_vals.iter()) {
                off = align_to(off, ft.align())?;
                let field_ptr = ptr
                    .checked_add(off)
                    .ok_or(CanonError::ArithmeticOverflow)?;
                lower_inner(mem, field_ptr, ft, fv, depth + 1)?;
                off = off
                    .checked_add(ft.size()?)
                    .ok_or(CanonError::ArithmeticOverflow)?;
            }
            Ok(())
        }
        (
            CanonType::Variant(cases),
            CanonVal::Variant {
                discriminant,
                payload,
            },
        ) => {
            let idx = *discriminant as usize;
            if idx >= cases.len() {
                return Err(CanonError::InvalidDiscriminant {
                    discriminant: *discriminant,
                    max: cases.len().saturating_sub(1) as u32,
                });
            }
            let disc_size = discriminant_size(cases.len());
            match disc_size {
                1 => mem.write_u8(ptr, *discriminant as u8)?,
                2 => mem.write_u16(ptr, *discriminant as u16)?,
                _ => mem.write_u32(ptr, *discriminant)?,
            }
            let payload_align = cases
                .iter()
                .filter_map(|c| c.as_ref().map(CanonType::align))
                .max()
                .unwrap_or(1);
            let payload_off = align_to(disc_size, payload_align)?;
            let payload_ptr = ptr
                .checked_add(payload_off)
                .ok_or(CanonError::ArithmeticOverflow)?;
            match (&cases[idx], payload.as_deref()) {
                (Some(t), Some(v)) => lower_inner(mem, payload_ptr, t, v, depth + 1),
                (None, None) => Ok(()),
                _ => Err(CanonError::TypeMismatch),
            }
        }
        _ => Err(CanonError::TypeMismatch),
    }
}

/// Lifts a [`CanonVal`] from linear memory `mem` at `ptr` according to `ty`,
/// enforcing exact alignment, bounds, UTF-8, Unicode scalar, and discriminant checks.
pub fn lift(mem: &CanonMemory, ptr: u32, ty: &CanonType) -> Result<CanonVal, CanonError> {
    lift_inner(mem, ptr, ty, 0)
}

fn lift_inner(
    mem: &CanonMemory,
    ptr: u32,
    ty: &CanonType,
    depth: usize,
) -> Result<CanonVal, CanonError> {
    if depth > MAX_CANON_DEPTH {
        return Err(CanonError::MaxDepthExceeded);
    }
    let align = ty.align();
    let size = ty.size()?;
    let _ = mem.checked_slice(ptr, size, align)?;

    match ty {
        CanonType::Bool => Ok(CanonVal::Bool(mem.read_u8(ptr)? != 0)),
        CanonType::U8 => Ok(CanonVal::U8(mem.read_u8(ptr)?)),
        CanonType::S8 => Ok(CanonVal::S8(mem.read_u8(ptr)? as i8)),
        CanonType::U16 => Ok(CanonVal::U16(mem.read_u16(ptr)?)),
        CanonType::S16 => Ok(CanonVal::S16(mem.read_u16(ptr)? as i16)),
        CanonType::U32 => Ok(CanonVal::U32(mem.read_u32(ptr)?)),
        CanonType::S32 => Ok(CanonVal::S32(mem.read_u32(ptr)? as i32)),
        CanonType::U64 => Ok(CanonVal::U64(mem.read_u64(ptr)?)),
        CanonType::S64 => Ok(CanonVal::S64(mem.read_u64(ptr)? as i64)),
        CanonType::F32 => Ok(CanonVal::F32(f32::from_bits(mem.read_u32(ptr)?))),
        CanonType::F64 => Ok(CanonVal::F64(f64::from_bits(mem.read_u64(ptr)?))),
        CanonType::Char => {
            let code = mem.read_u32(ptr)?;
            let ch = char::from_u32(code).ok_or(CanonError::InvalidChar(code))?;
            Ok(CanonVal::Char(ch))
        }
        CanonType::Own(res_ty) => Ok(CanonVal::Own(OwnHandle {
            id: mem.read_u32(ptr)?,
            ty: *res_ty,
        })),
        CanonType::Borrow(res_ty) => Ok(CanonVal::Borrow(BorrowHandle {
            id: mem.read_u32(ptr)?,
            ty: *res_ty,
        })),
        CanonType::String => {
            let data_ptr = mem.read_u32(ptr)?;
            let byte_len =
                mem.read_u32(ptr.checked_add(4).ok_or(CanonError::ArithmeticOverflow)?)?;
            let bytes = mem.checked_slice(data_ptr, byte_len, 1)?;
            let s = core::str::from_utf8(bytes).map_err(|_| CanonError::InvalidUtf8)?;
            Ok(CanonVal::String(String::from(s)))
        }
        CanonType::List(elem_ty) => {
            let data_ptr = mem.read_u32(ptr)?;
            let count = mem.read_u32(ptr.checked_add(4).ok_or(CanonError::ArithmeticOverflow)?)?;
            let elem_align = elem_ty.align();
            let elem_size = elem_ty.size()?;
            let total_bytes = count
                .checked_mul(elem_size)
                .ok_or(CanonError::ArithmeticOverflow)?;
            // Validate alignment & bounds of the whole contiguous backing array first.
            let _ = mem.checked_slice(data_ptr, total_bytes, elem_align)?;
            let mut items = Vec::with_capacity((count as usize).min(1024));
            for i in 0..count {
                let elem_ptr = i
                    .checked_mul(elem_size)
                    .and_then(|o| data_ptr.checked_add(o))
                    .ok_or(CanonError::ArithmeticOverflow)?;
                items.push(lift_inner(mem, elem_ptr, elem_ty, depth + 1)?);
            }
            Ok(CanonVal::List(items))
        }
        CanonType::Option(inner_ty) => {
            let disc = mem.read_u8(ptr)?;
            match disc {
                0 => Ok(CanonVal::Option(None)),
                1 => {
                    let payload_off = align_to(1, inner_ty.align())?;
                    let payload_ptr = ptr
                        .checked_add(payload_off)
                        .ok_or(CanonError::ArithmeticOverflow)?;
                    let inner = lift_inner(mem, payload_ptr, inner_ty, depth + 1)?;
                    Ok(CanonVal::Option(Some(Box::new(inner))))
                }
                other => Err(CanonError::InvalidDiscriminant {
                    discriminant: other as u32,
                    max: 1,
                }),
            }
        }
        CanonType::Result { ok, err } => {
            let disc = mem.read_u8(ptr)?;
            let payload_align = ok
                .as_deref()
                .map(CanonType::align)
                .unwrap_or(1)
                .max(err.as_deref().map(CanonType::align).unwrap_or(1));
            let payload_off = align_to(1, payload_align)?;
            let payload_ptr = ptr
                .checked_add(payload_off)
                .ok_or(CanonError::ArithmeticOverflow)?;
            match disc {
                0 => {
                    let v = match ok.as_deref() {
                        Some(t) => Some(Box::new(lift_inner(mem, payload_ptr, t, depth + 1)?)),
                        None => None,
                    };
                    Ok(CanonVal::Result(Ok(v)))
                }
                1 => {
                    let v = match err.as_deref() {
                        Some(t) => Some(Box::new(lift_inner(mem, payload_ptr, t, depth + 1)?)),
                        None => None,
                    };
                    Ok(CanonVal::Result(Err(v)))
                }
                other => Err(CanonError::InvalidDiscriminant {
                    discriminant: other as u32,
                    max: 1,
                }),
            }
        }
        CanonType::Record(field_tys) => {
            let mut off = 0u32;
            let mut fields = Vec::with_capacity(field_tys.len());
            for ft in field_tys {
                off = align_to(off, ft.align())?;
                let field_ptr = ptr
                    .checked_add(off)
                    .ok_or(CanonError::ArithmeticOverflow)?;
                fields.push(lift_inner(mem, field_ptr, ft, depth + 1)?);
                off = off
                    .checked_add(ft.size()?)
                    .ok_or(CanonError::ArithmeticOverflow)?;
            }
            Ok(CanonVal::Record(fields))
        }
        CanonType::Variant(cases) => {
            if cases.is_empty() {
                return Err(CanonError::InvalidDiscriminant {
                    discriminant: 0,
                    max: 0,
                });
            }
            let disc_size = discriminant_size(cases.len());
            let disc = match disc_size {
                1 => mem.read_u8(ptr)? as u32,
                2 => mem.read_u16(ptr)? as u32,
                _ => mem.read_u32(ptr)?,
            };
            let idx = disc as usize;
            if idx >= cases.len() {
                return Err(CanonError::InvalidDiscriminant {
                    discriminant: disc,
                    max: (cases.len() - 1) as u32,
                });
            }
            let payload_align = cases
                .iter()
                .filter_map(|c| c.as_ref().map(CanonType::align))
                .max()
                .unwrap_or(1);
            let payload_off = align_to(disc_size, payload_align)?;
            let payload_ptr = ptr
                .checked_add(payload_off)
                .ok_or(CanonError::ArithmeticOverflow)?;
            let payload = match &cases[idx] {
                Some(t) => Some(Box::new(lift_inner(mem, payload_ptr, t, depth + 1)?)),
                None => None,
            };
            Ok(CanonVal::Variant {
                discriminant: disc,
                payload,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn resource_table_refuses_drop_own_while_borrows_exist_preventing_uaf() {
        let mut table = ResourceTable::default();
        let stream_ty = ResourceTypeId(1);
        let dir_ty = ResourceTypeId(2);

        let own = table.new_own(stream_ty, ResourceRep(0xCAFE)).unwrap();
        assert_eq!(table.rep_own(own), Ok(ResourceRep(0xCAFE)));
        assert_eq!(table.lend_count(own), Ok(0));

        // Take two concurrent borrows.
        let b1 = table.borrow(own).unwrap();
        let b2 = table.borrow(own).unwrap();
        assert_eq!(table.lend_count(own), Ok(2));
        assert_eq!(table.rep_borrow(b1), Ok(ResourceRep(0xCAFE)));
        assert_eq!(table.rep_borrow(b2), Ok(ResourceRep(0xCAFE)));

        // Attempting to drop or transfer `own` while borrows are active MUST fail!
        assert_eq!(
            table.drop_own(own),
            Err(ResourceError::ActiveBorrowsRemain {
                own_id: own.id,
                borrow_count: 2,
            })
        );
        assert_eq!(
            table.transfer_own(own),
            Err(ResourceError::ActiveBorrowsRemain {
                own_id: own.id,
                borrow_count: 2,
            })
        );

        // Drop first borrow -> still 1 active borrow, drop_own still refused.
        table.drop_borrow(b1).unwrap();
        assert_eq!(table.rep_borrow(b1), Err(ResourceError::InvalidHandle));
        assert_eq!(table.lend_count(own), Ok(1));
        assert_eq!(
            table.drop_own(own),
            Err(ResourceError::ActiveBorrowsRemain {
                own_id: own.id,
                borrow_count: 1,
            })
        );

        // Wrong type check.
        assert_eq!(
            table.rep_own(OwnHandle {
                id: own.id,
                ty: dir_ty
            }),
            Err(ResourceError::TypeMismatch {
                expected: dir_ty,
                actual: stream_ty,
            })
        );

        // Drop final borrow -> now drop_own succeeds and returns the rep.
        table.drop_borrow(b2).unwrap();
        assert_eq!(table.lend_count(own), Ok(0));
        assert_eq!(table.drop_own(own), Ok(ResourceRep(0xCAFE)));
        // Double-drop is rejected as InvalidHandle.
        assert_eq!(table.drop_own(own), Err(ResourceError::InvalidHandle));
        assert!(table.is_empty());
    }

    #[test]
    fn canonical_abi_lift_lower_roundtrip_string_list_option_result_record_variant() {
        let mut mem = CanonMemory::new(4096);

        // Record { flag: bool, count: u64, label: string, tags: list<string>, opt: option<u32> }
        // Exercises mixed 1-byte, 8-byte, and 4-byte field alignment padding.
        let rec_ty = CanonType::Record(vec![
            CanonType::Bool,
            CanonType::U64,
            CanonType::String,
            CanonType::List(Box::new(CanonType::String)),
            CanonType::Option(Box::new(CanonType::U32)),
        ]);
        assert_eq!(rec_ty.align(), 8);
        // Layout:
        //   0: bool (1) + 7 pad
        //   8: u64 (8)
        //  16: string (8)
        //  24: list<string> (8)
        //  32: option<u32> (8: disc 1 + 3 pad + u32 4)
        //  total = 40
        assert_eq!(rec_ty.size().unwrap(), 40);

        let rec_val = CanonVal::Record(vec![
            CanonVal::Bool(true),
            CanonVal::U64(0x1122_3344_5566_7788),
            CanonVal::String(String::from("hello SexOS")),
            CanonVal::List(vec![
                CanonVal::String(String::from("wasip2")),
                CanonVal::String(String::from("component-model")),
                CanonVal::String(String::from("")),
            ]),
            CanonVal::Option(Some(Box::new(CanonVal::U32(99)))),
        ]);

        let ptr = lower_alloc(&mut mem, &rec_ty, &rec_val).unwrap();
        assert_eq!(ptr % 8, 0);
        let lifted = lift(&mem, ptr, &rec_ty).unwrap();
        assert_eq!(lifted, rec_val);

        // Result<record, string>: test both Ok and Err arms.
        let res_ty = CanonType::Result {
            ok: Some(Box::new(rec_ty.clone())),
            err: Some(Box::new(CanonType::String)),
        };
        let ok_val = CanonVal::Result(Ok(Some(Box::new(rec_val.clone()))));
        let ok_ptr = lower_alloc(&mut mem, &res_ty, &ok_val).unwrap();
        assert_eq!(lift(&mem, ok_ptr, &res_ty).unwrap(), ok_val);

        let err_val = CanonVal::Result(Err(Some(Box::new(CanonVal::String(String::from(
            "permission denied",
        ))))));
        let err_ptr = lower_alloc(&mut mem, &res_ty, &err_val).unwrap();
        assert_eq!(lift(&mem, err_ptr, &res_ty).unwrap(), err_val);

        // Variant: unit case, u16 case, list<u64> case.
        let var_ty = CanonType::Variant(vec![
            None,
            Some(CanonType::U16),
            Some(CanonType::List(Box::new(CanonType::U64))),
        ]);
        let v0 = CanonVal::Variant {
            discriminant: 0,
            payload: None,
        };
        let v2 = CanonVal::Variant {
            discriminant: 2,
            payload: Some(Box::new(CanonVal::List(vec![
                CanonVal::U64(1),
                CanonVal::U64(u64::MAX),
            ]))),
        };
        let p0 = lower_alloc(&mut mem, &var_ty, &v0).unwrap();
        let p2 = lower_alloc(&mut mem, &var_ty, &v2).unwrap();
        assert_eq!(lift(&mem, p0, &var_ty).unwrap(), v0);
        assert_eq!(lift(&mem, p2, &var_ty).unwrap(), v2);
    }

    #[test]
    fn canonical_abi_rejects_unaligned_oob_invalid_utf8_and_bad_discriminant() {
        let mut mem = CanonMemory::new(64);

        // Unaligned pointer for u32 (align 4).
        assert_eq!(
            lift(&mem, 3, &CanonType::U32),
            Err(CanonError::UnalignedPointer { ptr: 3, align: 4 })
        );

        // Out-of-bounds pointer.
        assert_eq!(
            lift(&mem, 60, &CanonType::U64),
            Err(CanonError::UnalignedPointer { ptr: 60, align: 8 })
        );
        assert_eq!(
            lift(&mem, 64, &CanonType::U64),
            Err(CanonError::OutOfBounds {
                ptr: 64,
                len: 8,
                mem_len: 64,
            })
        );

        // Invalid UTF-8 string bytes.
        mem.as_mut_slice()[32..35].copy_from_slice(&[0xFF, 0xFE, 0xFD]);
        mem.as_mut_slice()[8..12].copy_from_slice(&32u32.to_le_bytes());
        mem.as_mut_slice()[12..16].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(lift(&mem, 8, &CanonType::String), Err(CanonError::InvalidUtf8));

        // Invalid UTF-16 surrogate char (0xD800).
        mem.as_mut_slice()[16..20].copy_from_slice(&0xD800u32.to_le_bytes());
        assert_eq!(
            lift(&mem, 16, &CanonType::Char),
            Err(CanonError::InvalidChar(0xD800))
        );

        // Invalid option discriminant (2).
        mem.as_mut_slice()[24] = 2;
        assert_eq!(
            lift(&mem, 24, &CanonType::Option(Box::new(CanonType::U32))),
            Err(CanonError::InvalidDiscriminant {
                discriminant: 2,
                max: 1,
            })
        );

        // List with unaligned element backing pointer (u64 requires align 8, point at 12).
        mem.as_mut_slice()[40..44].copy_from_slice(&12u32.to_le_bytes());
        mem.as_mut_slice()[44..48].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            lift(&mem, 40, &CanonType::List(Box::new(CanonType::U64))),
            Err(CanonError::UnalignedPointer { ptr: 12, align: 8 })
        );
    }
}
