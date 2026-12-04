//! Pure-Rust `#![no_std]` + `alloc` POSIX USTAR + PAX (`.tar`) encoder and
//! streaming decoder with unconditional Zip-Slip refusal and bomb guards.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

const BLOCK_SIZE: usize = 512;
const USTAR_NAME_MAX: usize = 100;
const USTAR_PREFIX_MAX: usize = 155;
const USTAR_LINKNAME_MAX: usize = 100;
const USTAR_MAX_OCTAL_SIZE: u64 = 0o777_7777_7777; // 8 GiB - 1
const MAX_PAX_HEADER_BYTES: u64 = 1024 * 1024; // 1 MiB cap for PAX metadata

/// Default policy limits for [`TarReader`].
pub const DEFAULT_MAX_ENTRY_BYTES: u64 = 32 * 1024 * 1024;
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_MAX_ENTRIES: usize = 100_000;

/// Errors returned by [`TarBuilder`], [`TarReader`], and path validators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TarError {
    /// Archive path attempted traversal, absolute root, NUL byte, or drive prefix.
    UnsafePath(String),
    /// Symlink target is absolute, contains NUL/drive prefix, or escapes archive root.
    EscapingSymlink { path: String, target: String },
    /// 512-byte tar header checksum mismatch.
    InvalidChecksum { expected: u32, actual: u32 },
    /// Input ended before the expected block or payload boundary.
    UnexpectedEof,
    /// Malformed USTAR header field.
    InvalidHeader(&'static str),
    /// Malformed PAX extended header record.
    InvalidPax(&'static str),
    /// Archive exceeded configured entry/total size or entry count bomb limits.
    BombLimitExceeded { limit: u64, attempted: u64 },
}

impl fmt::Display for TarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TarError::UnsafePath(p) => write!(f, "unsafe archive path: {p}"),
            TarError::EscapingSymlink { path, target } => {
                write!(f, "escaping symlink '{path}' -> '{target}'")
            }
            TarError::InvalidChecksum { expected, actual } => {
                write!(
                    f,
                    "invalid tar header checksum: expected {expected:#o}, got {actual:#o}"
                )
            }
            TarError::UnexpectedEof => f.write_str("unexpected end of tar stream"),
            TarError::InvalidHeader(msg) => write!(f, "invalid tar header: {msg}"),
            TarError::InvalidPax(msg) => write!(f, "invalid PAX extended header: {msg}"),
            TarError::BombLimitExceeded { limit, attempted } => {
                write!(
                    f,
                    "tar bomb limit exceeded: attempted {attempted} bytes (limit {limit})"
                )
            }
        }
    }
}

/// Resource limits enforced by [`TarReader`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TarPolicy {
    /// Maximum allowed size of any single entry in bytes.
    pub max_entry_bytes: u64,
    /// Maximum cumulative payload bytes across all entries in the archive.
    pub max_total_bytes: u64,
    /// Maximum number of entries allowed in the archive.
    pub max_entries: usize,
}

impl Default for TarPolicy {
    fn default() -> Self {
        Self {
            max_entry_bytes: DEFAULT_MAX_ENTRY_BYTES,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_entries: DEFAULT_MAX_ENTRIES,
        }
    }
}

/// Supported tar entry kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TarEntryKind {
    Regular,
    Directory,
    Symlink,
}

/// A single decoded tar archive entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TarEntry {
    /// Validated, normalized relative path (`/` separated, no leading/trailing `/`).
    pub path: String,
    pub kind: TarEntryKind,
    pub mode: u32,
    pub mtime: u64,
    pub size: u64,
    /// Validated relative symlink target (only `Some` for [`TarEntryKind::Symlink`]).
    pub link_target: Option<String>,
    /// File contents for [`TarEntryKind::Regular`]; empty for directories and symlinks.
    pub data: Vec<u8>,
}

/// Unconditionally validates an archive member path against Zip-Slip attacks.
///
/// Rejects:
/// - NUL bytes (`\0`)
/// - Leading `/` or `\` (absolute or UNC paths)
/// - Any `..` path component (with `/` or `\` separators)
/// - Windows drive prefixes (`C:`, `c:\...`, etc.)
/// - Empty paths (including `.` or `./`)
///
/// Returns the normalized `/`-separated relative path on success.
pub fn validate_safe_archive_path(raw: &str) -> Result<String, TarError> {
    if raw.is_empty() || raw.contains('\0') || raw.starts_with('/') || raw.starts_with('\\') {
        return Err(TarError::UnsafePath(raw.to_string()));
    }

    let mut normalized = String::with_capacity(raw.len());
    let mut first = true;

    for comp in raw.split(['/', '\\']) {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            return Err(TarError::UnsafePath(raw.to_string()));
        }
        let bytes = comp.as_bytes();
        if first && bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Err(TarError::UnsafePath(raw.to_string()));
        }
        if !first {
            normalized.push('/');
        }
        normalized.push_str(comp);
        first = false;
    }

    if normalized.is_empty() {
        return Err(TarError::UnsafePath(raw.to_string()));
    }

    Ok(normalized)
}

/// Unconditionally validates that a symlink at `entry_path` pointing to `target`
/// cannot escape the extraction root.
///
/// Rejects empty targets, NUL bytes, leading `/` or `\`, Windows drive prefixes,
/// and any `..` component. Parent traversal is refused outright rather than
/// counted against the link's depth: other links in the same archive can change
/// what a path resolves to (`a -> .` then `b -> a/..` lands above the root), so
/// a per-link depth check cannot prove `..` safe.
pub fn validate_safe_symlink_target(entry_path: &str, target: &str) -> Result<(), TarError> {
    let err = || TarError::EscapingSymlink {
        path: entry_path.to_string(),
        target: target.to_string(),
    };

    if target.is_empty()
        || target.contains('\0')
        || target.starts_with('/')
        || target.starts_with('\\')
    {
        return Err(err());
    }

    let first_comp = target.split(['/', '\\']).next().unwrap_or("");
    let fb = first_comp.as_bytes();
    if fb.len() >= 2 && fb[0].is_ascii_alphabetic() && fb[1] == b':' {
        return Err(err());
    }

    validate_safe_archive_path(entry_path).map_err(|_| err())?;

    if target.split(['/', '\\']).any(|comp| comp == "..") {
        return Err(err());
    }

    Ok(())
}

/// Computes the POSIX USTAR unsigned header checksum over a 512-byte block,
/// treating checksum bytes `148..156` as ASCII spaces (`0x20`).
pub fn compute_header_checksum(header: &[u8; BLOCK_SIZE]) -> u32 {
    let mut sum: u32 = 0;
    for (i, &b) in header.iter().enumerate() {
        if (148..156).contains(&i) {
            sum += b' ' as u32;
        } else {
            sum += b as u32;
        }
    }
    sum
}

/// Pure-Rust POSIX USTAR + PAX `.tar` encoder.
#[derive(Debug, Default)]
pub struct TarBuilder {
    out: Vec<u8>,
}

impl TarBuilder {
    pub fn new() -> Self {
        Self { out: Vec::new() }
    }

    /// Appends a regular file entry. Automatically emits a PAX (`x`) extended
    /// header when the path exceeds USTAR limits or contains non-ASCII bytes.
    pub fn add_file(
        &mut self,
        path: &str,
        data: &[u8],
        mode: u32,
        mtime: u64,
    ) -> Result<(), TarError> {
        let safe_path = validate_safe_archive_path(path)?;
        self.write_entry(
            &safe_path,
            TarEntryKind::Regular,
            mode,
            mtime,
            data.len() as u64,
            None,
        )?;
        self.out.extend_from_slice(data);
        self.pad_to_block(data.len());
        Ok(())
    }

    /// Appends a directory entry.
    pub fn add_dir(&mut self, path: &str, mode: u32, mtime: u64) -> Result<(), TarError> {
        let safe_path = validate_safe_archive_path(path)?;
        let dir_path = format!("{safe_path}/");
        self.write_entry(&dir_path, TarEntryKind::Directory, mode, mtime, 0, None)?;
        Ok(())
    }

    /// Appends a symlink entry after verifying both the entry path and symlink
    /// target stay within the extraction root.
    pub fn add_symlink(
        &mut self,
        path: &str,
        target: &str,
        mode: u32,
        mtime: u64,
    ) -> Result<(), TarError> {
        let safe_path = validate_safe_archive_path(path)?;
        validate_safe_symlink_target(&safe_path, target)?;
        self.write_entry(
            &safe_path,
            TarEntryKind::Symlink,
            mode,
            mtime,
            0,
            Some(target),
        )?;
        Ok(())
    }

    /// Finalizes the archive by appending the two 512-byte zero EOF blocks.
    pub fn finish(mut self) -> Vec<u8> {
        self.out.resize(self.out.len() + BLOCK_SIZE * 2, 0);
        self.out
    }

    fn write_entry(
        &mut self,
        path: &str,
        kind: TarEntryKind,
        mode: u32,
        mtime: u64,
        size: u64,
        link_target: Option<&str>,
    ) -> Result<(), TarError> {
        let split = split_ustar_path(path);
        let need_pax_path = split.is_none() || !path.is_ascii();
        let need_pax_size = size > USTAR_MAX_OCTAL_SIZE;
        let need_pax_link = link_target
            .map(|t| t.len() > USTAR_LINKNAME_MAX || !t.is_ascii())
            .unwrap_or(false);

        if need_pax_path || need_pax_size || need_pax_link {
            let mut pax_payload = Vec::new();
            if need_pax_path {
                append_pax_record(&mut pax_payload, "path", path);
            }
            if need_pax_size {
                let s = format!("{size}");
                append_pax_record(&mut pax_payload, "size", &s);
            }
            if let Some(t) = link_target {
                if need_pax_link {
                    append_pax_record(&mut pax_payload, "linkpath", t);
                }
            }
            let pax_name = pax_header_name(path);
            let pax_hdr = build_ustar_header(
                &pax_name,
                "",
                b'x',
                0o644,
                mtime,
                pax_payload.len() as u64,
                "",
            );
            self.out.extend_from_slice(&pax_hdr);
            self.out.extend_from_slice(&pax_payload);
            self.pad_to_block(pax_payload.len());
        }

        let (prefix, name) = match split {
            Some((p, n)) if path.is_ascii() => (p, n),
            _ => ("", truncate_ascii_bytes(path, USTAR_NAME_MAX)),
        };

        let link_field = link_target
            .map(|t| truncate_ascii_bytes(t, USTAR_LINKNAME_MAX))
            .unwrap_or("");

        let typeflag = match kind {
            TarEntryKind::Regular => b'0',
            TarEntryKind::Directory => b'5',
            TarEntryKind::Symlink => b'2',
        };

        let hdr_size = if size > USTAR_MAX_OCTAL_SIZE { 0 } else { size };
        let hdr = build_ustar_header(name, prefix, typeflag, mode, mtime, hdr_size, link_field);
        self.out.extend_from_slice(&hdr);
        Ok(())
    }

    fn pad_to_block(&mut self, len: usize) {
        let rem = len % BLOCK_SIZE;
        if rem != 0 {
            self.out.resize(self.out.len() + (BLOCK_SIZE - rem), 0);
        }
    }
}

fn append_pax_record(out: &mut Vec<u8>, key: &str, value: &str) {
    // Record format: "<total_len> <key>=<value>\n"
    let body_len = 1 + key.len() + 1 + value.len() + 1;
    let mut digits = 1usize;
    loop {
        let total = digits + body_len;
        let actual_digits = decimal_digits(total);
        if actual_digits == digits {
            let line = format!("{total} {key}={value}\n");
            out.extend_from_slice(line.as_bytes());
            return;
        }
        digits = actual_digits;
    }
}

fn decimal_digits(mut n: usize) -> usize {
    let mut d = 1;
    while n >= 10 {
        n /= 10;
        d += 1;
    }
    d
}

fn pax_header_name(path: &str) -> String {
    let base = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("entry");
    let prefix = "PaxHeaders.0/";
    let max_base = USTAR_NAME_MAX.saturating_sub(prefix.len());
    let short_base = truncate_ascii_bytes(base, max_base);
    format!("{prefix}{short_base}")
}

fn truncate_ascii_bytes(s: &str, max_len: usize) -> &str {
    if s.len() <= max_len {
        return s;
    }
    let mut end = max_len;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn split_ustar_path(path: &str) -> Option<(&str, &str)> {
    if path.len() <= USTAR_NAME_MAX {
        return Some(("", path));
    }
    if path.len() > USTAR_PREFIX_MAX + 1 + USTAR_NAME_MAX {
        return None;
    }
    // Find a '/' split point where prefix <= 155 and name <= 100.
    let min_split = path.len().saturating_sub(USTAR_NAME_MAX + 1);
    let max_split = path.len().min(USTAR_PREFIX_MAX);
    for (idx, b) in path.as_bytes().iter().enumerate() {
        if *b == b'/' && idx >= min_split && idx <= max_split && idx > 0 && idx + 1 < path.len() {
            let prefix = &path[..idx];
            let name = &path[idx + 1..];
            if prefix.len() <= USTAR_PREFIX_MAX && name.len() <= USTAR_NAME_MAX {
                return Some((prefix, name));
            }
        }
    }
    None
}

fn build_ustar_header(
    name: &str,
    prefix: &str,
    typeflag: u8,
    mode: u32,
    mtime: u64,
    size: u64,
    linkname: &str,
) -> [u8; BLOCK_SIZE] {
    let mut h = [0u8; BLOCK_SIZE];
    copy_trunc(&mut h[0..100], name.as_bytes());
    write_octal(&mut h[100..108], mode as u64);
    write_octal(&mut h[108..116], 0);
    write_octal(&mut h[116..124], 0);
    write_octal(&mut h[124..136], size);
    write_octal(&mut h[136..148], mtime);
    h[148..156].fill(b' ');
    h[156] = typeflag;
    copy_trunc(&mut h[157..257], linkname.as_bytes());
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    write_octal(&mut h[329..337], 0);
    write_octal(&mut h[337..345], 0);
    copy_trunc(&mut h[345..500], prefix.as_bytes());

    let csum = compute_header_checksum(&h);
    // Standard 6 octal digits + NUL + space
    let mut tmp = [b'0'; 6];
    let mut v = csum;
    for slot in tmp.iter_mut().rev() {
        *slot = b'0' + (v & 7) as u8;
        v >>= 3;
    }
    h[148..154].copy_from_slice(&tmp);
    h[154] = 0;
    h[155] = b' ';
    h
}

fn copy_trunc(dst: &mut [u8], src: &[u8]) {
    let n = dst.len().min(src.len());
    dst[..n].copy_from_slice(&src[..n]);
}

fn write_octal(dst: &mut [u8], mut val: u64) {
    let digits = dst.len() - 1;
    for slot in dst[..digits].iter_mut().rev() {
        *slot = b'0' + (val & 7) as u8;
        val >>= 3;
    }
    dst[digits] = 0;
}

#[derive(Debug, Default, Clone)]
struct PaxOverrides {
    path: Option<String>,
    size: Option<u64>,
    linkpath: Option<String>,
    mtime: Option<u64>,
}

impl PaxOverrides {
    fn clear(&mut self) {
        self.path = None;
        self.size = None;
        self.linkpath = None;
        self.mtime = None;
    }
}

/// Streaming POSIX USTAR + PAX `.tar` decoder with unconditional Zip-Slip
/// refusal, exact header checksum validation, and bomb guards.
#[derive(Debug)]
pub struct TarReader<'a> {
    data: &'a [u8],
    offset: usize,
    policy: TarPolicy,
    total_bytes: u64,
    entry_count: usize,
    global_pax: PaxOverrides,
    next_pax: PaxOverrides,
}

impl<'a> TarReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self::with_policy(data, TarPolicy::default())
    }

    pub fn with_policy(data: &'a [u8], policy: TarPolicy) -> Self {
        Self {
            data,
            offset: 0,
            policy,
            total_bytes: 0,
            entry_count: 0,
            global_pax: PaxOverrides::default(),
            next_pax: PaxOverrides::default(),
        }
    }

    /// Reads and validates the next entry from the tar stream.
    ///
    /// Returns `Ok(None)` at the standard zero-block end-of-archive marker.
    pub fn next_entry(&mut self) -> Result<Option<TarEntry>, TarError> {
        loop {
            if self.offset == self.data.len() {
                return Ok(None);
            }
            let remaining = self.data.len() - self.offset;
            if remaining < BLOCK_SIZE {
                return Err(TarError::UnexpectedEof);
            }

            let hdr_slice = &self.data[self.offset..self.offset + BLOCK_SIZE];
            let hdr: &[u8; BLOCK_SIZE] = hdr_slice
                .try_into()
                .map_err(|_| TarError::UnexpectedEof)?;

            // All-zero block signals end of archive.
            if hdr.iter().all(|&b| b == 0) {
                self.offset += BLOCK_SIZE;
                return Ok(None);
            }

            // Exact 512-byte header checksum validation.
            let expected_csum = parse_octal(&hdr[148..156])
                .ok_or(TarError::InvalidHeader("malformed checksum field"))?
                as u32;
            let actual_csum = compute_header_checksum(hdr);
            if actual_csum != expected_csum {
                return Err(TarError::InvalidChecksum {
                    expected: expected_csum,
                    actual: actual_csum,
                });
            }

            let mode = parse_octal(&hdr[100..108]).unwrap_or(0) as u32;
            let hdr_size = parse_size(&hdr[124..136])?;
            let hdr_mtime = parse_octal(&hdr[136..148]).unwrap_or(0);
            let typeflag = hdr[156];

            self.offset += BLOCK_SIZE;

            // Handle PAX extended headers (`x` = per-file, `g` = global).
            if typeflag == b'x' || typeflag == b'g' {
                if hdr_size > MAX_PAX_HEADER_BYTES {
                    return Err(TarError::BombLimitExceeded {
                        limit: MAX_PAX_HEADER_BYTES,
                        attempted: hdr_size,
                    });
                }
                let payload = self.take_payload(hdr_size)?;
                if typeflag == b'x' {
                    parse_pax_records(payload, &mut self.next_pax)?;
                } else {
                    parse_pax_records(payload, &mut self.global_pax)?;
                }
                continue;
            }

            // Resolve effective metadata (per-file PAX > global PAX > USTAR header).
            let raw_path = if let Some(p) = self
                .next_pax
                .path
                .take()
                .or_else(|| self.global_pax.path.clone())
            {
                p
            } else {
                let name = parse_cstr(&hdr[0..100])?;
                let prefix = parse_cstr(&hdr[345..500])?;
                if prefix.is_empty() {
                    name.to_string()
                } else {
                    format!("{prefix}/{name}")
                }
            };

            let size = self
                .next_pax
                .size
                .take()
                .or(self.global_pax.size)
                .unwrap_or(hdr_size);

            let mtime = self
                .next_pax
                .mtime
                .take()
                .or(self.global_pax.mtime)
                .unwrap_or(hdr_mtime);

            let pax_link = self
                .next_pax
                .linkpath
                .take()
                .or_else(|| self.global_pax.linkpath.clone());

            self.next_pax.clear();

            // Determine entry kind.
            let kind = match typeflag {
                b'0' | 0 => {
                    if raw_path.ends_with('/') {
                        TarEntryKind::Directory
                    } else {
                        TarEntryKind::Regular
                    }
                }
                b'5' => TarEntryKind::Directory,
                b'2' => TarEntryKind::Symlink,
                _ => {
                    return Err(TarError::InvalidHeader("unsupported tar typeflag"));
                }
            };

            // Unconditional Zip-Slip path-traversal refusal.
            let safe_path = validate_safe_archive_path(&raw_path)?;

            // Unconditional escaping symlink refusal.
            let link_target = if kind == TarEntryKind::Symlink {
                let raw_target = match pax_link {
                    Some(t) => t,
                    None => parse_cstr(&hdr[157..257])?.to_string(),
                };
                validate_safe_symlink_target(&safe_path, &raw_target)?;
                Some(raw_target)
            } else {
                None
            };

            // Bomb guards: entry count, per-entry size, cumulative total size.
            if self.entry_count >= self.policy.max_entries {
                return Err(TarError::BombLimitExceeded {
                    limit: self.policy.max_entries as u64,
                    attempted: (self.entry_count as u64).saturating_add(1),
                });
            }
            if size > self.policy.max_entry_bytes {
                return Err(TarError::BombLimitExceeded {
                    limit: self.policy.max_entry_bytes,
                    attempted: size,
                });
            }
            let new_total = self
                .total_bytes
                .checked_add(size)
                .ok_or(TarError::BombLimitExceeded {
                    limit: self.policy.max_total_bytes,
                    attempted: u64::MAX,
                })?;
            if new_total > self.policy.max_total_bytes {
                return Err(TarError::BombLimitExceeded {
                    limit: self.policy.max_total_bytes,
                    attempted: new_total,
                });
            }

            let payload = self.take_payload(size)?;
            let data = if kind == TarEntryKind::Regular {
                payload.to_vec()
            } else {
                Vec::new()
            };

            self.total_bytes = new_total;
            self.entry_count += 1;

            return Ok(Some(TarEntry {
                path: safe_path,
                kind,
                mode,
                mtime,
                size,
                link_target,
                data,
            }));
        }
    }

    /// Consumes the stream and returns all validated entries.
    pub fn read_all(mut self) -> Result<Vec<TarEntry>, TarError> {
        let mut entries = Vec::new();
        while let Some(entry) = self.next_entry()? {
            entries.push(entry);
        }
        Ok(entries)
    }

    fn take_payload(&mut self, size: u64) -> Result<&'a [u8], TarError> {
        let size_usize = usize::try_from(size).map_err(|_| TarError::BombLimitExceeded {
            limit: self.policy.max_entry_bytes,
            attempted: size,
        })?;
        let padded = round_up_block(size_usize).ok_or(TarError::UnexpectedEof)?;
        let end_data = self
            .offset
            .checked_add(size_usize)
            .ok_or(TarError::UnexpectedEof)?;
        let end_padded = self
            .offset
            .checked_add(padded)
            .ok_or(TarError::UnexpectedEof)?;

        if end_data > self.data.len() {
            return Err(TarError::UnexpectedEof);
        }
        let slice = &self.data[self.offset..end_data];
        // Allow final payload to sit at exact EOF without trailing padding if
        // truncated after payload, otherwise advance by padded block size.
        self.offset = end_padded.min(self.data.len());
        Ok(slice)
    }
}

fn round_up_block(n: usize) -> Option<usize> {
    let rem = n % BLOCK_SIZE;
    if rem == 0 {
        Some(n)
    } else {
        n.checked_add(BLOCK_SIZE - rem)
    }
}

fn parse_cstr(field: &[u8]) -> Result<&str, TarError> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    core::str::from_utf8(&field[..end]).map_err(|_| TarError::InvalidHeader("non-UTF-8 string"))
}

fn parse_octal(field: &[u8]) -> Option<u64> {
    let mut start = 0;
    while start < field.len() && (field[start] == b' ' || field[start] == 0) {
        start += 1;
    }
    let mut end = start;
    while end < field.len() && field[end] != 0 && field[end] != b' ' {
        end += 1;
    }
    if start == end {
        return Some(0);
    }
    let mut val: u64 = 0;
    for &b in &field[start..end] {
        if !(b'0'..=b'7').contains(&b) {
            return None;
        }
        val = val.checked_mul(8)?.checked_add((b - b'0') as u64)?;
    }
    Some(val)
}

fn parse_size(field: &[u8]) -> Result<u64, TarError> {
    if !field.is_empty() && (field[0] & 0x80) != 0 {
        // Base-256 big-endian binary size encoding.
        let mut val: u64 = (field[0] & 0x7f) as u64;
        for &b in &field[1..] {
            val = val
                .checked_mul(256)
                .and_then(|v| v.checked_add(b as u64))
                .ok_or(TarError::InvalidHeader("binary size overflow"))?;
        }
        return Ok(val);
    }
    parse_octal(field).ok_or(TarError::InvalidHeader("malformed size field"))
}

fn parse_pax_records(data: &[u8], out: &mut PaxOverrides) -> Result<(), TarError> {
    let mut pos = 0;
    while pos < data.len() {
        let rest = &data[pos..];
        let space = rest
            .iter()
            .position(|&b| b == b' ')
            .ok_or(TarError::InvalidPax("missing length delimiter"))?;
        let len_str =
            core::str::from_utf8(&rest[..space]).map_err(|_| TarError::InvalidPax("bad length"))?;
        let rec_len: usize = len_str
            .parse()
            .map_err(|_| TarError::InvalidPax("invalid record length"))?;
        if rec_len < space + 3 || rec_len > rest.len() {
            return Err(TarError::InvalidPax("record length out of bounds"));
        }
        let rec = &rest[space + 1..rec_len];
        if *rec.last().unwrap_or(&0) != b'\n' {
            return Err(TarError::InvalidPax("missing record newline"));
        }
        let body = &rec[..rec.len() - 1];
        let eq = body
            .iter()
            .position(|&b| b == b'=')
            .ok_or(TarError::InvalidPax("missing '=' in record"))?;
        let key =
            core::str::from_utf8(&body[..eq]).map_err(|_| TarError::InvalidPax("bad key UTF-8"))?;
        let val = core::str::from_utf8(&body[eq + 1..])
            .map_err(|_| TarError::InvalidPax("bad value UTF-8"))?;

        match key {
            "path" => out.path = Some(val.to_string()),
            "linkpath" => out.linkpath = Some(val.to_string()),
            "size" => {
                let parsed: u64 = val
                    .parse()
                    .map_err(|_| TarError::InvalidPax("invalid PAX size"))?;
                out.size = Some(parsed);
            }
            "mtime" => {
                // PAX mtime may have fractional seconds (e.g. "1700000000.123").
                let secs_str = val.split('.').next().unwrap_or(val);
                if let Ok(secs) = secs_str.parse::<u64>() {
                    out.mtime = Some(secs);
                }
            }
            _ => {}
        }

        pos += rec_len;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper that crafts a raw USTAR tar bypassing `TarBuilder` validation,
    /// used to verify `TarReader` unconditionally rejects malicious archives.
    fn craft_raw_tar_entry(
        name: &str,
        typeflag: u8,
        linkname: &str,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        let hdr = build_ustar_header(
            name,
            "",
            typeflag,
            0o644,
            1_700_000_000,
            payload.len() as u64,
            linkname,
        );
        out.extend_from_slice(&hdr);
        out.extend_from_slice(payload);
        let rem = payload.len() % BLOCK_SIZE;
        if rem != 0 {
            out.resize(out.len() + (BLOCK_SIZE - rem), 0);
        }
        out.resize(out.len() + BLOCK_SIZE * 2, 0);
        out
    }

    #[test]
    fn ustar_and_pax_long_path_round_trip() {
        let long_path = format!(
            "{}/{}/deep_leaf_document_with_unicode_\u{00e9}.txt",
            "segment_alpha_0123456789".repeat(5),
            "segment_beta_abcdefghij".repeat(5)
        );
        assert!(long_path.len() > 260);

        let mut builder = TarBuilder::new();
        builder.add_dir("docs", 0o755, 1_700_000_001).unwrap();
        builder
            .add_file("docs/hello.txt", b"hello sex-archive", 0o644, 1_700_000_002)
            .unwrap();
        builder
            .add_file(&long_path, b"pax payload bytes", 0o600, 1_700_000_003)
            .unwrap();
        builder
            .add_symlink("docs/sub/link.txt", "inner/hello.txt", 0o777, 1_700_000_004)
            .unwrap();

        let archive = builder.finish();
        let entries = TarReader::new(&archive).read_all().unwrap();
        assert_eq!(entries.len(), 4);

        assert_eq!(entries[0].path, "docs");
        assert_eq!(entries[0].kind, TarEntryKind::Directory);

        assert_eq!(entries[1].path, "docs/hello.txt");
        assert_eq!(entries[1].kind, TarEntryKind::Regular);
        assert_eq!(entries[1].data, b"hello sex-archive");

        assert_eq!(entries[2].path, long_path);
        assert_eq!(entries[2].kind, TarEntryKind::Regular);
        assert_eq!(entries[2].data, b"pax payload bytes");

        assert_eq!(entries[3].path, "docs/sub/link.txt");
        assert_eq!(entries[3].kind, TarEntryKind::Symlink);
        assert_eq!(entries[3].link_target.as_deref(), Some("inner/hello.txt"));
    }

    #[test]
    fn checksum_mismatch_is_rejected() {
        let mut builder = TarBuilder::new();
        builder.add_file("a.txt", b"data", 0o644, 0).unwrap();
        let mut archive = builder.finish();
        // Flip a byte inside the header name without updating checksum.
        archive[0] ^= 0x01;
        let err = TarReader::new(&archive).read_all().unwrap_err();
        assert!(matches!(err, TarError::InvalidChecksum { .. }));
    }

    #[test]
    fn zip_slip_paths_and_escaping_symlinks_are_rejected() {
        // Direct validator checks
        assert!(matches!(
            validate_safe_archive_path("../../etc/passwd"),
            Err(TarError::UnsafePath(_))
        ));
        assert!(matches!(
            validate_safe_archive_path("/abs/path"),
            Err(TarError::UnsafePath(_))
        ));
        assert!(matches!(
            validate_safe_archive_path("C:\\Windows\\system32"),
            Err(TarError::UnsafePath(_))
        ));
        assert!(matches!(
            validate_safe_archive_path("ok\0evil"),
            Err(TarError::UnsafePath(_))
        ));
        assert!(matches!(
            validate_safe_symlink_target("dir/link", "../../etc/passwd"),
            Err(TarError::EscapingSymlink { .. })
        ));
        assert!(matches!(
            validate_safe_symlink_target("link", "/etc/passwd"),
            Err(TarError::EscapingSymlink { .. })
        ));

        // Reader rejects raw crafted traversal entries unconditionally
        let traversal_tar = craft_raw_tar_entry("../../etc/passwd", b'0', "", b"pwn");
        assert!(matches!(
            TarReader::new(&traversal_tar).read_all(),
            Err(TarError::UnsafePath(_))
        ));

        let abs_tar = craft_raw_tar_entry("/abs/path", b'0', "", b"pwn");
        assert!(matches!(
            TarReader::new(&abs_tar).read_all(),
            Err(TarError::UnsafePath(_))
        ));

        let escape_symlink_tar = craft_raw_tar_entry("a/link", b'2', "../../etc/shadow", b"");
        assert!(matches!(
            TarReader::new(&escape_symlink_tar).read_all(),
            Err(TarError::EscapingSymlink { .. })
        ));

        // `a -> .` is harmless alone, but with `b -> a/..` the pair resolves above
        // the root, so any `..` in a link target is refused.
        assert!(validate_safe_symlink_target("a", ".").is_ok());
        assert!(matches!(
            validate_safe_symlink_target("b", "a/.."),
            Err(TarError::EscapingSymlink { .. })
        ));
        assert!(matches!(
            validate_safe_symlink_target("dir/sub/link", "../sibling"),
            Err(TarError::EscapingSymlink { .. })
        ));
        let chained_tar = craft_raw_tar_entry("b", b'2', "a/..", b"");
        assert!(matches!(
            TarReader::new(&chained_tar).read_all(),
            Err(TarError::EscapingSymlink { .. })
        ));
        let mut builder = TarBuilder::new();
        assert!(builder.add_symlink("b", "a/..", 0o777, 0).is_err());
    }

    #[test]
    fn max_total_bytes_bomb_guard_rejects_oversized_archive() {
        let mut builder = TarBuilder::new();
        builder.add_file("one.bin", &[0xAA; 600], 0o644, 0).unwrap();
        builder.add_file("two.bin", &[0xBB; 600], 0o644, 0).unwrap();
        let archive = builder.finish();

        let policy = TarPolicy {
            max_entry_bytes: 1024,
            max_total_bytes: 1000,
            max_entries: 10,
        };
        let err = TarReader::with_policy(&archive, policy)
            .read_all()
            .unwrap_err();
        assert_eq!(
            err,
            TarError::BombLimitExceeded {
                limit: 1000,
                attempted: 1200,
            }
        );
    }
}
