//! Pure-Rust `#![no_std]` + `alloc` `.zip` Central Directory + Local File Header
//! parser and Stored/Deflate writer with CRC32 validation, unconditional Zip-Slip
//! refusal, and Zip-Bomb ratio/size caps.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use crate::tar_ustar_pax::{validate_safe_archive_path, validate_safe_symlink_target};

const SIG_LFH: [u8; 4] = *b"PK\x03\x04";
const SIG_CDH: [u8; 4] = *b"PK\x01\x02";
const SIG_EOCD: [u8; 4] = *b"PK\x05\x06";

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATE: u16 = 8;

const FLAG_UTF8: u16 = 1 << 11;
const VERSION_NEEDED: u16 = 20;
const VERSION_MADE_BY_UNIX: u16 = (3 << 8) | 20;

const S_IFMT: u32 = 0o170000;
const S_IFREG: u32 = 0o100000;
const S_IFDIR: u32 = 0o040000;
const S_IFLNK: u32 = 0o120000;

/// Default Zip-Bomb policy limits for [`ZipReader`].
pub const DEFAULT_MAX_RATIO: u64 = 100;
pub const DEFAULT_MAX_ENTRY_BYTES: u64 = 32 * 1024 * 1024;
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_MAX_ENTRIES: usize = 100_000;

/// Errors returned by [`ZipWriter`] and [`ZipReader`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZipError {
    /// Entry path attempted traversal, absolute root, NUL byte, or drive prefix.
    UnsafePath(String),
    /// Symlink target is absolute, contains NUL/drive prefix, or escapes archive root.
    EscapingSymlink { path: String, target: String },
    /// Compression ratio exceeded [`ZipPolicy::max_ratio`].
    BombRatioExceeded {
        compressed: u64,
        uncompressed: u64,
        max_ratio: u64,
    },
    /// Single entry exceeded [`ZipPolicy::max_entry_bytes`].
    BombEntryTooLarge { limit: u64, actual: u64 },
    /// Cumulative uncompressed bytes exceeded [`ZipPolicy::max_total_bytes`].
    BombTotalTooLarge { limit: u64, attempted: u64 },
    /// Archive exceeded [`ZipPolicy::max_entries`].
    TooManyEntries { limit: usize },
    /// Extracted payload CRC32 did not match header CRC32.
    CrcMismatch { expected: u32, actual: u32 },
    /// Archive structure is malformed or missing EOCD/CDH/LFH signatures.
    InvalidArchive(&'static str),
    /// Compression method is neither Stored (0) nor Deflate (8).
    UnsupportedMethod(u16),
    /// Deflate stream failed to decompress or exceeded the inflate limit.
    DecompressionFailed,
    /// Input ended prematurely.
    UnexpectedEof,
}

impl fmt::Display for ZipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ZipError::UnsafePath(p) => write!(f, "unsafe zip path: {p}"),
            ZipError::EscapingSymlink { path, target } => {
                write!(f, "escaping zip symlink '{path}' -> '{target}'")
            }
            ZipError::BombRatioExceeded {
                compressed,
                uncompressed,
                max_ratio,
            } => write!(
                f,
                "zip bomb ratio exceeded: {uncompressed} / {compressed} > {max_ratio}x"
            ),
            ZipError::BombEntryTooLarge { limit, actual } => {
                write!(f, "zip entry too large: {actual} bytes (limit {limit})")
            }
            ZipError::BombTotalTooLarge { limit, attempted } => {
                write!(
                    f,
                    "zip total uncompressed size too large: {attempted} bytes (limit {limit})"
                )
            }
            ZipError::TooManyEntries { limit } => {
                write!(f, "zip entry count exceeded limit ({limit})")
            }
            ZipError::CrcMismatch { expected, actual } => {
                write!(
                    f,
                    "zip CRC32 mismatch: expected {expected:#010x}, got {actual:#010x}"
                )
            }
            ZipError::InvalidArchive(msg) => write!(f, "invalid zip archive: {msg}"),
            ZipError::UnsupportedMethod(m) => write!(f, "unsupported zip compression method: {m}"),
            ZipError::DecompressionFailed => f.write_str("zip deflate decompression failed"),
            ZipError::UnexpectedEof => f.write_str("unexpected end of zip archive"),
        }
    }
}

/// Supported ZIP compression methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZipCompression {
    Stored,
    Deflate,
}

impl ZipCompression {
    fn method_id(self) -> u16 {
        match self {
            ZipCompression::Stored => METHOD_STORED,
            ZipCompression::Deflate => METHOD_DEFLATE,
        }
    }

    fn from_method_id(id: u16) -> Result<Self, ZipError> {
        match id {
            METHOD_STORED => Ok(ZipCompression::Stored),
            METHOD_DEFLATE => Ok(ZipCompression::Deflate),
            other => Err(ZipError::UnsupportedMethod(other)),
        }
    }
}

/// Security and anti-Zip-Bomb policy enforced by [`ZipReader`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipPolicy {
    /// Maximum allowed `uncompressed / compressed` ratio (0 disables ratio check).
    pub max_ratio: u64,
    /// Maximum allowed uncompressed bytes for any single entry.
    pub max_entry_bytes: u64,
    /// Maximum allowed cumulative uncompressed bytes across the entire archive.
    pub max_total_bytes: u64,
    /// Maximum number of entries allowed in the Central Directory.
    pub max_entries: usize,
}

impl Default for ZipPolicy {
    fn default() -> Self {
        Self {
            max_ratio: DEFAULT_MAX_RATIO,
            max_entry_bytes: DEFAULT_MAX_ENTRY_BYTES,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_entries: DEFAULT_MAX_ENTRIES,
        }
    }
}

impl ZipPolicy {
    fn check_ratio(&self, compressed: u64, uncompressed: u64) -> Result<(), ZipError> {
        if self.max_ratio == 0 || uncompressed == 0 {
            return Ok(());
        }
        if compressed == 0 || uncompressed > compressed.saturating_mul(self.max_ratio) {
            return Err(ZipError::BombRatioExceeded {
                compressed,
                uncompressed,
                max_ratio: self.max_ratio,
            });
        }
        Ok(())
    }
}

/// Metadata for a single validated ZIP Central Directory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    /// Validated, normalized relative path (`/` separated, no leading/trailing `/`).
    pub path: String,
    pub compression: ZipCompression,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub crc32: u32,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub external_attrs: u32,
    pub local_header_offset: u64,
}

#[derive(Debug, Clone)]
struct CdRecord {
    name: Vec<u8>,
    method: u16,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
    external_attrs: u32,
    local_header_offset: u32,
}

/// Pure-Rust `.zip` archive writer supporting Stored and Deflate entries.
#[derive(Debug, Default)]
pub struct ZipWriter {
    buf: Vec<u8>,
    records: Vec<CdRecord>,
}

impl ZipWriter {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            records: Vec::new(),
        }
    }

    /// Adds a regular file with Stored or Deflate compression.
    pub fn add_file(
        &mut self,
        path: &str,
        data: &[u8],
        compression: ZipCompression,
    ) -> Result<(), ZipError> {
        let safe_path =
            validate_safe_archive_path(path).map_err(|_| ZipError::UnsafePath(path.to_string()))?;
        let crc = crc32fast::hash(data);
        let compressed = match compression {
            ZipCompression::Stored => data.to_vec(),
            ZipCompression::Deflate => miniz_oxide::deflate::compress_to_vec(data, 6),
        };
        let attrs = (S_IFREG | 0o644) << 16;
        self.write_entry(
            safe_path.as_bytes(),
            compression.method_id(),
            crc,
            &compressed,
            data.len(),
            attrs,
        )
    }

    /// Adds a directory entry.
    pub fn add_dir(&mut self, path: &str) -> Result<(), ZipError> {
        let safe_path =
            validate_safe_archive_path(path).map_err(|_| ZipError::UnsafePath(path.to_string()))?;
        let mut dir_name = safe_path.into_bytes();
        dir_name.push(b'/');
        let attrs = (S_IFDIR | 0o755) << 16;
        self.write_entry(&dir_name, METHOD_STORED, 0, &[], 0, attrs)
    }

    /// Adds a Unix symlink entry after validating both the link path and target.
    pub fn add_symlink(&mut self, path: &str, target: &str) -> Result<(), ZipError> {
        let safe_path =
            validate_safe_archive_path(path).map_err(|_| ZipError::UnsafePath(path.to_string()))?;
        validate_safe_symlink_target(&safe_path, target).map_err(|_| {
            ZipError::EscapingSymlink {
                path: safe_path.clone(),
                target: target.to_string(),
            }
        })?;
        let payload = target.as_bytes();
        let crc = crc32fast::hash(payload);
        let attrs = (S_IFLNK | 0o777) << 16;
        self.write_entry(
            safe_path.as_bytes(),
            METHOD_STORED,
            crc,
            payload,
            payload.len(),
            attrs,
        )
    }

    /// Writes the Central Directory and EOCD and returns the complete `.zip` bytes.
    pub fn finish(mut self) -> Vec<u8> {
        let cd_offset = self.buf.len() as u32;
        for rec in &self.records {
            self.buf.extend_from_slice(&SIG_CDH);
            self.buf
                .extend_from_slice(&VERSION_MADE_BY_UNIX.to_le_bytes());
            self.buf.extend_from_slice(&VERSION_NEEDED.to_le_bytes());
            self.buf.extend_from_slice(&FLAG_UTF8.to_le_bytes());
            self.buf.extend_from_slice(&rec.method.to_le_bytes());
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // mtime
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // mdate
            self.buf.extend_from_slice(&rec.crc32.to_le_bytes());
            self.buf
                .extend_from_slice(&rec.compressed_size.to_le_bytes());
            self.buf
                .extend_from_slice(&rec.uncompressed_size.to_le_bytes());
            self.buf
                .extend_from_slice(&(rec.name.len() as u16).to_le_bytes());
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // comment len
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk number
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            self.buf
                .extend_from_slice(&rec.external_attrs.to_le_bytes());
            self.buf
                .extend_from_slice(&rec.local_header_offset.to_le_bytes());
            self.buf.extend_from_slice(&rec.name);
        }
        let cd_size = (self.buf.len() as u32).saturating_sub(cd_offset);
        let count = self.records.len() as u16;

        // End of Central Directory (22 bytes, no comment).
        self.buf.extend_from_slice(&SIG_EOCD);
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk number
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
        self.buf.extend_from_slice(&count.to_le_bytes()); // entries on disk
        self.buf.extend_from_slice(&count.to_le_bytes()); // total entries
        self.buf.extend_from_slice(&cd_size.to_le_bytes());
        self.buf.extend_from_slice(&cd_offset.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // comment len

        self.buf
    }

    fn write_entry(
        &mut self,
        name: &[u8],
        method: u16,
        crc32: u32,
        compressed: &[u8],
        uncompressed_len: usize,
        external_attrs: u32,
    ) -> Result<(), ZipError> {
        let name_len =
            u16::try_from(name.len()).map_err(|_| ZipError::InvalidArchive("filename too long"))?;
        let csize = u32::try_from(compressed.len())
            .map_err(|_| ZipError::InvalidArchive("entry exceeds 32-bit zip limit"))?;
        let usize_32 = u32::try_from(uncompressed_len)
            .map_err(|_| ZipError::InvalidArchive("entry exceeds 32-bit zip limit"))?;
        let local_header_offset = u32::try_from(self.buf.len())
            .map_err(|_| ZipError::InvalidArchive("archive exceeds 32-bit zip limit"))?;

        // Local File Header (30 bytes + name + payload).
        self.buf.extend_from_slice(&SIG_LFH);
        self.buf.extend_from_slice(&VERSION_NEEDED.to_le_bytes());
        self.buf.extend_from_slice(&FLAG_UTF8.to_le_bytes());
        self.buf.extend_from_slice(&method.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // mtime
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // mdate
        self.buf.extend_from_slice(&crc32.to_le_bytes());
        self.buf.extend_from_slice(&csize.to_le_bytes());
        self.buf.extend_from_slice(&usize_32.to_le_bytes());
        self.buf.extend_from_slice(&name_len.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
        self.buf.extend_from_slice(name);
        self.buf.extend_from_slice(compressed);

        self.records.push(CdRecord {
            name: name.to_vec(),
            method,
            crc32,
            compressed_size: csize,
            uncompressed_size: usize_32,
            external_attrs,
            local_header_offset,
        });
        Ok(())
    }
}

/// Pure-Rust `.zip` Central Directory & Local File Header reader with
/// unconditional Zip-Slip refusal, CRC32 verification, and Zip-Bomb guards.
#[derive(Debug)]
pub struct ZipReader<'a> {
    data: &'a [u8],
    policy: ZipPolicy,
    entries: Vec<ZipEntry>,
}

impl<'a> ZipReader<'a> {
    /// Opens a `.zip` archive using [`ZipPolicy::default()`].
    pub fn open(data: &'a [u8]) -> Result<Self, ZipError> {
        Self::open_with_policy(data, ZipPolicy::default())
    }

    /// Opens a `.zip` archive, locates EOCD, parses the Central Directory, and
    /// unconditionally enforces Zip-Slip and Zip-Bomb policy checks.
    pub fn open_with_policy(data: &'a [u8], policy: ZipPolicy) -> Result<Self, ZipError> {
        let eocd_off = find_eocd(data)?;
        let entry_count = read_u16(data, eocd_off + 10)? as usize;
        let cd_size = read_u32(data, eocd_off + 12)? as usize;
        let cd_offset = read_u32(data, eocd_off + 16)? as usize;

        if entry_count > policy.max_entries {
            return Err(ZipError::TooManyEntries {
                limit: policy.max_entries,
            });
        }

        let cd_end = cd_offset
            .checked_add(cd_size)
            .ok_or(ZipError::InvalidArchive("central directory overflow"))?;
        if cd_end > eocd_off {
            return Err(ZipError::InvalidArchive(
                "central directory extends past EOCD",
            ));
        }

        let mut entries = Vec::with_capacity(entry_count.min(1024));
        let mut pos = cd_offset;
        let mut total_uncompressed: u64 = 0;

        for _ in 0..entry_count {
            if pos + 46 > cd_end {
                return Err(ZipError::UnexpectedEof);
            }
            if data[pos..pos + 4] != SIG_CDH {
                return Err(ZipError::InvalidArchive("bad central directory signature"));
            }

            let version_made_by = read_u16(data, pos + 4)?;
            let method_id = read_u16(data, pos + 10)?;
            let crc32 = read_u32(data, pos + 16)?;
            let compressed_size = read_u32(data, pos + 20)? as u64;
            let uncompressed_size = read_u32(data, pos + 24)? as u64;
            let name_len = read_u16(data, pos + 28)? as usize;
            let extra_len = read_u16(data, pos + 30)? as usize;
            let comment_len = read_u16(data, pos + 32)? as usize;
            let external_attrs = read_u32(data, pos + 38)?;
            let local_header_offset = read_u32(data, pos + 42)? as u64;

            let name_start = pos + 46;
            let name_end = name_start
                .checked_add(name_len)
                .ok_or(ZipError::UnexpectedEof)?;
            let next_pos = name_end
                .checked_add(extra_len)
                .and_then(|v| v.checked_add(comment_len))
                .ok_or(ZipError::UnexpectedEof)?;
            if next_pos > cd_end {
                return Err(ZipError::UnexpectedEof);
            }

            let raw_name = core::str::from_utf8(&data[name_start..name_end])
                .map_err(|_| ZipError::InvalidArchive("non-UTF-8 zip filename"))?;

            let unix_mode = if (version_made_by >> 8) == 3 {
                (external_attrs >> 16) & S_IFMT
            } else {
                0
            };
            let is_symlink = unix_mode == S_IFLNK;
            let is_dir = raw_name.ends_with('/') || unix_mode == S_IFDIR;

            // Unconditional Zip-Slip path-traversal refusal.
            let path_to_check = if is_dir {
                raw_name.trim_end_matches('/')
            } else {
                raw_name
            };
            let safe_path = validate_safe_archive_path(path_to_check)
                .map_err(|_| ZipError::UnsafePath(raw_name.to_string()))?;

            let compression = ZipCompression::from_method_id(method_id)?;

            // Header-level Zip-Bomb checks (per-entry, total, compression ratio).
            if uncompressed_size > policy.max_entry_bytes {
                return Err(ZipError::BombEntryTooLarge {
                    limit: policy.max_entry_bytes,
                    actual: uncompressed_size,
                });
            }
            total_uncompressed =
                total_uncompressed
                    .checked_add(uncompressed_size)
                    .ok_or(ZipError::BombTotalTooLarge {
                        limit: policy.max_total_bytes,
                        attempted: u64::MAX,
                    })?;
            if total_uncompressed > policy.max_total_bytes {
                return Err(ZipError::BombTotalTooLarge {
                    limit: policy.max_total_bytes,
                    attempted: total_uncompressed,
                });
            }
            policy.check_ratio(compressed_size, uncompressed_size)?;

            entries.push(ZipEntry {
                path: safe_path,
                compression,
                compressed_size,
                uncompressed_size,
                crc32,
                is_dir,
                is_symlink,
                external_attrs,
                local_header_offset,
            });

            pos = next_pos;
        }

        Ok(Self {
            data,
            policy,
            entries,
        })
    }

    /// Returns all validated Central Directory entries.
    pub fn entries(&self) -> &[ZipEntry] {
        &self.entries
    }

    /// Extracts and verifies entry `index` by reading its Local File Header,
    /// decompressing with bomb-limit enforcement, validating CRC32, and
    /// verifying symlink targets against Zip-Slip escapes.
    pub fn extract(&self, index: usize) -> Result<Vec<u8>, ZipError> {
        let entry = self
            .entries
            .get(index)
            .ok_or(ZipError::InvalidArchive("entry index out of bounds"))?;

        let lfh = usize::try_from(entry.local_header_offset)
            .map_err(|_| ZipError::InvalidArchive("local header offset overflow"))?;
        if lfh + 30 > self.data.len() {
            return Err(ZipError::UnexpectedEof);
        }
        if self.data[lfh..lfh + 4] != SIG_LFH {
            return Err(ZipError::InvalidArchive("bad local file header signature"));
        }

        let local_name_len = read_u16(self.data, lfh + 26)? as usize;
        let local_extra_len = read_u16(self.data, lfh + 28)? as usize;
        let data_start = lfh
            .checked_add(30)
            .and_then(|v| v.checked_add(local_name_len))
            .and_then(|v| v.checked_add(local_extra_len))
            .ok_or(ZipError::UnexpectedEof)?;
        let csize = usize::try_from(entry.compressed_size)
            .map_err(|_| ZipError::InvalidArchive("compressed size overflow"))?;
        let data_end = data_start
            .checked_add(csize)
            .ok_or(ZipError::UnexpectedEof)?;
        if data_end > self.data.len() {
            return Err(ZipError::UnexpectedEof);
        }

        let payload = &self.data[data_start..data_end];
        let out = match entry.compression {
            ZipCompression::Stored => {
                if payload.len() as u64 > self.policy.max_entry_bytes {
                    return Err(ZipError::BombEntryTooLarge {
                        limit: self.policy.max_entry_bytes,
                        actual: payload.len() as u64,
                    });
                }
                payload.to_vec()
            }
            ZipCompression::Deflate => {
                let limit = usize::try_from(self.policy.max_entry_bytes).unwrap_or(usize::MAX);
                miniz_oxide::inflate::decompress_to_vec_with_limit(payload, limit).map_err(|e| {
                    match e.status {
                        miniz_oxide::inflate::TINFLStatus::HasMoreOutput => {
                            ZipError::BombEntryTooLarge {
                                limit: self.policy.max_entry_bytes,
                                actual: self.policy.max_entry_bytes.saturating_add(1),
                            }
                        }
                        _ => ZipError::DecompressionFailed,
                    }
                })?
            }
        };

        // Re-validate actual decompressed size and ratio (defends against lying headers).
        let actual_len = out.len() as u64;
        if actual_len > self.policy.max_entry_bytes {
            return Err(ZipError::BombEntryTooLarge {
                limit: self.policy.max_entry_bytes,
                actual: actual_len,
            });
        }
        self.policy.check_ratio(entry.compressed_size, actual_len)?;

        // Exact CRC32 verification.
        let actual_crc = crc32fast::hash(&out);
        if actual_crc != entry.crc32 {
            return Err(ZipError::CrcMismatch {
                expected: entry.crc32,
                actual: actual_crc,
            });
        }

        // Unconditional escaping symlink refusal on ZIP symlinks.
        if entry.is_symlink {
            let target = core::str::from_utf8(&out)
                .map_err(|_| ZipError::InvalidArchive("non-UTF-8 symlink target"))?;
            validate_safe_symlink_target(&entry.path, target).map_err(|_| {
                ZipError::EscapingSymlink {
                    path: entry.path.clone(),
                    target: target.to_string(),
                }
            })?;
        }

        Ok(out)
    }

    /// Extracts all entries while enforcing cumulative [`ZipPolicy::max_total_bytes`]
    /// on actual decompressed output.
    pub fn extract_all(&self) -> Result<Vec<(ZipEntry, Vec<u8>)>, ZipError> {
        let mut results = Vec::with_capacity(self.entries.len());
        let mut total_extracted: u64 = 0;

        for (i, entry) in self.entries.iter().enumerate() {
            let bytes = self.extract(i)?;
            total_extracted =
                total_extracted
                    .checked_add(bytes.len() as u64)
                    .ok_or(ZipError::BombTotalTooLarge {
                        limit: self.policy.max_total_bytes,
                        attempted: u64::MAX,
                    })?;
            if total_extracted > self.policy.max_total_bytes {
                return Err(ZipError::BombTotalTooLarge {
                    limit: self.policy.max_total_bytes,
                    attempted: total_extracted,
                });
            }
            results.push((entry.clone(), bytes));
        }

        Ok(results)
    }
}

fn find_eocd(data: &[u8]) -> Result<usize, ZipError> {
    if data.len() < 22 {
        return Err(ZipError::InvalidArchive("archive smaller than EOCD"));
    }
    let min_start = data.len().saturating_sub(22 + 65_535);
    let mut pos = data.len() - 22;
    loop {
        if data[pos..pos + 4] == SIG_EOCD {
            let comment_len = read_u16(data, pos + 20)? as usize;
            if pos + 22 + comment_len == data.len() {
                return Ok(pos);
            }
        }
        if pos == min_start {
            break;
        }
        pos -= 1;
    }
    Err(ZipError::InvalidArchive(
        "end of central directory not found",
    ))
}

fn read_u16(data: &[u8], off: usize) -> Result<u16, ZipError> {
    let slice = data
        .get(off..off + 2)
        .ok_or(ZipError::UnexpectedEof)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(data: &[u8], off: usize) -> Result<u32, ZipError> {
    let slice = data
        .get(off..off + 4)
        .ok_or(ZipError::UnexpectedEof)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Crafts a raw single-entry ZIP bypassing `ZipWriter` path validation,
    /// used to verify `ZipReader` unconditionally refuses malicious archives.
    fn craft_raw_zip(
        raw_name: &str,
        data: &[u8],
        compression: ZipCompression,
        external_attrs: u32,
    ) -> Vec<u8> {
        let mut w = ZipWriter::new();
        let crc = crc32fast::hash(data);
        let compressed = match compression {
            ZipCompression::Stored => data.to_vec(),
            ZipCompression::Deflate => miniz_oxide::deflate::compress_to_vec(data, 6),
        };
        w.write_entry(
            raw_name.as_bytes(),
            compression.method_id(),
            crc,
            &compressed,
            data.len(),
            external_attrs,
        )
        .unwrap();
        w.finish()
    }

    #[test]
    fn zip_stored_and_deflate_round_trip_with_crc32() {
        let mut writer = ZipWriter::new();
        writer.add_dir("assets").unwrap();
        writer
            .add_file("assets/readme.txt", b"Hello Safe Zip!", ZipCompression::Stored)
            .unwrap();
        let repeated = b"The quick brown fox jumps over the lazy dog. ".repeat(32);
        writer
            .add_file("assets/story.txt", &repeated, ZipCompression::Deflate)
            .unwrap();
        writer
            .add_symlink("assets/sub/link.txt", "inner/readme.txt")
            .unwrap();

        let bytes = writer.finish();
        let reader = ZipReader::open(&bytes).unwrap();
        assert_eq!(reader.entries().len(), 4);

        assert!(reader.entries()[0].is_dir);
        assert_eq!(reader.entries()[0].path, "assets");

        assert_eq!(reader.extract(1).unwrap(), b"Hello Safe Zip!");
        assert_eq!(reader.extract(2).unwrap(), repeated);
        assert_eq!(reader.extract(3).unwrap(), b"inner/readme.txt");

        // Flip a byte in the stored payload to verify CRC32 mismatch detection.
        let mut corrupted = bytes.clone();
        let pos = corrupted
            .windows(15)
            .position(|w| w == b"Hello Safe Zip!")
            .unwrap();
        corrupted[pos] ^= 0xFF;
        let bad_reader = ZipReader::open(&corrupted).unwrap();
        assert!(matches!(
            bad_reader.extract(1),
            Err(ZipError::CrcMismatch { .. })
        ));
    }

    #[test]
    fn zip_slip_traversal_and_escaping_symlink_are_rejected() {
        let reg_attrs = (S_IFREG | 0o644) << 16;
        let link_attrs = (S_IFLNK | 0o777) << 16;

        let traversal_zip = craft_raw_zip("../../etc/passwd", b"pwn", ZipCompression::Stored, reg_attrs);
        assert!(matches!(
            ZipReader::open(&traversal_zip),
            Err(ZipError::UnsafePath(_))
        ));

        let abs_zip = craft_raw_zip("/abs/path", b"pwn", ZipCompression::Stored, reg_attrs);
        assert!(matches!(
            ZipReader::open(&abs_zip),
            Err(ZipError::UnsafePath(_))
        ));

        let drive_zip = craft_raw_zip("C:\\Windows\\win.ini", b"pwn", ZipCompression::Stored, reg_attrs);
        assert!(matches!(
            ZipReader::open(&drive_zip),
            Err(ZipError::UnsafePath(_))
        ));

        let escape_symlink_zip = craft_raw_zip(
            "dir/escape_link",
            b"../../etc/shadow",
            ZipCompression::Stored,
            link_attrs,
        );
        let reader = ZipReader::open(&escape_symlink_zip).unwrap();
        assert!(matches!(
            reader.extract(0),
            Err(ZipError::EscapingSymlink { .. })
        ));

        // A `..` that stays inside the root on its own can still escape through
        // another link (`a -> .`, `b -> a/..`), so it is refused too.
        let chained_zip = craft_raw_zip("b", b"a/..", ZipCompression::Stored, link_attrs);
        let reader = ZipReader::open(&chained_zip).unwrap();
        assert!(matches!(
            reader.extract(0),
            Err(ZipError::EscapingSymlink { .. })
        ));
    }

    #[test]
    fn zip_bomb_ratio_and_size_caps_are_enforced() {
        // 64 KiB of zeros compresses to ~70 bytes (>900x ratio).
        let bomb_payload = vec![0u8; 64 * 1024];
        let mut writer = ZipWriter::new();
        writer
            .add_file("zeros.bin", &bomb_payload, ZipCompression::Deflate)
            .unwrap();
        let zip_bytes = writer.finish();

        // Ratio cap rejection (default max_ratio = 100x).
        let err = ZipReader::open(&zip_bytes).unwrap_err();
        assert!(matches!(err, ZipError::BombRatioExceeded { .. }));

        // Entry size cap rejection (even with ratio check disabled).
        let size_policy = ZipPolicy {
            max_ratio: 0,
            max_entry_bytes: 16 * 1024,
            max_total_bytes: 128 * 1024,
            max_entries: 16,
        };
        let err = ZipReader::open_with_policy(&zip_bytes, size_policy).unwrap_err();
        assert!(matches!(
            err,
            ZipError::BombEntryTooLarge {
                limit: 16384,
                actual: 65536
            }
        ));

        // Total size cap rejection across multiple legitimate entries.
        let mut multi = ZipWriter::new();
        multi
            .add_file("a.bin", &[1u8; 4096], ZipCompression::Stored)
            .unwrap();
        multi
            .add_file("b.bin", &[2u8; 4096], ZipCompression::Stored)
            .unwrap();
        let multi_bytes = multi.finish();
        let total_policy = ZipPolicy {
            max_ratio: 100,
            max_entry_bytes: 5000,
            max_total_bytes: 6000,
            max_entries: 16,
        };
        let err = ZipReader::open_with_policy(&multi_bytes, total_policy).unwrap_err();
        assert!(matches!(
            err,
            ZipError::BombTotalTooLarge {
                limit: 6000,
                attempted: 8192
            }
        ));
    }
}
