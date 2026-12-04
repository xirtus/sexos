// SPDX-License-Identifier: GPL-3.0-only
//! `SexFiles` Zero-Drop Live Hotswap State Capsule.
//!
//! Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency
//! state serialization and hydration engine for live `sexfiles` server hotswaps.
//!
//! Captures and restores across a live `hotswap` with **zero closed file handles
//! and zero lost dirty writes**:
//! 1. **Open File Descriptors** ([`PreservedOpenFd`]): `(fd, owner_pd, inode_id,
//!    offset, flags, generation)` with strict flag validation and `(owner_pd, fd)`
//!    uniqueness enforcement.
//! 2. **Advisory Byte-Range Locks** ([`PreservedByteLock`]): `(inode_id, owner_pd,
//!    start, len, exclusive)` with full exclusivity invariant verification on
//!    hydrate (shared-shared allowed, any overlapping cross-PD exclusive lock
//!    rejected).
//! 3. **Unflushed Write-Ahead Journal Transactions** ([`PreservedJournalTxn`]):
//!    `(txn_id, target_lba, data, crc32)` verified against IEEE 802.3 CRC-32 and
//!    replayed idempotently in strictly monotonic `txn_id` order upon hydrate.
//! 4. **Active FDE Key-Slot Handle Metadata & Web-Storage Origin Quotas**
//!    ([`PreservedFdeSlot`], [`PreservedOriginQuota`]): opaque key-slot handle
//!    metadata with zero-plaintext `Debug` redaction and scrub-on-drop, paired
//!    with per-origin web-storage quota counters.
//! 5. **Deterministic Binary Codec + SHA-256 Integrity Verification**: canonical
//!    sorted little-endian wire format authenticated with FIPS 180-4 SHA-256 and
//!    constant-time digest verification.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::hint::black_box;
use core::sync::atomic::{compiler_fence, Ordering};

/// Binary capsule magic header (`"SXFHSW01"`).
pub const CAPSULE_MAGIC: [u8; 8] = *b"SXFHSW01";

/// Current binary capsule format version.
pub const CAPSULE_VERSION: u32 = 1;

/// SHA-256 digest length in bytes.
pub const SHA256_LEN: usize = 32;

/// Opaque FDE key-slot handle token length in bytes.
pub const FDE_HANDLE_TOKEN_LEN: usize = 32;

/// Cipher suite ID: RFC 8439 ChaCha20-Poly1305.
pub const CIPHER_SUITE_CHACHA20_POLY1305: u16 = 1;

/// Cipher suite ID: AES-256-XTS.
pub const CIPHER_SUITE_AES256_XTS: u16 = 2;

/// Hard upper bound on a single journal transaction payload (16 MiB) to guard
/// against untrusted length prefixes during decode.
pub const MAX_JOURNAL_TXN_BYTES: usize = 16 * 1024 * 1024;

/// Hard upper bound on origin string length during decode (4 KiB).
pub const MAX_ORIGIN_BYTES: usize = 4096;

/// Hard upper bound on section record counts during decode.
pub const MAX_SECTION_RECORDS: usize = 1_000_000;

/// Open file descriptor access and mode flags (`RO` / `RW` / `Append`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FdFlags(u32);

impl FdFlags {
    /// Read-only access mode.
    pub const READ_ONLY: Self = Self(0x01);
    /// Read-write access mode.
    pub const READ_WRITE: Self = Self(0x02);
    /// Append mode (writes always advance to EOF).
    pub const APPEND: Self = Self(0x04);
    /// Read-write + append combined convenience flag.
    pub const READ_WRITE_APPEND: Self = Self(0x02 | 0x04);

    const ALL_VALID_MASK: u32 = 0x01 | 0x02 | 0x04;

    /// Constructs validated `FdFlags` from raw bits.
    ///
    /// Rejects unknown bits, empty access mode (neither RO nor RW nor Append),
    /// and mutually exclusive `READ_ONLY | READ_WRITE` or `READ_ONLY | APPEND`.
    pub const fn from_bits(bits: u32) -> Option<Self> {
        if (bits & !Self::ALL_VALID_MASK) != 0 {
            return None;
        }
        let ro = (bits & Self::READ_ONLY.0) != 0;
        let rw = (bits & Self::READ_WRITE.0) != 0;
        let append = (bits & Self::APPEND.0) != 0;
        if (!ro && !rw && !append) || (ro && (rw || append)) {
            return None;
        }
        Some(Self(bits))
    }

    /// Returns the raw bit representation.
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Returns `true` if the flag combination is valid.
    pub const fn is_valid(self) -> bool {
        Self::from_bits(self.0).is_some()
    }

    /// Returns `true` if opened read-only.
    pub const fn is_read_only(self) -> bool {
        (self.0 & Self::READ_ONLY.0) != 0
    }

    /// Returns `true` if opened read-write.
    pub const fn is_read_write(self) -> bool {
        (self.0 & Self::READ_WRITE.0) != 0
    }

    /// Returns `true` if append mode is enabled.
    pub const fn is_append(self) -> bool {
        (self.0 & Self::APPEND.0) != 0
    }
}

/// Preserved open file descriptor state across a live `sexfiles` hotswap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedOpenFd {
    /// File descriptor number within `owner_pd`.
    pub fd: u32,
    /// Owning protection domain (process/client) identifier.
    pub owner_pd: u64,
    /// Target filesystem inode identifier.
    pub inode_id: u64,
    /// Current seek byte offset.
    pub offset: u64,
    /// Access mode flags (`RO` / `RW` / `Append`).
    pub flags: FdFlags,
    /// Inode/handle generation counter for stale-handle detection.
    pub generation: u64,
}

/// Preserved POSIX-style advisory byte-range lock.
///
/// `len == 0` follows POSIX `fcntl` semantics (locks from `start` through EOF,
/// i.e. `u64::MAX`). Non-zero `len` locks the half-open interval
/// `[start, start + len)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedByteLock {
    /// Target inode identifier.
    pub inode_id: u64,
    /// Owning protection domain identifier.
    pub owner_pd: u64,
    /// Inclusive starting byte offset.
    pub start: u64,
    /// Byte length (`0` denotes to-EOF).
    pub len: u64,
    /// `true` for an exclusive (write) lock, `false` for a shared (read) lock.
    pub exclusive: bool,
}

impl PreservedByteLock {
    /// Computes the exclusive upper bound of the locked interval, or `None` on
    /// `u64` arithmetic overflow.
    pub const fn end_exclusive(&self) -> Option<u64> {
        if self.len == 0 {
            Some(u64::MAX)
        } else {
            self.start.checked_add(self.len)
        }
    }

    /// Returns `true` if two locks on the same inode overlap in byte range.
    pub fn overlaps(&self, other: &Self) -> Result<bool, HotswapStateError> {
        if self.inode_id != other.inode_id {
            return Ok(false);
        }
        let end_a = self
            .end_exclusive()
            .ok_or(HotswapStateError::InvalidByteLockRange {
                inode_id: self.inode_id,
                start: self.start,
                len: self.len,
            })?;
        let end_b = other
            .end_exclusive()
            .ok_or(HotswapStateError::InvalidByteLockRange {
                inode_id: other.inode_id,
                start: other.start,
                len: other.len,
            })?;
        // Handle the edge case where start == u64::MAX and len == 0.
        if self.len == 0 && other.len == 0 {
            return Ok(true);
        }
        Ok(self.start < end_b && other.start < end_a)
    }

    /// Returns `true` if this lock conflicts with `other` under POSIX advisory
    /// lock exclusivity rules (overlapping ranges on the same inode held by
    /// different PDs where at least one lock is exclusive).
    pub fn conflicts_with(&self, other: &Self) -> Result<bool, HotswapStateError> {
        if self.owner_pd == other.owner_pd {
            return Ok(false);
        }
        if !self.exclusive && !other.exclusive {
            return Ok(false);
        }
        self.overlaps(other)
    }
}

/// Unflushed write-ahead journal transaction preserved across a live hotswap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedJournalTxn {
    /// Strictly monotonic transaction sequence identifier.
    pub txn_id: u64,
    /// Target logical block address (LBA) on backing storage.
    pub target_lba: u64,
    /// Dirty payload bytes to be replayed to `target_lba`.
    pub data: Vec<u8>,
    /// IEEE 802.3 CRC-32 over `(txn_id, target_lba, data.len(), data)`.
    pub crc32: u32,
}

impl PreservedJournalTxn {
    /// Constructs a new journal transaction with its IEEE 802.3 CRC-32 computed.
    pub fn new(txn_id: u64, target_lba: u64, data: Vec<u8>) -> Self {
        let crc32 = compute_journal_crc32(txn_id, target_lba, &data);
        Self {
            txn_id,
            target_lba,
            data,
            crc32,
        }
    }

    /// Recomputes and verifies the transaction's CRC-32 checksum.
    pub fn verify_crc32(&self) -> bool {
        compute_journal_crc32(self.txn_id, self.target_lba, &self.data) == self.crc32
    }
}

/// Active FDE volume key-slot handle metadata.
///
/// Stores only opaque key-slot handle metadata (never raw plaintext key
/// material) and enforces zero-plaintext [`fmt::Debug`] redaction plus
/// volatile-style scrub on [`Drop`].
#[derive(Clone, PartialEq, Eq)]
pub struct PreservedFdeSlot {
    /// Encrypted volume identifier.
    pub volume_id: u64,
    /// Active key-slot index on the volume.
    pub slot_index: u8,
    /// Monotonic key rotation epoch.
    pub key_epoch: u32,
    /// Negotiated cipher suite identifier.
    pub cipher_suite: u16,
    /// Opaque sealed key-slot handle token (redacted in `Debug`, scrubbed on drop).
    pub handle_token: [u8; FDE_HANDLE_TOKEN_LEN],
    /// Whether this key slot is currently unlocked/active.
    pub active: bool,
}

impl PreservedFdeSlot {
    /// Scrubs the opaque handle token bytes in place without unsafe code.
    pub fn scrub(&mut self) {
        for byte in &mut self.handle_token {
            *byte = black_box(0u8);
        }
        compiler_fence(Ordering::SeqCst);
    }
}

impl Drop for PreservedFdeSlot {
    fn drop(&mut self) {
        self.scrub();
    }
}

impl fmt::Debug for PreservedFdeSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreservedFdeSlot")
            .field("volume_id", &self.volume_id)
            .field("slot_index", &self.slot_index)
            .field("key_epoch", &self.key_epoch)
            .field("cipher_suite", &self.cipher_suite)
            .field("handle_token", &"<redacted>")
            .field("active", &self.active)
            .finish()
    }
}

/// Preserved web-storage per-origin quota counter metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedOriginQuota {
    /// Canonical origin identifier (e.g. `"https://example.org:443"`).
    pub origin: String,
    /// Current bytes charged to this origin.
    pub used_bytes: u64,
    /// Configured byte ceiling for this origin.
    pub quota_bytes: u64,
    /// Current per-origin cryptographic key epoch.
    pub key_epoch: u32,
    /// Whether the origin holds persistent-storage eviction immunity.
    pub persistent: bool,
}

/// Live `sexfiles` server state exported before hotswap and hydrated after.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilesLiveState {
    /// Monotonic hotswap capsule generation counter.
    pub capsule_generation: u64,
    /// Highest WAL `txn_id` already applied to storage (for idempotent replay).
    pub last_replayed_txn_id: u64,
    /// Active open file descriptors.
    pub open_fds: Vec<PreservedOpenFd>,
    /// Active advisory byte-range locks.
    pub byte_locks: Vec<PreservedByteLock>,
    /// Unflushed write-ahead journal transactions pending replay.
    pub journal_txns: Vec<PreservedJournalTxn>,
    /// Active FDE volume key-slot handle metadata.
    pub fde_slots: Vec<PreservedFdeSlot>,
    /// Per-origin web-storage quota counters.
    pub origin_quotas: Vec<PreservedOriginQuota>,
    /// Materialized block image produced by monotonic WAL replay on hydrate.
    pub replayed_blocks: BTreeMap<u64, Vec<u8>>,
    /// Number of journal transactions newly applied during the last hydrate.
    pub replayed_txn_count: usize,
    /// Number of journal transactions skipped idempotently during the last hydrate.
    pub skipped_txn_count: usize,
}

/// Authenticated, deterministically-ordered `SexFiles` hotswap state capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilesHotswapCapsule {
    /// Binary format version (`CAPSULE_VERSION`).
    pub version: u32,
    /// Monotonic hotswap capsule generation counter.
    pub capsule_generation: u64,
    /// Highest WAL `txn_id` already applied prior to export.
    pub last_replayed_txn_id: u64,
    /// Canonically sorted open file descriptors.
    pub open_fds: Vec<PreservedOpenFd>,
    /// Canonically sorted advisory byte-range locks.
    pub byte_locks: Vec<PreservedByteLock>,
    /// Canonically sorted unflushed WAL transactions.
    pub journal_txns: Vec<PreservedJournalTxn>,
    /// Canonically sorted FDE volume key-slot handle metadata.
    pub fde_slots: Vec<PreservedFdeSlot>,
    /// Canonically sorted web-storage origin quota counters.
    pub origin_quotas: Vec<PreservedOriginQuota>,
    /// FIPS 180-4 SHA-256 digest over the canonical binary body.
    pub sha256: [u8; SHA256_LEN],
}

/// Errors returned by `SexFiles` hotswap state export, codec, and hydration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotswapStateError {
    /// Wire buffer is shorter than required header/footer or truncated mid-record.
    TruncatedInput,
    /// Trailing unparsed bytes remain after decoding the capsule.
    TrailingBytes(usize),
    /// Magic header bytes do not match [`CAPSULE_MAGIC`].
    InvalidMagic,
    /// Unsupported capsule format version.
    UnsupportedVersion(u32),
    /// SHA-256 integrity digest verification failed (tampered capsule).
    IntegrityCheckFailed,
    /// Invalid `FdFlags` bitmask encountered.
    InvalidFdFlags { owner_pd: u64, fd: u32, raw_bits: u32 },
    /// Duplicate `(owner_pd, fd)` open file descriptor detected.
    DuplicateOpenFd { owner_pd: u64, fd: u32 },
    /// Byte-range lock `start + len` overflowed `u64`.
    InvalidByteLockRange { inode_id: u64, start: u64, len: u64 },
    /// Advisory byte-range lock exclusivity invariant violated on hydrate.
    ByteLockConflict {
        inode_id: u64,
        first_owner_pd: u64,
        second_owner_pd: u64,
    },
    /// Journal transaction failed IEEE 802.3 CRC-32 verification.
    CorruptJournalTxn {
        txn_id: u64,
        expected_crc32: u32,
        actual_crc32: u32,
    },
    /// Duplicate journal `txn_id` with conflicting LBA or payload.
    ConflictingDuplicateTxn { txn_id: u64 },
    /// Invalid or unsupported FDE cipher suite identifier.
    InvalidCipherSuite { volume_id: u64, cipher_suite: u16 },
    /// Duplicate `(volume_id, slot_index)` FDE slot entry.
    DuplicateFdeSlot { volume_id: u64, slot_index: u8 },
    /// Empty or invalid UTF-8 origin string in web-storage quota table.
    InvalidOrigin,
    /// Duplicate web-storage origin entry.
    DuplicateOrigin(String),
    /// Length prefix exceeded safety limits during decode.
    LimitExceeded,
}

impl FilesHotswapCapsule {
    /// Encodes this capsule into its deterministic binary wire format,
    /// including the trailing 32-byte SHA-256 integrity digest.
    pub fn encode(&self) -> Vec<u8> {
        let mut body = self.encode_body();
        body.extend_from_slice(&self.sha256);
        body
    }

    /// Decodes a binary capsule and verifies its magic, version, bounds, and
    /// SHA-256 integrity digest in constant time.
    pub fn decode(bytes: &[u8]) -> Result<Self, HotswapStateError> {
        let min_len = CAPSULE_MAGIC.len() + 4 + 8 + 8 + SHA256_LEN;
        if bytes.len() < min_len {
            return Err(HotswapStateError::TruncatedInput);
        }

        let payload_len = bytes.len() - SHA256_LEN;
        let payload = &bytes[..payload_len];
        let expected_digest = &bytes[payload_len..];
        let actual_digest = sha256(payload);
        if !ct_eq_32(&actual_digest, expected_digest) {
            return Err(HotswapStateError::IntegrityCheckFailed);
        }

        let mut cur = Cursor::new(payload);
        let magic = cur.read_array::<8>()?;
        if magic != CAPSULE_MAGIC {
            return Err(HotswapStateError::InvalidMagic);
        }

        let version = cur.read_u32()?;
        if version != CAPSULE_VERSION {
            return Err(HotswapStateError::UnsupportedVersion(version));
        }

        let capsule_generation = cur.read_u64()?;
        let last_replayed_txn_id = cur.read_u64()?;

        // 1. Open FDs
        let fd_count = cur.read_count()?;
        let mut open_fds = Vec::with_capacity(fd_count);
        for _ in 0..fd_count {
            let fd = cur.read_u32()?;
            let owner_pd = cur.read_u64()?;
            let inode_id = cur.read_u64()?;
            let offset = cur.read_u64()?;
            let raw_bits = cur.read_u32()?;
            let flags = FdFlags::from_bits(raw_bits).ok_or(HotswapStateError::InvalidFdFlags {
                owner_pd,
                fd,
                raw_bits,
            })?;
            let generation = cur.read_u64()?;
            open_fds.push(PreservedOpenFd {
                fd,
                owner_pd,
                inode_id,
                offset,
                flags,
                generation,
            });
        }

        // 2. Advisory byte-range locks
        let lock_count = cur.read_count()?;
        let mut byte_locks = Vec::with_capacity(lock_count);
        for _ in 0..lock_count {
            let inode_id = cur.read_u64()?;
            let owner_pd = cur.read_u64()?;
            let start = cur.read_u64()?;
            let len = cur.read_u64()?;
            let exclusive = cur.read_bool()?;
            byte_locks.push(PreservedByteLock {
                inode_id,
                owner_pd,
                start,
                len,
                exclusive,
            });
        }

        // 3. Journal transactions
        let txn_count = cur.read_count()?;
        let mut journal_txns = Vec::with_capacity(txn_count);
        for _ in 0..txn_count {
            let txn_id = cur.read_u64()?;
            let target_lba = cur.read_u64()?;
            let crc32 = cur.read_u32()?;
            let data_len = cur.read_u32()? as usize;
            if data_len > MAX_JOURNAL_TXN_BYTES {
                return Err(HotswapStateError::LimitExceeded);
            }
            let data = cur.read_slice(data_len)?.to_vec();
            journal_txns.push(PreservedJournalTxn {
                txn_id,
                target_lba,
                data,
                crc32,
            });
        }

        // 4. FDE key-slot handles
        let fde_count = cur.read_count()?;
        let mut fde_slots = Vec::with_capacity(fde_count);
        for _ in 0..fde_count {
            let volume_id = cur.read_u64()?;
            let slot_index = cur.read_u8()?;
            let key_epoch = cur.read_u32()?;
            let cipher_suite = cur.read_u16()?;
            let handle_token = cur.read_array::<FDE_HANDLE_TOKEN_LEN>()?;
            let active = cur.read_bool()?;
            fde_slots.push(PreservedFdeSlot {
                volume_id,
                slot_index,
                key_epoch,
                cipher_suite,
                handle_token,
                active,
            });
        }

        // 5. Web-storage origin quotas
        let quota_count = cur.read_count()?;
        let mut origin_quotas = Vec::with_capacity(quota_count);
        for _ in 0..quota_count {
            let origin_len = cur.read_u32()? as usize;
            if origin_len == 0 || origin_len > MAX_ORIGIN_BYTES {
                return Err(HotswapStateError::InvalidOrigin);
            }
            let origin_bytes = cur.read_slice(origin_len)?;
            let origin_str = core::str::from_utf8(origin_bytes)
                .map_err(|_| HotswapStateError::InvalidOrigin)?;
            let used_bytes = cur.read_u64()?;
            let quota_bytes = cur.read_u64()?;
            let key_epoch = cur.read_u32()?;
            let persistent = cur.read_bool()?;
            origin_quotas.push(PreservedOriginQuota {
                origin: String::from(origin_str),
                used_bytes,
                quota_bytes,
                key_epoch,
                persistent,
            });
        }

        if cur.remaining() != 0 {
            return Err(HotswapStateError::TrailingBytes(cur.remaining()));
        }

        Ok(Self {
            version,
            capsule_generation,
            last_replayed_txn_id,
            open_fds,
            byte_locks,
            journal_txns,
            fde_slots,
            origin_quotas,
            sha256: actual_digest,
        })
    }

    /// Recomputes the canonical SHA-256 digest over the capsule body and
    /// compares it against `self.sha256` in constant time.
    pub fn verify_integrity(&self) -> bool {
        let body = self.encode_body();
        let digest = sha256(&body);
        ct_eq_32(&digest, &self.sha256)
    }

    /// Recomputes and stores `self.sha256` from the current capsule fields.
    pub fn recompute_digest(&mut self) {
        let body = self.encode_body();
        self.sha256 = sha256(&body);
    }

    fn encode_body(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&CAPSULE_MAGIC);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&self.capsule_generation.to_le_bytes());
        out.extend_from_slice(&self.last_replayed_txn_id.to_le_bytes());

        // 1. Open FDs
        out.extend_from_slice(&(self.open_fds.len() as u32).to_le_bytes());
        for fd in &self.open_fds {
            out.extend_from_slice(&fd.fd.to_le_bytes());
            out.extend_from_slice(&fd.owner_pd.to_le_bytes());
            out.extend_from_slice(&fd.inode_id.to_le_bytes());
            out.extend_from_slice(&fd.offset.to_le_bytes());
            out.extend_from_slice(&fd.flags.bits().to_le_bytes());
            out.extend_from_slice(&fd.generation.to_le_bytes());
        }

        // 2. Byte-range locks
        out.extend_from_slice(&(self.byte_locks.len() as u32).to_le_bytes());
        for lock in &self.byte_locks {
            out.extend_from_slice(&lock.inode_id.to_le_bytes());
            out.extend_from_slice(&lock.owner_pd.to_le_bytes());
            out.extend_from_slice(&lock.start.to_le_bytes());
            out.extend_from_slice(&lock.len.to_le_bytes());
            out.push(if lock.exclusive { 1 } else { 0 });
        }

        // 3. Journal transactions
        out.extend_from_slice(&(self.journal_txns.len() as u32).to_le_bytes());
        for txn in &self.journal_txns {
            out.extend_from_slice(&txn.txn_id.to_le_bytes());
            out.extend_from_slice(&txn.target_lba.to_le_bytes());
            out.extend_from_slice(&txn.crc32.to_le_bytes());
            out.extend_from_slice(&(txn.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&txn.data);
        }

        // 4. FDE key-slot handle metadata
        out.extend_from_slice(&(self.fde_slots.len() as u32).to_le_bytes());
        for slot in &self.fde_slots {
            out.extend_from_slice(&slot.volume_id.to_le_bytes());
            out.push(slot.slot_index);
            out.extend_from_slice(&slot.key_epoch.to_le_bytes());
            out.extend_from_slice(&slot.cipher_suite.to_le_bytes());
            out.extend_from_slice(&slot.handle_token);
            out.push(if slot.active { 1 } else { 0 });
        }

        // 5. Web-storage origin quotas
        out.extend_from_slice(&(self.origin_quotas.len() as u32).to_le_bytes());
        for q in &self.origin_quotas {
            let origin_bytes = q.origin.as_bytes();
            out.extend_from_slice(&(origin_bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(origin_bytes);
            out.extend_from_slice(&q.used_bytes.to_le_bytes());
            out.extend_from_slice(&q.quota_bytes.to_le_bytes());
            out.extend_from_slice(&q.key_epoch.to_le_bytes());
            out.push(if q.persistent { 1 } else { 0 });
        }

        out
    }
}

/// Captures live `sexfiles` state into a canonically-sorted, SHA-256
/// authenticated [`FilesHotswapCapsule`].
///
/// Validates all open FD flags/uniqueness, byte-range lock invariants, journal
/// CRC-32 checksums, FDE slot uniqueness, and origin quota uniqueness before
/// sealing the capsule.
pub fn export_files_state(state: &FilesLiveState) -> Result<FilesHotswapCapsule, HotswapStateError> {
    let mut open_fds = state.open_fds.clone();
    open_fds.sort_by_key(|f| (f.owner_pd, f.fd));
    validate_open_fds(&open_fds)?;

    let mut byte_locks = state.byte_locks.clone();
    byte_locks.sort_by_key(|l| (l.inode_id, l.start, l.len, l.owner_pd, l.exclusive));
    validate_byte_locks(&byte_locks)?;

    let mut journal_txns = state.journal_txns.clone();
    journal_txns.sort_by_key(|t| t.txn_id);
    validate_journal_txns(&journal_txns)?;

    let mut fde_slots = state.fde_slots.clone();
    fde_slots.sort_by_key(|s| (s.volume_id, s.slot_index));
    validate_fde_slots(&fde_slots)?;

    let mut origin_quotas = state.origin_quotas.clone();
    origin_quotas.sort_by(|a, b| a.origin.cmp(&b.origin));
    validate_origin_quotas(&origin_quotas)?;

    let mut capsule = FilesHotswapCapsule {
        version: CAPSULE_VERSION,
        capsule_generation: state.capsule_generation,
        last_replayed_txn_id: state.last_replayed_txn_id,
        open_fds,
        byte_locks,
        journal_txns,
        fde_slots,
        origin_quotas,
        sha256: [0u8; SHA256_LEN],
    };
    capsule.recompute_digest();
    Ok(capsule)
}

/// Hydrates a [`FilesLiveState`] from an authenticated [`FilesHotswapCapsule`].
///
/// Enforces:
/// 1. Format version and constant-time SHA-256 capsule integrity verification.
/// 2. Open FD flag validity and `(owner_pd, fd)` uniqueness.
/// 3. Advisory byte-range lock exclusivity invariants across all protection
///    domains.
/// 4. Per-transaction IEEE 802.3 CRC-32 verification and idempotent replay in
///    strictly monotonic `txn_id` order (skipping any `txn_id <= last_replayed_txn_id`
///    and deduplicating identical duplicate transactions).
/// 5. FDE key-slot metadata and web-storage origin quota restoration.
pub fn hydrate_files_state(
    capsule: &FilesHotswapCapsule,
) -> Result<FilesLiveState, HotswapStateError> {
    if capsule.version != CAPSULE_VERSION {
        return Err(HotswapStateError::UnsupportedVersion(capsule.version));
    }
    if !capsule.verify_integrity() {
        return Err(HotswapStateError::IntegrityCheckFailed);
    }

    let mut open_fds = capsule.open_fds.clone();
    open_fds.sort_by_key(|f| (f.owner_pd, f.fd));
    validate_open_fds(&open_fds)?;

    let mut byte_locks = capsule.byte_locks.clone();
    byte_locks.sort_by_key(|l| (l.inode_id, l.start, l.len, l.owner_pd, l.exclusive));
    validate_byte_locks(&byte_locks)?;

    let mut journal_txns = capsule.journal_txns.clone();
    journal_txns.sort_by_key(|t| t.txn_id);
    validate_journal_txns(&journal_txns)?;

    let mut fde_slots = capsule.fde_slots.clone();
    fde_slots.sort_by_key(|s| (s.volume_id, s.slot_index));
    validate_fde_slots(&fde_slots)?;

    let mut origin_quotas = capsule.origin_quotas.clone();
    origin_quotas.sort_by(|a, b| a.origin.cmp(&b.origin));
    validate_origin_quotas(&origin_quotas)?;

    // Idempotent monotonic WAL replay.
    let mut replayed_blocks: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
    let mut last_replayed_txn_id = capsule.last_replayed_txn_id;
    let mut replayed_txn_count: usize = 0;
    let mut skipped_txn_count: usize = 0;

    for txn in &journal_txns {
        if txn.txn_id <= last_replayed_txn_id {
            skipped_txn_count += 1;
            continue;
        }
        replayed_blocks.insert(txn.target_lba, txn.data.clone());
        last_replayed_txn_id = txn.txn_id;
        replayed_txn_count += 1;
    }

    Ok(FilesLiveState {
        capsule_generation: capsule.capsule_generation,
        last_replayed_txn_id,
        open_fds,
        byte_locks,
        journal_txns,
        fde_slots,
        origin_quotas,
        replayed_blocks,
        replayed_txn_count,
        skipped_txn_count,
    })
}

/// Convenience wrapper that decodes a binary capsule and hydrates it into a
/// [`FilesLiveState`].
pub fn hydrate_files_state_from_bytes(bytes: &[u8]) -> Result<FilesLiveState, HotswapStateError> {
    let capsule = FilesHotswapCapsule::decode(bytes)?;
    hydrate_files_state(&capsule)
}

// ---------------------------------------------------------------------------
// Invariant validators
// ---------------------------------------------------------------------------

fn validate_open_fds(sorted_fds: &[PreservedOpenFd]) -> Result<(), HotswapStateError> {
    for (idx, fd) in sorted_fds.iter().enumerate() {
        if !fd.flags.is_valid() {
            return Err(HotswapStateError::InvalidFdFlags {
                owner_pd: fd.owner_pd,
                fd: fd.fd,
                raw_bits: fd.flags.bits(),
            });
        }
        if idx > 0 {
            let prev = &sorted_fds[idx - 1];
            if prev.owner_pd == fd.owner_pd && prev.fd == fd.fd {
                return Err(HotswapStateError::DuplicateOpenFd {
                    owner_pd: fd.owner_pd,
                    fd: fd.fd,
                });
            }
        }
    }
    Ok(())
}

fn validate_byte_locks(sorted_locks: &[PreservedByteLock]) -> Result<(), HotswapStateError> {
    for lock in sorted_locks {
        if lock.end_exclusive().is_none() {
            return Err(HotswapStateError::InvalidByteLockRange {
                inode_id: lock.inode_id,
                start: lock.start,
                len: lock.len,
            });
        }
    }

    // Locks are sorted by `inode_id`, so we only compare locks within the same
    // contiguous `inode_id` run.
    let mut run_start = 0usize;
    while run_start < sorted_locks.len() {
        let inode_id = sorted_locks[run_start].inode_id;
        let mut run_end = run_start + 1;
        while run_end < sorted_locks.len() && sorted_locks[run_end].inode_id == inode_id {
            run_end += 1;
        }
        for i in run_start..run_end {
            for j in (i + 1)..run_end {
                let a = &sorted_locks[i];
                let b = &sorted_locks[j];
                if a.conflicts_with(b)? {
                    return Err(HotswapStateError::ByteLockConflict {
                        inode_id,
                        first_owner_pd: a.owner_pd,
                        second_owner_pd: b.owner_pd,
                    });
                }
            }
        }
        run_start = run_end;
    }
    Ok(())
}

fn validate_journal_txns(sorted_txns: &[PreservedJournalTxn]) -> Result<(), HotswapStateError> {
    for (idx, txn) in sorted_txns.iter().enumerate() {
        let actual_crc32 = compute_journal_crc32(txn.txn_id, txn.target_lba, &txn.data);
        if actual_crc32 != txn.crc32 {
            return Err(HotswapStateError::CorruptJournalTxn {
                txn_id: txn.txn_id,
                expected_crc32: txn.crc32,
                actual_crc32,
            });
        }
        if idx > 0 {
            let prev = &sorted_txns[idx - 1];
            if prev.txn_id == txn.txn_id
                && (prev.target_lba != txn.target_lba || prev.data != txn.data)
            {
                return Err(HotswapStateError::ConflictingDuplicateTxn {
                    txn_id: txn.txn_id,
                });
            }
        }
    }
    Ok(())
}

fn validate_fde_slots(sorted_slots: &[PreservedFdeSlot]) -> Result<(), HotswapStateError> {
    for (idx, slot) in sorted_slots.iter().enumerate() {
        if slot.cipher_suite != CIPHER_SUITE_CHACHA20_POLY1305
            && slot.cipher_suite != CIPHER_SUITE_AES256_XTS
        {
            return Err(HotswapStateError::InvalidCipherSuite {
                volume_id: slot.volume_id,
                cipher_suite: slot.cipher_suite,
            });
        }
        if idx > 0 {
            let prev = &sorted_slots[idx - 1];
            if prev.volume_id == slot.volume_id && prev.slot_index == slot.slot_index {
                return Err(HotswapStateError::DuplicateFdeSlot {
                    volume_id: slot.volume_id,
                    slot_index: slot.slot_index,
                });
            }
        }
    }
    Ok(())
}

fn validate_origin_quotas(sorted_quotas: &[PreservedOriginQuota]) -> Result<(), HotswapStateError> {
    for (idx, q) in sorted_quotas.iter().enumerate() {
        if q.origin.is_empty() || q.origin.len() > MAX_ORIGIN_BYTES {
            return Err(HotswapStateError::InvalidOrigin);
        }
        if idx > 0 && sorted_quotas[idx - 1].origin == q.origin {
            return Err(HotswapStateError::DuplicateOrigin(q.origin.clone()));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Binary cursor helper
// ---------------------------------------------------------------------------

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], HotswapStateError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(HotswapStateError::TruncatedInput)?;
        if end > self.buf.len() {
            return Err(HotswapStateError::TruncatedInput);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], HotswapStateError> {
        let slice = self.read_slice(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn read_u8(&mut self) -> Result<u8, HotswapStateError> {
        Ok(self.read_array::<1>()?[0])
    }

    fn read_bool(&mut self) -> Result<bool, HotswapStateError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(HotswapStateError::IntegrityCheckFailed),
        }
    }

    fn read_u16(&mut self) -> Result<u16, HotswapStateError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, HotswapStateError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, HotswapStateError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_count(&mut self) -> Result<usize, HotswapStateError> {
        let count = self.read_u32()? as usize;
        if count > MAX_SECTION_RECORDS {
            return Err(HotswapStateError::LimitExceeded);
        }
        Ok(count)
    }
}

// ---------------------------------------------------------------------------
// IEEE 802.3 CRC-32 (pure integer math)
// ---------------------------------------------------------------------------

/// Computes the IEEE 802.3 CRC-32 checksum over a journal transaction's
/// canonical fields `(txn_id, target_lba, data.len() as u64, data)`.
pub fn compute_journal_crc32(txn_id: u64, target_lba: u64, data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    crc = crc32_update(crc, &txn_id.to_le_bytes());
    crc = crc32_update(crc, &target_lba.to_le_bytes());
    crc = crc32_update(crc, &(data.len() as u64).to_le_bytes());
    crc = crc32_update(crc, data);
    !crc
}

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    crc
}

// ---------------------------------------------------------------------------
// FIPS 180-4 SHA-256 (pure integer math, zero external deps)
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Computes the FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; SHA256_LEN] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut offset = 0usize;

    while offset + 64 <= data.len() {
        sha256_compress(&mut h, &data[offset..offset + 64]);
        offset += 64;
    }

    let rem = data.len() - offset;
    let mut block = [0u8; 64];
    block[..rem].copy_from_slice(&data[offset..]);
    block[rem] = 0x80;

    if rem >= 56 {
        sha256_compress(&mut h, &block);
        block = [0u8; 64];
    }
    block[56..64].copy_from_slice(&bit_len.to_be_bytes());
    sha256_compress(&mut h, &block);

    let mut out = [0u8; SHA256_LEN];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha256_compress(h: &mut [u32; 8], block: &[u8]) {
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

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    h[0] = h[0].wrapping_add(a);
    h[1] = h[1].wrapping_add(b);
    h[2] = h[2].wrapping_add(c);
    h[3] = h[3].wrapping_add(d);
    h[4] = h[4].wrapping_add(e);
    h[5] = h[5].wrapping_add(f);
    h[6] = h[6].wrapping_add(g);
    h[7] = h[7].wrapping_add(hh);
}

/// Constant-time 32-byte equality comparison.
fn ct_eq_32(a: &[u8; 32], b: &[u8]) -> bool {
    if b.len() != 32 {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::vec;

    fn sample_live_state() -> FilesLiveState {
        FilesLiveState {
            capsule_generation: 42,
            last_replayed_txn_id: 100,
            open_fds: vec![
                PreservedOpenFd {
                    fd: 5,
                    owner_pd: 20,
                    inode_id: 9001,
                    offset: 4096,
                    flags: FdFlags::READ_WRITE_APPEND,
                    generation: 7,
                },
                PreservedOpenFd {
                    fd: 3,
                    owner_pd: 10,
                    inode_id: 9001,
                    offset: 128,
                    flags: FdFlags::READ_ONLY,
                    generation: 7,
                },
                PreservedOpenFd {
                    fd: 4,
                    owner_pd: 10,
                    inode_id: 9002,
                    offset: 8192,
                    flags: FdFlags::READ_WRITE,
                    generation: 2,
                },
            ],
            byte_locks: vec![
                PreservedByteLock {
                    inode_id: 9001,
                    owner_pd: 10,
                    start: 0,
                    len: 4096,
                    exclusive: false,
                },
                PreservedByteLock {
                    inode_id: 9001,
                    owner_pd: 20,
                    start: 1024,
                    len: 2048,
                    exclusive: false,
                },
                PreservedByteLock {
                    inode_id: 9001,
                    owner_pd: 30,
                    start: 4096,
                    len: 4096,
                    exclusive: true,
                },
            ],
            journal_txns: vec![
                PreservedJournalTxn::new(102, 500, b"newer-write-lba-500".to_vec()),
                PreservedJournalTxn::new(101, 500, b"older-write-lba-500".to_vec()),
                PreservedJournalTxn::new(103, 501, b"fresh-write-lba-501".to_vec()),
            ],
            fde_slots: vec![PreservedFdeSlot {
                volume_id: 1,
                slot_index: 0,
                key_epoch: 9,
                cipher_suite: CIPHER_SUITE_CHACHA20_POLY1305,
                handle_token: [0xA5; FDE_HANDLE_TOKEN_LEN],
                active: true,
            }],
            origin_quotas: vec![
                PreservedOriginQuota {
                    origin: String::from("https://z.example.org"),
                    used_bytes: 65536,
                    quota_bytes: 1_048_576,
                    key_epoch: 3,
                    persistent: true,
                },
                PreservedOriginQuota {
                    origin: String::from("https://a.example.org"),
                    used_bytes: 1024,
                    quota_bytes: 524_288,
                    key_epoch: 1,
                    persistent: false,
                },
            ],
            replayed_blocks: BTreeMap::new(),
            replayed_txn_count: 0,
            skipped_txn_count: 0,
        }
    }

    #[test]
    fn test_open_fd_offset_flags_and_generation_preservation() {
        let state = sample_live_state();
        let capsule = export_files_state(&state).expect("export should succeed");
        let wire = capsule.encode();
        let hydrated = hydrate_files_state_from_bytes(&wire).expect("hydrate should succeed");

        assert_eq!(hydrated.capsule_generation, 42);
        assert_eq!(hydrated.open_fds.len(), 3);

        // Canonically sorted by (owner_pd, fd)
        assert_eq!(hydrated.open_fds[0].owner_pd, 10);
        assert_eq!(hydrated.open_fds[0].fd, 3);
        assert_eq!(hydrated.open_fds[0].offset, 128);
        assert!(hydrated.open_fds[0].flags.is_read_only());
        assert!(!hydrated.open_fds[0].flags.is_append());
        assert_eq!(hydrated.open_fds[0].generation, 7);

        assert_eq!(hydrated.open_fds[1].owner_pd, 10);
        assert_eq!(hydrated.open_fds[1].fd, 4);
        assert_eq!(hydrated.open_fds[1].offset, 8192);
        assert!(hydrated.open_fds[1].flags.is_read_write());
        assert!(!hydrated.open_fds[1].flags.is_append());

        assert_eq!(hydrated.open_fds[2].owner_pd, 20);
        assert_eq!(hydrated.open_fds[2].fd, 5);
        assert_eq!(hydrated.open_fds[2].offset, 4096);
        assert!(hydrated.open_fds[2].flags.is_read_write());
        assert!(hydrated.open_fds[2].flags.is_append());

        // Invalid flag combinations must be rejected.
        assert!(FdFlags::from_bits(0).is_none());
        assert!(FdFlags::from_bits(0x01 | 0x02).is_none());
        assert!(FdFlags::from_bits(0x01 | 0x04).is_none());
        assert!(FdFlags::from_bits(0x80).is_none());
    }

    #[test]
    fn test_duplicate_open_fd_rejected() {
        let mut state = sample_live_state();
        state.open_fds.push(PreservedOpenFd {
            fd: 3,
            owner_pd: 10,
            inode_id: 9999,
            offset: 0,
            flags: FdFlags::READ_ONLY,
            generation: 1,
        });
        assert_eq!(
            export_files_state(&state),
            Err(HotswapStateError::DuplicateOpenFd {
                owner_pd: 10,
                fd: 3,
            })
        );
    }

    #[test]
    fn test_byte_lock_shared_allowed_and_exclusive_conflict_detected_on_hydrate() {
        // Shared-shared overlap + adjacent exclusive lock succeeds.
        let state = sample_live_state();
        let capsule = export_files_state(&state).expect("valid lock set must export");
        let hydrated = hydrate_files_state(&capsule).expect("valid lock set must hydrate");
        assert_eq!(hydrated.byte_locks.len(), 3);

        // Now inject an overlapping exclusive lock from PD 40 onto [2048, 6144)
        // which overlaps PD 10's shared lock [0, 4096) and PD 30's exclusive lock [4096, 8192).
        let mut bad_capsule = capsule.clone();
        bad_capsule.byte_locks.push(PreservedByteLock {
            inode_id: 9001,
            owner_pd: 40,
            start: 2048,
            len: 4096,
            exclusive: true,
        });
        bad_capsule.recompute_digest();

        let err = hydrate_files_state(&bad_capsule).expect_err("exclusive conflict must fail");
        assert!(matches!(
            err,
            HotswapStateError::ByteLockConflict { inode_id: 9001, .. }
        ));

        // Exclusive-exclusive overlap with EOF lock (len == 0) must also fail.
        let mut eof_conflict = capsule;
        eof_conflict.byte_locks.push(PreservedByteLock {
            inode_id: 9001,
            owner_pd: 99,
            start: 5000,
            len: 0, // to EOF, overlaps [4096, 8192)
            exclusive: true,
        });
        eof_conflict.recompute_digest();
        assert!(matches!(
            hydrate_files_state(&eof_conflict),
            Err(HotswapStateError::ByteLockConflict { inode_id: 9001, .. })
        ));
    }

    #[test]
    fn test_monotonic_wal_replay_and_idempotency() {
        let mut state = sample_live_state();
        // Add an already-applied transaction (txn_id == 100 <= last_replayed_txn_id)
        // and an identical duplicate of txn 101 to verify idempotency.
        state
            .journal_txns
            .push(PreservedJournalTxn::new(100, 500, b"stale-txn-100".to_vec()));
        state.journal_txns.push(PreservedJournalTxn::new(
            101,
            500,
            b"older-write-lba-500".to_vec(),
        ));

        let capsule = export_files_state(&state).expect("export should succeed");
        let hydrated = hydrate_files_state(&capsule).expect("hydrate should succeed");

        // Txn 100 skipped (<= 100), txn 101 applied once (duplicate skipped),
        // txn 102 overwrote LBA 500 after txn 101, txn 103 wrote LBA 501.
        assert_eq!(hydrated.last_replayed_txn_id, 103);
        assert_eq!(hydrated.replayed_txn_count, 3);
        assert_eq!(hydrated.skipped_txn_count, 2);
        assert_eq!(
            hydrated.replayed_blocks.get(&500).map(Vec::as_slice),
            Some(b"newer-write-lba-500".as_slice())
        );
        assert_eq!(
            hydrated.replayed_blocks.get(&501).map(Vec::as_slice),
            Some(b"fresh-write-lba-501".as_slice())
        );

        // Re-exporting and re-hydrating the already-hydrated state must be
        // completely idempotent (0 newly replayed txns).
        let capsule2 = export_files_state(&hydrated).expect("second export should succeed");
        let hydrated2 = hydrate_files_state(&capsule2).expect("second hydrate should succeed");
        assert_eq!(hydrated2.last_replayed_txn_id, 103);
        assert_eq!(hydrated2.replayed_txn_count, 0);
        assert_eq!(hydrated2.skipped_txn_count, hydrated.journal_txns.len());
    }

    #[test]
    fn test_corrupt_journal_crc32_tamper_rejected() {
        let state = sample_live_state();
        let mut capsule = export_files_state(&state).expect("export should succeed");

        // Tamper with a journal payload byte AND re-sign the outer SHA-256 so
        // the journal-level CRC-32 check is specifically exercised.
        let target_txn_id = capsule.journal_txns[0].txn_id;
        capsule.journal_txns[0].data[0] ^= 0xFF;
        capsule.recompute_digest();

        let err = hydrate_files_state(&capsule).expect_err("corrupt WAL CRC-32 must be rejected");
        assert!(matches!(
            err,
            HotswapStateError::CorruptJournalTxn { txn_id, .. } if txn_id == target_txn_id
        ));

        // Tampering with target_lba must also invalidate CRC-32.
        let mut capsule2 = export_files_state(&state).expect("export should succeed");
        capsule2.journal_txns[1].target_lba += 1;
        capsule2.recompute_digest();
        assert!(matches!(
            hydrate_files_state(&capsule2),
            Err(HotswapStateError::CorruptJournalTxn { .. })
        ));
    }

    #[test]
    fn test_fde_key_slot_preservation_and_debug_redaction() {
        let secret_handle: [u8; FDE_HANDLE_TOKEN_LEN] = [
            0xDE, 0xAD, 0xBE, 0xEF, 0x13, 0x37, 0x42, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0x11, 0x22,
            0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
            0x08, 0x09, 0x0A, 0x0B,
        ];
        let mut state = sample_live_state();
        state.fde_slots[0].handle_token = secret_handle;

        let capsule = export_files_state(&state).expect("export should succeed");
        let hydrated =
            hydrate_files_state_from_bytes(&capsule.encode()).expect("hydrate should succeed");

        assert_eq!(hydrated.fde_slots.len(), 1);
        assert_eq!(hydrated.fde_slots[0].volume_id, 1);
        assert_eq!(hydrated.fde_slots[0].slot_index, 0);
        assert_eq!(hydrated.fde_slots[0].key_epoch, 9);
        assert_eq!(
            hydrated.fde_slots[0].cipher_suite,
            CIPHER_SUITE_CHACHA20_POLY1305
        );
        assert_eq!(hydrated.fde_slots[0].handle_token, secret_handle);
        assert!(hydrated.fde_slots[0].active);

        // Verify zero-plaintext Debug redaction on both slot and capsule.
        let slot_dbg = format!("{:?}", hydrated.fde_slots[0]);
        assert!(slot_dbg.contains("<redacted>"));
        assert!(!slot_dbg.contains("222")); // 0xDE
        assert!(!slot_dbg.contains("173")); // 0xAD
        assert!(!slot_dbg.contains("190")); // 0xBE

        let capsule_dbg = format!("{:?}", capsule);
        assert!(capsule_dbg.contains("<redacted>"));
        assert!(!capsule_dbg.contains("222, 173, 190, 239"));

        // Verify origin quotas are preserved and canonically sorted.
        assert_eq!(hydrated.origin_quotas.len(), 2);
        assert_eq!(hydrated.origin_quotas[0].origin, "https://a.example.org");
        assert_eq!(hydrated.origin_quotas[0].used_bytes, 1024);
        assert!(!hydrated.origin_quotas[0].persistent);
        assert_eq!(hydrated.origin_quotas[1].origin, "https://z.example.org");
        assert_eq!(hydrated.origin_quotas[1].used_bytes, 65536);
        assert!(hydrated.origin_quotas[1].persistent);
    }

    #[test]
    fn test_sha256_capsule_tamper_refusal_wire_and_in_memory() {
        let state = sample_live_state();
        let capsule = export_files_state(&state).expect("export should succeed");
        let wire = capsule.encode();

        // Flip a bit in the header/payload region.
        let mut tampered_body = wire.clone();
        tampered_body[20] ^= 0x01;
        assert_eq!(
            FilesHotswapCapsule::decode(&tampered_body),
            Err(HotswapStateError::IntegrityCheckFailed)
        );

        // Flip a bit in the trailing SHA-256 digest.
        let mut tampered_digest = wire.clone();
        let last = tampered_digest.len() - 1;
        tampered_digest[last] ^= 0x80;
        assert_eq!(
            hydrate_files_state_from_bytes(&tampered_digest),
            Err(HotswapStateError::IntegrityCheckFailed)
        );

        // Mutate a field in-memory without updating sha256.
        let mut mutated_capsule = capsule;
        mutated_capsule.open_fds[0].offset += 1;
        assert_eq!(
            hydrate_files_state(&mutated_capsule),
            Err(HotswapStateError::IntegrityCheckFailed)
        );
    }

    #[test]
    fn test_deterministic_binary_encoding_and_sha256_test_vector() {
        // FIPS 180-4 SHA-256("abc") known-answer test vector.
        let digest = sha256(b"abc");
        let expected: [u8; 32] = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(digest, expected);

        // Exporting equivalent states with reversed input ordering must produce
        // byte-for-byte identical binary capsules and SHA-256 digests.
        let state_a = sample_live_state();
        let mut state_b = sample_live_state();
        state_b.open_fds.reverse();
        state_b.byte_locks.reverse();
        state_b.journal_txns.reverse();
        state_b.origin_quotas.reverse();

        let cap_a = export_files_state(&state_a).expect("export a");
        let cap_b = export_files_state(&state_b).expect("export b");
        assert_eq!(cap_a.sha256, cap_b.sha256);
        assert_eq!(cap_a.encode(), cap_b.encode());
    }

    #[test]
    fn test_truncated_and_conflicting_duplicate_txn_rejected() {
        // Truncated wire input must fail cleanly without panicking.
        assert_eq!(
            FilesHotswapCapsule::decode(&[0u8; 12]),
            Err(HotswapStateError::TruncatedInput)
        );

        // Duplicate txn_id with conflicting payload must be rejected.
        let mut state = sample_live_state();
        state.journal_txns.push(PreservedJournalTxn::new(
            101,
            500,
            b"divergent-payload-for-101".to_vec(),
        ));
        assert_eq!(
            export_files_state(&state),
            Err(HotswapStateError::ConflictingDuplicateTxn { txn_id: 101 })
        );
    }
}
