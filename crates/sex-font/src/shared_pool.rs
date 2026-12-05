// SPDX-License-Identifier: GPL-3.0-only
//! Zero-copy, content-addressed read-only shared font pool (`SXFP` v1).
//!
//! Instead of embedding megabytes of duplicate static Geist / JetBrains Mono TTF
//! bytes inside every application binary, SexOS can pack all system font faces into
//! a single read-only shared physical memory region mapped into every process.
//!
//! ## Wire Layout (`SXFP` v1, little-endian)
//!
//! - **Header (32 bytes, offset `0..32`)**:
//!   - `0..4`:   magic `b"SXFP"`
//!   - `4..6`:   version `u16` (`1`)
//!   - `6..8`:   flags `u16` (`0`)
//!   - `8..12`:  `entry_count: u32`
//!   - `12..16`: reserved `u32` (`0`)
//!   - `16..24`: `total_len: u64` (bytes covered by header + directory + payloads)
//!   - `24..32`: `table_checksum: u64` (FNV-1a 64-bit over header `0..24` + directory)
//! - **Directory (`entry_count * 32` bytes, offset `32..`)**:
//!   - `0..8`:   `family_hash: u64` (case-insensitive ASCII FNV-1a of family name)
//!   - `8..10`:  `weight: u16` (OpenType `OS/2` weight class, e.g. 400/500/600/700)
//!   - `10`:     `italic: u8` (`0` or `1`)
//!   - `11`:     reserved `u8` (`0`)
//!   - `12..16`: `offset: u32` (8-byte aligned payload offset from start of pool)
//!   - `16..20`: `len: u32` (payload byte length)
//!   - `20..24`: reserved `u32` (`0`)
//!   - `24..32`: `sha_or_fnv: u64` (FNV-1a 64-bit content hash of payload bytes)
//! - **Payloads**: 8-byte aligned raw font bytes. Identical payloads are
//!   content-addressed and deduplicated so multiple entries can share one slice.

use crate::{Font, Weight};

/// Four-byte file/region magic (`SXFP`).
pub const MAGIC: [u8; 4] = *b"SXFP";
/// Current format version.
pub const VERSION: u16 = 1;
/// Byte size of the fixed pool header.
pub const HEADER_SIZE: usize = 32;
/// Byte size of each directory entry.
pub const ENTRY_SIZE: usize = 32;
/// Payload alignment in bytes.
pub const PAYLOAD_ALIGN: usize = 8;

/// FNV-1a 64-bit offset basis.
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a 64-bit prime.
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Computes the 64-bit FNV-1a hash of `bytes`.
pub const fn fnv1a_64(bytes: &[u8]) -> u64 {
    fnv1a_64_update(FNV_OFFSET_BASIS, bytes)
}

/// Continues an incremental 64-bit FNV-1a hash over `bytes`.
pub const fn fnv1a_64_update(mut hash: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
        i += 1;
    }
    hash
}

/// Computes the canonical case-insensitive ASCII FNV-1a hash for a font family name.
pub const fn family_hash(name: &str) -> u64 {
    let bytes = name.as_bytes();
    let mut hash = FNV_OFFSET_BASIS;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let lower = if b >= b'A' && b <= b'Z' { b + 32 } else { b };
        hash ^= lower as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
        i += 1;
    }
    hash
}

/// Precomputed family hash for `"Geist Sans"`.
pub const FAMILY_GEIST_SANS: u64 = family_hash("Geist Sans");
/// Precomputed family hash for `"Geist Mono"`.
pub const FAMILY_GEIST_MONO: u64 = family_hash("Geist Mono");
/// Precomputed family hash for `"JetBrains Mono"`.
pub const FAMILY_JETBRAINS_MONO: u64 = family_hash("JetBrains Mono");

/// Errors produced when packing or validating a [`SharedFontPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolError {
    /// Input or output buffer is smaller than required.
    BufferTooSmall,
    /// Header magic did not match `b"SXFP"`.
    InvalidMagic,
    /// Format version is not supported (expected `1`).
    UnsupportedVersion(u16),
    /// Reserved header or entry field was non-zero.
    InvalidReservedField,
    /// Header `total_len` is inconsistent with the buffer or directory size.
    InvalidTotalLen,
    /// Directory `table_checksum` did not match the FNV-1a hash of header + table.
    TableChecksumMismatch,
    /// Entry `italic` flag was neither `0` nor `1`.
    InvalidItalicFlag,
    /// Entry payload `[offset..offset + len]` falls outside the payload region.
    EntryOutOfBounds,
    /// Entry payload bytes did not match `entry.sha_or_fnv`.
    PayloadChecksumMismatch,
    /// Two entries declared the same `(family_hash, weight, italic)` key.
    DuplicateEntry,
    /// Size or offset arithmetic overflowed `u32` / `usize`.
    Overflow,
}

/// Decoded header of a [`SharedFontPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub flags: u16,
    pub entry_count: u32,
    pub total_len: u64,
    pub table_checksum: u64,
}

/// Directory descriptor for a single font face inside a [`SharedFontPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontEntry {
    /// Case-insensitive FNV-1a 64-bit hash of the font family name.
    pub family_hash: u64,
    /// OpenType `OS/2` weight class (e.g. `400`, `500`, `600`, `700`).
    pub weight: u16,
    /// `true` for italic / oblique faces, `false` for upright faces.
    pub italic: bool,
    /// Byte offset of the font payload from the start of the pool region.
    pub offset: u32,
    /// Byte length of the font payload.
    pub len: u32,
    /// Content hash (FNV-1a 64-bit) of the font payload bytes.
    pub sha_or_fnv: u64,
}

impl FontEntry {
    fn encode(&self, dst: &mut [u8]) {
        dst[0..8].copy_from_slice(&self.family_hash.to_le_bytes());
        dst[8..10].copy_from_slice(&self.weight.to_le_bytes());
        dst[10] = u8::from(self.italic);
        dst[11] = 0;
        dst[12..16].copy_from_slice(&self.offset.to_le_bytes());
        dst[16..20].copy_from_slice(&self.len.to_le_bytes());
        dst[20..24].copy_from_slice(&0u32.to_le_bytes());
        dst[24..32].copy_from_slice(&self.sha_or_fnv.to_le_bytes());
    }

    fn decode(src: &[u8]) -> Result<Self, PoolError> {
        if src.len() < ENTRY_SIZE {
            return Err(PoolError::BufferTooSmall);
        }
        let italic = match src[10] {
            0 => false,
            1 => true,
            _ => return Err(PoolError::InvalidItalicFlag),
        };
        if src[11] != 0 || read_u32_le(src, 20) != 0 {
            return Err(PoolError::InvalidReservedField);
        }
        Ok(Self {
            family_hash: read_u64_le(src, 0),
            weight: read_u16_le(src, 8),
            italic,
            offset: read_u32_le(src, 12),
            len: read_u32_le(src, 16),
            sha_or_fnv: read_u64_le(src, 24),
        })
    }
}

/// Input specification for packing a font face into a [`SharedFontPool`].
#[derive(Clone, Copy, Debug)]
pub struct FontSpec<'a> {
    pub family_hash: u64,
    pub weight: u16,
    pub italic: bool,
    pub data: &'a [u8],
}

impl<'a> FontSpec<'a> {
    /// Creates a font specification from a family name, [`Weight`], slant, and raw font bytes.
    pub const fn new(family: &str, weight: Weight, italic: bool, data: &'a [u8]) -> Self {
        Self {
            family_hash: family_hash(family),
            weight: weight.number(),
            italic,
            data,
        }
    }

    /// Creates a font specification with an explicit precomputed family hash and numeric weight.
    pub const fn with_hash(family_hash: u64, weight: u16, italic: bool, data: &'a [u8]) -> Self {
        Self {
            family_hash,
            weight,
            italic,
            data,
        }
    }
}

/// Zero-copy read-only view over a shared font pool region (`SXFP` v1).
#[derive(Clone, Copy, Debug)]
pub struct SharedFontPool<'a> {
    data: &'a [u8],
    header: PoolHeader,
}

impl<'a> SharedFontPool<'a> {
    /// Validates the header, FNV-1a directory checksum, and all entry bounds,
    /// returning a zero-copy view over `data`.
    ///
    /// Note that `data.len()` may be larger than `header.total_len` (for example,
    /// when backed by a page-rounded shared memory mapping).
    pub fn from_bytes(data: &'a [u8]) -> Result<Self, PoolError> {
        if data.len() < HEADER_SIZE {
            return Err(PoolError::BufferTooSmall);
        }
        let magic = [data[0], data[1], data[2], data[3]];
        if magic != MAGIC {
            return Err(PoolError::InvalidMagic);
        }
        let version = read_u16_le(data, 4);
        if version != VERSION {
            return Err(PoolError::UnsupportedVersion(version));
        }
        let flags = read_u16_le(data, 6);
        let entry_count = read_u32_le(data, 8);
        let reserved = read_u32_le(data, 12);
        if flags != 0 || reserved != 0 {
            return Err(PoolError::InvalidReservedField);
        }
        let total_len = read_u64_le(data, 16);
        let table_checksum = read_u64_le(data, 24);

        let total_usize = usize::try_from(total_len).map_err(|_| PoolError::Overflow)?;
        if total_usize < HEADER_SIZE || total_usize > data.len() {
            return Err(PoolError::InvalidTotalLen);
        }

        let dir_bytes = (entry_count as usize)
            .checked_mul(ENTRY_SIZE)
            .ok_or(PoolError::Overflow)?;
        let dir_end = HEADER_SIZE
            .checked_add(dir_bytes)
            .ok_or(PoolError::Overflow)?;
        if dir_end > total_usize {
            return Err(PoolError::InvalidTotalLen);
        }

        // Verify FNV-1a checksum over header[0..24] and directory[32..dir_end].
        let mut computed = fnv1a_64(&data[0..24]);
        computed = fnv1a_64_update(computed, &data[HEADER_SIZE..dir_end]);
        if computed != table_checksum {
            return Err(PoolError::TableChecksumMismatch);
        }

        // Validate every directory entry's reserved fields and payload bounds.
        for i in 0..entry_count as usize {
            let off = HEADER_SIZE + i * ENTRY_SIZE;
            let entry = FontEntry::decode(&data[off..off + ENTRY_SIZE])?;
            let start = entry.offset as usize;
            let len = entry.len as usize;
            let end = start.checked_add(len).ok_or(PoolError::Overflow)?;
            if start < dir_end || end > total_usize {
                return Err(PoolError::EntryOutOfBounds);
            }
        }

        Ok(Self {
            data: &data[..total_usize],
            header: PoolHeader {
                magic,
                version,
                flags,
                entry_count,
                total_len,
                table_checksum,
            },
        })
    }

    /// Validates the pool header, directory checksum, entry bounds, **and** verifies
    /// every entry's payload bytes against its `sha_or_fnv` content hash.
    pub fn from_bytes_verified(data: &'a [u8]) -> Result<Self, PoolError> {
        let pool = Self::from_bytes(data)?;
        pool.verify_all_payloads()?;
        Ok(pool)
    }

    /// Returns the decoded pool header.
    pub const fn header(&self) -> PoolHeader {
        self.header
    }

    /// Returns the number of font entries in the directory.
    pub const fn len(&self) -> usize {
        self.header.entry_count as usize
    }

    /// Returns `true` if the pool contains no entries.
    pub const fn is_empty(&self) -> bool {
        self.header.entry_count == 0
    }

    /// Returns the exact packed byte length of the pool.
    pub const fn total_len(&self) -> usize {
        self.data.len()
    }

    /// Returns the `index`-th [`FontEntry`], or `None` if out of range.
    pub fn entry(&self, index: usize) -> Option<FontEntry> {
        if index >= self.len() {
            return None;
        }
        let off = HEADER_SIZE + index * ENTRY_SIZE;
        FontEntry::decode(&self.data[off..off + ENTRY_SIZE]).ok()
    }

    /// Returns an iterator over all [`FontEntry`] records in the directory.
    pub fn entries(&self) -> FontEntryIter<'a> {
        FontEntryIter {
            pool: *self,
            index: 0,
        }
    }

    /// Returns the zero-copy byte slice for a validated [`FontEntry`].
    pub fn payload(&self, entry: &FontEntry) -> Option<&'a [u8]> {
        let start = entry.offset as usize;
        let end = start.checked_add(entry.len as usize)?;
        self.data.get(start..end)
    }

    /// Verifies that `entry`'s payload bytes match `entry.sha_or_fnv` and returns the slice.
    pub fn payload_verified(&self, entry: &FontEntry) -> Result<&'a [u8], PoolError> {
        let bytes = self.payload(entry).ok_or(PoolError::EntryOutOfBounds)?;
        if fnv1a_64(bytes) != entry.sha_or_fnv {
            return Err(PoolError::PayloadChecksumMismatch);
        }
        Ok(bytes)
    }

    /// Verifies all entry payloads against their stored `sha_or_fnv` hashes.
    pub fn verify_all_payloads(&self) -> Result<(), PoolError> {
        for entry in self.entries() {
            let _ = self.payload_verified(&entry)?;
        }
        Ok(())
    }

    /// Looks up the exact `(family_hash, weight, italic)` entry.
    pub fn find_entry(&self, family_hash: u64, weight: u16, italic: bool) -> Option<FontEntry> {
        self.entries()
            .find(|e| e.family_hash == family_hash && e.weight == weight && e.italic == italic)
    }

    /// Zero-copy lookup of raw font bytes by `(family_hash, weight, italic)`.
    pub fn get(&self, family_hash: u64, weight: u16, italic: bool) -> Option<&'a [u8]> {
        let entry = self.find_entry(family_hash, weight, italic)?;
        self.payload(&entry)
    }

    /// Zero-copy lookup with payload integrity verification.
    pub fn get_verified(
        &self,
        family_hash: u64,
        weight: u16,
        italic: bool,
    ) -> Result<Option<&'a [u8]>, PoolError> {
        let Some(entry) = self.find_entry(family_hash, weight, italic) else {
            return Ok(None);
        };
        self.payload_verified(&entry).map(Some)
    }

    /// Zero-copy lookup by family name (case-insensitive), [`Weight`], and slant.
    pub fn get_by_name(&self, family: &str, weight: Weight, italic: bool) -> Option<&'a [u8]> {
        self.get(family_hash(family), weight.number(), italic)
    }

    /// Content-addressed zero-copy lookup by `sha_or_fnv` payload hash.
    pub fn get_by_content_hash(&self, content_hash: u64) -> Option<&'a [u8]> {
        let entry = self.entries().find(|e| e.sha_or_fnv == content_hash)?;
        self.payload(&entry)
    }

    /// Looks up the closest matching face in `family_hash`: prefers exact slant match
    /// and minimizes `|entry.weight - weight|`.
    pub fn find_best(&self, family_hash: u64, weight: u16, italic: bool) -> Option<(FontEntry, &'a [u8])> {
        let mut best: Option<(FontEntry, u32)> = None;
        for entry in self.entries() {
            if entry.family_hash != family_hash {
                continue;
            }
            let slant_penalty = if entry.italic == italic { 0u32 } else { 10_000u32 };
            let weight_dist = entry.weight.abs_diff(weight) as u32;
            let score = slant_penalty + weight_dist;
            if best.map_or(true, |(_, best_score)| score < best_score) {
                best = Some((entry, score));
            }
        }
        let (entry, _) = best?;
        let bytes = self.payload(&entry)?;
        Some((entry, bytes))
    }

    /// Looks up a face by name, weight, and slant and parses it as a [`Font`] without copying.
    pub fn font(&self, family: &str, weight: Weight, italic: bool) -> Option<Font<'a>> {
        Font::new(self.get_by_name(family, weight, italic)?)
    }
}

/// Iterator over [`FontEntry`] records in a [`SharedFontPool`].
#[derive(Clone, Copy, Debug)]
pub struct FontEntryIter<'a> {
    pool: SharedFontPool<'a>,
    index: usize,
}

impl<'a> Iterator for FontEntryIter<'a> {
    type Item = FontEntry;

    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.pool.entry(self.index)?;
        self.index += 1;
        Some(entry)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.pool.len().saturating_sub(self.index);
        (rem, Some(rem))
    }
}

impl ExactSizeIterator for FontEntryIter<'_> {}

/// Computes the exact byte size required to pack `specs` into a [`SharedFontPool`],
/// accounting for 8-byte payload alignment and content-addressed deduplication.
pub fn required_pool_size(specs: &[FontSpec<'_>]) -> Result<usize, PoolError> {
    let entry_count = u32::try_from(specs.len()).map_err(|_| PoolError::Overflow)?;
    let dir_bytes = (entry_count as usize)
        .checked_mul(ENTRY_SIZE)
        .ok_or(PoolError::Overflow)?;
    let mut cursor = align_up(
        HEADER_SIZE.checked_add(dir_bytes).ok_or(PoolError::Overflow)?,
        PAYLOAD_ALIGN,
    )?;

    for (i, spec) in specs.iter().enumerate() {
        for prev in &specs[..i] {
            if prev.family_hash == spec.family_hash
                && prev.weight == spec.weight
                && prev.italic == spec.italic
            {
                return Err(PoolError::DuplicateEntry);
            }
        }
        // Skip payload allocation if an earlier spec has identical bytes (deduplicated).
        let is_dup_payload = specs[..i].iter().any(|prev| prev.data == spec.data);
        if !is_dup_payload {
            let _ = u32::try_from(cursor).map_err(|_| PoolError::Overflow)?;
            let _ = u32::try_from(spec.data.len()).map_err(|_| PoolError::Overflow)?;
            cursor = cursor
                .checked_add(spec.data.len())
                .ok_or(PoolError::Overflow)?;
            cursor = align_up(cursor, PAYLOAD_ALIGN)?;
        }
    }

    Ok(cursor)
}

/// Packs `specs` into `out` as an `SXFP` v1 [`SharedFontPool`] with content-addressed
/// payload deduplication and an FNV-1a table checksum.
///
/// Returns the exact number of bytes written (`total_len`).
pub fn pack_pool(specs: &[FontSpec<'_>], out: &mut [u8]) -> Result<usize, PoolError> {
    let total_len = required_pool_size(specs)?;
    if out.len() < total_len {
        return Err(PoolError::BufferTooSmall);
    }

    // Zero the entire target slice so padding bytes are deterministic.
    out[..total_len].fill(0);

    let entry_count = u32::try_from(specs.len()).map_err(|_| PoolError::Overflow)?;
    let dir_end = HEADER_SIZE + specs.len() * ENTRY_SIZE;
    let mut cursor = align_up(dir_end, PAYLOAD_ALIGN)?;

    for (i, spec) in specs.iter().enumerate() {
        let content_hash = fnv1a_64(spec.data);

        // Content-addressed deduplication: check if an already-written entry has identical bytes.
        let mut reused: Option<(u32, u32)> = None;
        for prev_idx in 0..i {
            let prev_off = HEADER_SIZE + prev_idx * ENTRY_SIZE;
            let prev_hash = read_u64_le(out, prev_off + 24);
            if prev_hash == content_hash {
                let p_offset = read_u32_le(out, prev_off + 12) as usize;
                let p_len = read_u32_le(out, prev_off + 16) as usize;
                if p_len == spec.data.len() && &out[p_offset..p_offset + p_len] == spec.data {
                    reused = Some((p_offset as u32, p_len as u32));
                    break;
                }
            }
        }

        let (offset, len) = if let Some((off, len)) = reused {
            (off, len)
        } else {
            let off = u32::try_from(cursor).map_err(|_| PoolError::Overflow)?;
            let len = u32::try_from(spec.data.len()).map_err(|_| PoolError::Overflow)?;
            out[cursor..cursor + spec.data.len()].copy_from_slice(spec.data);
            cursor = align_up(cursor + spec.data.len(), PAYLOAD_ALIGN)?;
            (off, len)
        };

        let entry = FontEntry {
            family_hash: spec.family_hash,
            weight: spec.weight,
            italic: spec.italic,
            offset,
            len,
            sha_or_fnv: content_hash,
        };
        let entry_off = HEADER_SIZE + i * ENTRY_SIZE;
        entry.encode(&mut out[entry_off..entry_off + ENTRY_SIZE]);
    }

    // Write header fields [0..24].
    out[0..4].copy_from_slice(&MAGIC);
    out[4..6].copy_from_slice(&VERSION.to_le_bytes());
    out[6..8].copy_from_slice(&0u16.to_le_bytes());
    out[8..12].copy_from_slice(&entry_count.to_le_bytes());
    out[12..16].copy_from_slice(&0u32.to_le_bytes());
    out[16..24].copy_from_slice(&(total_len as u64).to_le_bytes());

    // Compute and write FNV-1a table checksum over header[0..24] + directory[32..dir_end].
    let mut checksum = fnv1a_64(&out[0..24]);
    checksum = fnv1a_64_update(checksum, &out[HEADER_SIZE..dir_end]);
    out[24..32].copy_from_slice(&checksum.to_le_bytes());

    Ok(total_len)
}

#[inline]
fn align_up(value: usize, align: usize) -> Result<usize, PoolError> {
    let rem = value % align;
    if rem == 0 {
        Ok(value)
    } else {
        value.checked_add(align - rem).ok_or(PoolError::Overflow)
    }
}

#[inline]
fn read_u16_le(src: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([src[off], src[off + 1]])
}

#[inline]
fn read_u32_le(src: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]])
}

#[inline]
fn read_u64_le(src: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        src[off],
        src[off + 1],
        src[off + 2],
        src[off + 3],
        src[off + 4],
        src[off + 5],
        src[off + 6],
        src[off + 7],
    ])
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec;

    use super::*;
    #[cfg(feature = "bundled-fonts")]
    use crate::{GEIST_MONO, GEIST_SANS, GEIST_SANS_BOLD, JETBRAINS_MONO};

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn pack_validate_and_lookup_real_fonts() {
        let specs = [
            FontSpec::new("Geist Sans", Weight::Regular, false, GEIST_SANS),
            FontSpec::new("Geist Sans", Weight::Bold, false, GEIST_SANS_BOLD),
            FontSpec::new("Geist Mono", Weight::Regular, false, GEIST_MONO),
            FontSpec::new("JetBrains Mono", Weight::Regular, false, JETBRAINS_MONO),
        ];

        let size = required_pool_size(&specs).expect("size");
        // Simulate page-rounded shared memory mapping (extra trailing bytes).
        let mut region = vec![0u8; size + 4096];
        let written = pack_pool(&specs, &mut region).expect("pack");
        assert_eq!(written, size);

        let pool = SharedFontPool::from_bytes_verified(&region).expect("validate");
        assert_eq!(pool.len(), 4);
        assert_eq!(pool.total_len(), size);
        assert_eq!(pool.header().magic, MAGIC);
        assert_eq!(pool.header().version, VERSION);

        // Zero-copy slice identity and case-insensitive family lookup.
        let sans = pool
            .get_by_name("geist sans", Weight::Regular, false)
            .expect("geist sans");
        assert_eq!(sans, GEIST_SANS);
        // Verify pointer lies directly inside `region` (zero-copy).
        let region_range = region.as_ptr() as usize..(region.as_ptr() as usize + region.len());
        assert!(region_range.contains(&(sans.as_ptr() as usize)));

        let mono = pool
            .get(FAMILY_GEIST_MONO, Weight::Regular.number(), false)
            .expect("geist mono");
        assert_eq!(mono, GEIST_MONO);

        // Content-addressed lookup.
        let jb_hash = fnv1a_64(JETBRAINS_MONO);
        assert_eq!(pool.get_by_content_hash(jb_hash), Some(JETBRAINS_MONO));

        // Direct `Font` parsing from the shared pool.
        let parsed = pool
            .font("Geist Sans", Weight::Bold, false)
            .expect("parse font");
        assert!(parsed.glyph('A' as u32).is_some());

        // Nearest-weight fallback within family.
        let (best_entry, best_bytes) = pool
            .find_best(FAMILY_GEIST_SANS, Weight::SemiBold.number(), false)
            .expect("best");
        assert_eq!(best_entry.weight, Weight::Bold.number());
        assert_eq!(best_bytes, GEIST_SANS_BOLD);
    }

    #[test]
    fn content_addressed_deduplication_shares_payload_bytes() {
        let fake_ttf = b"OTTO-shared-payload-bytes-0123456789";
        let specs = [
            FontSpec::new("UI Sans", Weight::Regular, false, fake_ttf),
            FontSpec::new("System Sans", Weight::Regular, false, fake_ttf),
        ];

        let size = required_pool_size(&specs).expect("size");
        let mut buf = vec![0u8; size];
        pack_pool(&specs, &mut buf).expect("pack");

        let pool = SharedFontPool::from_bytes_verified(&buf).expect("valid");
        let e0 = pool.entry(0).unwrap();
        let e1 = pool.entry(1).unwrap();
        assert_eq!(e0.offset, e1.offset);
        assert_eq!(e0.len, e1.len);
        assert_eq!(e0.sha_or_fnv, e1.sha_or_fnv);
        // Total size only stores the payload once.
        let expected_single = HEADER_SIZE + 2 * ENTRY_SIZE + align_up(fake_ttf.len(), 8).unwrap();
        assert_eq!(size, expected_single);
    }

    #[test]
    fn rejects_tampered_magic_version_checksum_and_payload() {
        let payload = b"fake-font-data-for-tamper-tests";
        let specs = [FontSpec::new("Test Sans", Weight::Regular, false, payload)];
        let size = required_pool_size(&specs).unwrap();
        let mut buf = vec![0u8; size];
        pack_pool(&specs, &mut buf).unwrap();

        // 1. Tamper magic.
        let mut bad_magic = buf.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            SharedFontPool::from_bytes(&bad_magic).unwrap_err(),
            PoolError::InvalidMagic
        );

        // 2. Tamper version.
        let mut bad_ver = buf.clone();
        bad_ver[4..6].copy_from_slice(&2u16.to_le_bytes());
        assert_eq!(
            SharedFontPool::from_bytes(&bad_ver).unwrap_err(),
            PoolError::UnsupportedVersion(2)
        );

        // 3. Tamper directory entry (without updating table_checksum).
        let mut bad_dir = buf.clone();
        bad_dir[HEADER_SIZE] ^= 0xFF;
        assert_eq!(
            SharedFontPool::from_bytes(&bad_dir).unwrap_err(),
            PoolError::TableChecksumMismatch
        );

        // 4. Tamper table_checksum itself.
        let mut bad_csum = buf.clone();
        bad_csum[24] ^= 0x01;
        assert_eq!(
            SharedFontPool::from_bytes(&bad_csum).unwrap_err(),
            PoolError::TableChecksumMismatch
        );

        // 5. Tamper payload bytes (table checksum still passes, payload verification catches it).
        let mut bad_payload = buf.clone();
        let entry_offset = SharedFontPool::from_bytes(&buf).unwrap().entry(0).unwrap().offset as usize;
        bad_payload[entry_offset] ^= 0x55;
        let unverified = SharedFontPool::from_bytes(&bad_payload).expect("table still intact");
        assert_eq!(
            unverified.get_verified(family_hash("Test Sans"), 400, false),
            Err(PoolError::PayloadChecksumMismatch)
        );
        assert_eq!(
            SharedFontPool::from_bytes_verified(&bad_payload).unwrap_err(),
            PoolError::PayloadChecksumMismatch
        );

        // 6. Craft a valid table checksum with an out-of-bounds entry offset.
        let mut oob = buf.clone();
        let bad_off = (size as u32) + 64;
        oob[HEADER_SIZE + 12..HEADER_SIZE + 16].copy_from_slice(&bad_off.to_le_bytes());
        let dir_end = HEADER_SIZE + ENTRY_SIZE;
        let recomputed = fnv1a_64_update(fnv1a_64(&oob[0..24]), &oob[HEADER_SIZE..dir_end]);
        oob[24..32].copy_from_slice(&recomputed.to_le_bytes());
        assert_eq!(
            SharedFontPool::from_bytes(&oob).unwrap_err(),
            PoolError::EntryOutOfBounds
        );
    }

    #[test]
    fn rejects_duplicate_keys_and_undersized_buffer() {
        let data = b"font-bytes";
        let dup_specs = [
            FontSpec::new("Geist Sans", Weight::Regular, false, data),
            FontSpec::new("geist sans", Weight::Regular, false, data),
        ];
        assert_eq!(required_pool_size(&dup_specs), Err(PoolError::DuplicateEntry));

        let single = [FontSpec::new("Geist Sans", Weight::Regular, false, data)];
        let needed = required_pool_size(&single).unwrap();
        let mut too_small = vec![0u8; needed - 1];
        assert_eq!(pack_pool(&single, &mut too_small), Err(PoolError::BufferTooSmall));
    }
}
