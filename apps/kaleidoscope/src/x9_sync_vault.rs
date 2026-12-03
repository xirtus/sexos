// SPDX-License-Identifier: GPL-3.0-only
//! End-to-end encrypted X9 Bookmark, Open-Tab & Passkey Sync Vault (`#![no_std]` + `alloc`).
//!
//! Enables peer-to-peer Kaleidoscope synchronization across SexOS desktop and
//! laptop devices directly over X9 with zero cloud servers:
//! - **Last-Write-Wins (LWW) CRDT** ordered strictly by `(hlc_timestamp, device_id)`
//!   via [`LwwSyncClock`], guaranteeing commutative, associative, idempotent
//!   convergence across any number of devices and merge orders.
//! - **Tombstone deletion** so deleted bookmarks, closed tabs, and revoked
//!   passkeys propagate cleanly and are never resurrected by stale replicas.
//! - **Compact `SXSV` v1 binary delta wire format** with end-to-end encryption
//!   (domain-separated SHA-256-CTR stream cipher) plus dual integrity verification
//!   (FNV-1a 64-bit fast checksum + keyed HMAC-SHA256 authentication tag).

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;

use sex_web::{Fnv1a64Hasher, Sha256Hasher};

/// Magic header for `SXSV` (SexOS X9 Sync Vault) binary delta packets.
pub const SXSV_MAGIC: [u8; 4] = *b"SXSV";
/// Wire protocol version 1.
pub const SXSV_VERSION_V1: u8 = 1;
/// Flag bit indicating the record payload is end-to-end encrypted.
pub const SXSV_FLAG_ENCRYPTED: u8 = 0x01;
/// Flag bit indicating the delta contains at least one tombstone deletion.
pub const SXSV_FLAG_HAS_TOMBSTONES: u8 = 0x02;
/// Fixed header size in bytes:
/// magic(4) + ver(1) + flags(1) + reserved(2) + sender(16) + since_ms(8)
/// + nonce(16) + record_count(4) + ciphertext_len(4) = 56 bytes.
pub const SXSV_HEADER_BYTES: usize = 56;
/// Fixed trailer size in bytes: fnv1a64(8) + hmac_sha256(32) = 40 bytes.
pub const SXSV_TRAILER_BYTES: usize = 40;
/// Maximum permitted `SXSV` packet size (512 KiB).
pub const MAX_SXSV_PACKET_BYTES: usize = 512 * 1024;
/// Maximum number of sync records allowed in a single delta packet.
pub const MAX_SXSV_RECORDS: usize = 4096;

/// Hybrid Logical Clock (HLC) paired with a 128-bit X9 device identity.
///
/// Total order is defined strictly by `(hlc_timestamp(), device_id)`, where
/// `hlc_timestamp()` packs `(physical_ms << 32) | logical`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LwwSyncClock {
    pub physical_ms: u64,
    pub logical: u32,
    pub device_id: [u8; 16],
}

impl LwwSyncClock {
    pub const fn new(physical_ms: u64, logical: u32, device_id: [u8; 16]) -> Self {
        Self {
            physical_ms,
            logical,
            device_id,
        }
    }

    /// Helper to derive a deterministic 16-byte device ID from a `u64` tag.
    pub const fn device_id_from_u64(id: u64) -> [u8; 16] {
        let b = id.to_be_bytes();
        [
            0x58, 0x39, 0x53, 0x58, 0x00, 0x00, 0x00, 0x00, b[0], b[1], b[2], b[3], b[4], b[5],
            b[6], b[7],
        ]
    }

    /// Packs `(physical_ms, logical)` into a single monotonic 96-bit-effective `u128`.
    #[inline]
    pub const fn hlc_timestamp(&self) -> u128 {
        ((self.physical_ms as u128) << 32) | (self.logical as u128)
    }

    /// Advances the local HLC for a new mutation at `now_ms` and returns the stamped clock.
    pub fn tick(&mut self, now_ms: u64) -> Self {
        if now_ms > self.physical_ms {
            self.physical_ms = now_ms;
            self.logical = 0;
        } else {
            self.logical = self.logical.saturating_add(1);
        }
        *self
    }

    /// Incorporates a remote clock observed during CRDT merge so future local
    /// mutations are guaranteed to sort strictly after `remote`.
    pub fn observe(&mut self, remote: &Self, now_ms: u64) {
        let max_phys = now_ms.max(self.physical_ms).max(remote.physical_ms);
        if max_phys == self.physical_ms && max_phys == remote.physical_ms {
            self.logical = self.logical.max(remote.logical).saturating_add(1);
        } else if max_phys == self.physical_ms {
            self.logical = self.logical.saturating_add(1);
        } else if max_phys == remote.physical_ms {
            self.physical_ms = max_phys;
            self.logical = remote.logical.saturating_add(1);
        } else {
            self.physical_ms = max_phys;
            self.logical = 0;
        }
    }
}

impl Ord for LwwSyncClock {
    fn cmp(&self, other: &Self) -> Ordering {
        self.hlc_timestamp()
            .cmp(&other.hlc_timestamp())
            .then_with(|| self.device_id.cmp(&other.device_id))
    }
}

impl PartialOrd for LwwSyncClock {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Kind of browser state stored inside [`X9SyncVault`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SyncRecordKind {
    Bookmark = 1,
    OpenTab = 2,
    Passkey = 3,
}

impl SyncRecordKind {
    fn from_u8(v: u8) -> Result<Self, SyncVaultError> {
        match v {
            1 => Ok(Self::Bookmark),
            2 => Ok(Self::OpenTab),
            3 => Ok(Self::Passkey),
            other => Err(SyncVaultError::InvalidRecordKind(other)),
        }
    }
}

/// Typed plaintext payload for live (non-tombstone) [`SyncRecord`] entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncPayload {
    Bookmark {
        url: String,
        title: String,
        folder: String,
        tags: Vec<String>,
    },
    OpenTab {
        url: String,
        title: String,
        pinned: bool,
        group: Option<String>,
        scroll_y: u32,
    },
    Passkey {
        rp_id: String,
        credential_id: Vec<u8>,
        user_handle: Vec<u8>,
        user_name: String,
        sign_count: u32,
    },
}

/// Single LWW CRDT record representing either a live item or a deletion tombstone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncRecord {
    pub record_id: String,
    pub kind: SyncRecordKind,
    pub clock: LwwSyncClock,
    pub deleted: bool,
    pub payload: Option<SyncPayload>,
}

impl SyncRecord {
    #[inline]
    pub const fn is_tombstone(&self) -> bool {
        self.deleted
    }

    #[inline]
    pub const fn hlc_timestamp(&self) -> u128 {
        self.clock.hlc_timestamp()
    }
}

/// Outcome summary returned when merging remote records or an `SXSV` delta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MergeReport {
    pub records_received: usize,
    pub inserted: usize,
    pub updated: usize,
    pub tombstoned: usize,
    pub ignored_stale: usize,
}

/// Errors returned during `SXSV` v1 serialization, verification, or decryption.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncVaultError {
    TruncatedPacket,
    InvalidMagic,
    UnsupportedVersion(u8),
    PacketTooLarge,
    TooManyRecords,
    Fnv1aChecksumMismatch,
    Sha256IntegrityMismatch,
    MalformedRecord,
    InvalidRecordKind(u8),
    InvalidUtf8,
    TombstoneWithPayload,
    LiveRecordMissingPayload,
}

/// End-to-end encrypted X9 Bookmark, Open-Tab & Passkey Sync Vault.
#[derive(Clone, Debug)]
pub struct X9SyncVault {
    device_id: [u8; 16],
    vault_key: [u8; 32],
    clock: LwwSyncClock,
    delta_seq: u64,
    records: BTreeMap<String, SyncRecord>,
}

impl X9SyncVault {
    /// Creates a new sync vault bound to `device_id` and shared E2EE `vault_key`.
    pub fn new(device_id: [u8; 16], vault_key: [u8; 32], initial_ms: u64) -> Self {
        Self {
            device_id,
            vault_key,
            clock: LwwSyncClock::new(initial_ms, 0, device_id),
            delta_seq: 0,
            records: BTreeMap::new(),
        }
    }

    #[inline]
    pub const fn device_id(&self) -> [u8; 16] {
        self.device_id
    }

    #[inline]
    pub const fn clock(&self) -> LwwSyncClock {
        self.clock
    }

    /// Inserts or updates a synced bookmark with a strictly advancing HLC.
    pub fn upsert_bookmark(
        &mut self,
        record_id: &str,
        url: &str,
        title: &str,
        folder: &str,
        tags: Vec<String>,
        now_ms: u64,
    ) -> SyncRecord {
        let clock = self.clock.tick(now_ms);
        let rec = SyncRecord {
            record_id: record_id.to_string(),
            kind: SyncRecordKind::Bookmark,
            clock,
            deleted: false,
            payload: Some(SyncPayload::Bookmark {
                url: url.to_string(),
                title: title.to_string(),
                folder: folder.to_string(),
                tags,
            }),
        };
        self.records.insert(rec.record_id.clone(), rec.clone());
        rec
    }

    /// Inserts or updates a synced open tab with a strictly advancing HLC.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_open_tab(
        &mut self,
        record_id: &str,
        url: &str,
        title: &str,
        pinned: bool,
        group: Option<String>,
        scroll_y: u32,
        now_ms: u64,
    ) -> SyncRecord {
        let clock = self.clock.tick(now_ms);
        let rec = SyncRecord {
            record_id: record_id.to_string(),
            kind: SyncRecordKind::OpenTab,
            clock,
            deleted: false,
            payload: Some(SyncPayload::OpenTab {
                url: url.to_string(),
                title: title.to_string(),
                pinned,
                group,
                scroll_y,
            }),
        };
        self.records.insert(rec.record_id.clone(), rec.clone());
        rec
    }

    /// Inserts or updates a synced WebAuthn passkey with a strictly advancing HLC.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_passkey(
        &mut self,
        record_id: &str,
        rp_id: &str,
        credential_id: Vec<u8>,
        user_handle: Vec<u8>,
        user_name: &str,
        sign_count: u32,
        now_ms: u64,
    ) -> SyncRecord {
        let clock = self.clock.tick(now_ms);
        let rec = SyncRecord {
            record_id: record_id.to_string(),
            kind: SyncRecordKind::Passkey,
            clock,
            deleted: false,
            payload: Some(SyncPayload::Passkey {
                rp_id: rp_id.to_string(),
                credential_id,
                user_handle,
                user_name: user_name.to_string(),
                sign_count,
            }),
        };
        self.records.insert(rec.record_id.clone(), rec.clone());
        rec
    }

    /// Marks `record_id` deleted by writing an LWW tombstone with a newer HLC.
    pub fn delete_record(&mut self, record_id: &str, now_ms: u64) -> Option<SyncRecord> {
        let kind = self.records.get(record_id)?.kind;
        let clock = self.clock.tick(now_ms);
        let tombstone = SyncRecord {
            record_id: record_id.to_string(),
            kind,
            clock,
            deleted: true,
            payload: None,
        };
        self.records
            .insert(tombstone.record_id.clone(), tombstone.clone());
        Some(tombstone)
    }

    /// Looks up a record by ID, including tombstones.
    pub fn get(&self, record_id: &str) -> Option<&SyncRecord> {
        self.records.get(record_id)
    }

    /// Looks up a live (non-deleted) record by ID.
    pub fn get_live(&self, record_id: &str) -> Option<&SyncRecord> {
        self.records.get(record_id).filter(|r| !r.deleted)
    }

    /// Returns all live (non-deleted) records in canonical `record_id` order.
    pub fn live_records(&self) -> Vec<&SyncRecord> {
        self.records.values().filter(|r| !r.deleted).collect()
    }

    /// Returns all live records matching `kind`.
    pub fn live_records_by_kind(&self, kind: SyncRecordKind) -> Vec<&SyncRecord> {
        self.records
            .values()
            .filter(|r| !r.deleted && r.kind == kind)
            .collect()
    }

    pub fn tombstone_count(&self) -> usize {
        self.records.values().filter(|r| r.deleted).count()
    }

    pub fn total_record_count(&self) -> usize {
        self.records.len()
    }

    /// Merges a single incoming CRDT record using Last-Write-Wins by
    /// `(hlc_timestamp, device_id)`. Returns `true` if `incoming` won.
    pub fn merge_record(&mut self, incoming: SyncRecord, now_ms: u64) -> bool {
        self.clock.observe(&incoming.clock, now_ms);
        match self.records.get(&incoming.record_id) {
            None => {
                self.records.insert(incoming.record_id.clone(), incoming);
                true
            }
            Some(existing) => {
                if incoming.clock > existing.clock {
                    self.records.insert(incoming.record_id.clone(), incoming);
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Merges a batch of incoming CRDT records and returns a structured [`MergeReport`].
    pub fn merge_records(&mut self, incoming: Vec<SyncRecord>, now_ms: u64) -> MergeReport {
        let mut report = MergeReport {
            records_received: incoming.len(),
            ..MergeReport::default()
        };
        for rec in incoming {
            let existed = self.records.contains_key(&rec.record_id);
            let is_tombstone = rec.deleted;
            if self.merge_record(rec, now_ms) {
                if is_tombstone {
                    report.tombstoned += 1;
                } else if existed {
                    report.updated += 1;
                } else {
                    report.inserted += 1;
                }
            } else {
                report.ignored_stale += 1;
            }
        }
        report
    }

    /// Collects all records (including tombstones) with `physical_ms >= since_physical_ms`.
    pub fn export_delta_records(&self, since_physical_ms: u64) -> Vec<SyncRecord> {
        self.records
            .values()
            .filter(|r| r.clock.physical_ms >= since_physical_ms)
            .cloned()
            .collect()
    }

    /// Serializes and end-to-end encrypts a compact `SXSV` v1 binary delta packet
    /// carrying all records modified at or after `since_physical_ms`.
    pub fn encode_delta_sxsv(&mut self, since_physical_ms: u64) -> Result<Vec<u8>, SyncVaultError> {
        let delta = self.export_delta_records(since_physical_ms);
        if delta.len() > MAX_SXSV_RECORDS {
            return Err(SyncVaultError::TooManyRecords);
        }

        let has_tombstones = delta.iter().any(|r| r.deleted);
        let mut plaintext = Vec::new();
        for rec in &delta {
            encode_record(rec, &mut plaintext)?;
        }

        let seq = self.delta_seq;
        self.delta_seq = self.delta_seq.wrapping_add(1);
        let nonce = derive_nonce(&self.device_id, seq, self.clock.physical_ms, self.clock.logical);

        let mut ciphertext = plaintext;
        apply_sha256_ctr_keystream(&self.vault_key, &nonce, &mut ciphertext);

        let total_len = SXSV_HEADER_BYTES
            .checked_add(ciphertext.len())
            .and_then(|n| n.checked_add(SXSV_TRAILER_BYTES))
            .ok_or(SyncVaultError::PacketTooLarge)?;
        if total_len > MAX_SXSV_PACKET_BYTES {
            return Err(SyncVaultError::PacketTooLarge);
        }

        let mut flags = SXSV_FLAG_ENCRYPTED;
        if has_tombstones {
            flags |= SXSV_FLAG_HAS_TOMBSTONES;
        }

        let mut packet = Vec::with_capacity(total_len);
        packet.extend_from_slice(&SXSV_MAGIC);
        packet.push(SXSV_VERSION_V1);
        packet.push(flags);
        packet.extend_from_slice(&0u16.to_le_bytes());
        packet.extend_from_slice(&self.device_id);
        packet.extend_from_slice(&since_physical_ms.to_le_bytes());
        packet.extend_from_slice(&nonce);
        packet.extend_from_slice(&(delta.len() as u32).to_le_bytes());
        packet.extend_from_slice(&(ciphertext.len() as u32).to_le_bytes());
        packet.extend_from_slice(&ciphertext);

        let fnv = compute_fnv1a64(&packet);
        let mac = compute_keyed_sha256_mac(&self.vault_key, &packet);
        packet.extend_from_slice(&fnv.to_le_bytes());
        packet.extend_from_slice(&mac);

        Ok(packet)
    }

    /// Verifies and decrypts an `SXSV` v1 binary delta packet using this vault's E2EE key.
    pub fn decode_delta_sxsv(&self, packet: &[u8]) -> Result<Vec<SyncRecord>, SyncVaultError> {
        if packet.len() > MAX_SXSV_PACKET_BYTES {
            return Err(SyncVaultError::PacketTooLarge);
        }
        if packet.len() < SXSV_HEADER_BYTES + SXSV_TRAILER_BYTES {
            return Err(SyncVaultError::TruncatedPacket);
        }
        if packet[0..4] != SXSV_MAGIC {
            return Err(SyncVaultError::InvalidMagic);
        }
        if packet[4] != SXSV_VERSION_V1 {
            return Err(SyncVaultError::UnsupportedVersion(packet[4]));
        }

        let flags = packet[5];
        let mut nonce = [0u8; 16];
        nonce.copy_from_slice(&packet[32..48]);
        let record_count = u32::from_le_bytes([packet[48], packet[49], packet[50], packet[51]]) as usize;
        let cipher_len = u32::from_le_bytes([packet[52], packet[53], packet[54], packet[55]]) as usize;

        if record_count > MAX_SXSV_RECORDS {
            return Err(SyncVaultError::TooManyRecords);
        }
        let body_end = SXSV_HEADER_BYTES
            .checked_add(cipher_len)
            .ok_or(SyncVaultError::TruncatedPacket)?;
        if body_end + SXSV_TRAILER_BYTES != packet.len() {
            return Err(SyncVaultError::TruncatedPacket);
        }

        let authenticated_slice = &packet[..body_end];
        let expected_fnv = u64::from_le_bytes([
            packet[body_end],
            packet[body_end + 1],
            packet[body_end + 2],
            packet[body_end + 3],
            packet[body_end + 4],
            packet[body_end + 5],
            packet[body_end + 6],
            packet[body_end + 7],
        ]);
        let actual_fnv = compute_fnv1a64(authenticated_slice);
        if actual_fnv != expected_fnv {
            return Err(SyncVaultError::Fnv1aChecksumMismatch);
        }

        let expected_mac = &packet[body_end + 8..body_end + 40];
        let actual_mac = compute_keyed_sha256_mac(&self.vault_key, authenticated_slice);
        if !ct_eq_32(&actual_mac, expected_mac) {
            return Err(SyncVaultError::Sha256IntegrityMismatch);
        }

        let mut payload = packet[SXSV_HEADER_BYTES..body_end].to_vec();
        if (flags & SXSV_FLAG_ENCRYPTED) != 0 {
            apply_sha256_ctr_keystream(&self.vault_key, &nonce, &mut payload);
        }

        let mut cursor = 0usize;
        let mut records = Vec::with_capacity(record_count);
        for _ in 0..record_count {
            records.push(decode_record(&payload, &mut cursor)?);
        }
        if cursor != payload.len() {
            return Err(SyncVaultError::MalformedRecord);
        }
        Ok(records)
    }

    /// Decodes, authenticates, decrypts, and merges an incoming `SXSV` v1 delta packet.
    pub fn apply_delta_sxsv(
        &mut self,
        packet: &[u8],
        now_ms: u64,
    ) -> Result<MergeReport, SyncVaultError> {
        let records = self.decode_delta_sxsv(packet)?;
        Ok(self.merge_records(records, now_ms))
    }

    /// Computes a deterministic SHA-256 digest of the entire canonical vault state
    /// (live records + tombstones) for verifying multi-device CRDT convergence.
    pub fn state_digest(&self) -> [u8; 32] {
        let mut hasher = Sha256Hasher::new();
        hasher.update(b"SXSV-STATE-V1");
        let mut buf = Vec::new();
        for rec in self.records.values() {
            buf.clear();
            let _ = encode_record(rec, &mut buf);
            hasher.update(&(buf.len() as u32).to_le_bytes());
            hasher.update(&buf);
        }
        hasher.finish()
    }
}

// --- E2EE Stream Cipher & Integrity Helpers (`#![no_std]` pure-Rust) ---

fn derive_nonce(device_id: &[u8; 16], seq: u64, physical_ms: u64, logical: u32) -> [u8; 16] {
    let mut h = Sha256Hasher::new();
    h.update(b"SXSV-V1-NONCE");
    h.update(device_id);
    h.update(&seq.to_le_bytes());
    h.update(&physical_ms.to_le_bytes());
    h.update(&logical.to_le_bytes());
    let digest = h.finish();
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&digest[..16]);
    nonce
}

fn apply_sha256_ctr_keystream(vault_key: &[u8; 32], nonce: &[u8; 16], data: &mut [u8]) {
    let mut counter = 0u32;
    let mut offset = 0usize;
    while offset < data.len() {
        let mut h = Sha256Hasher::new();
        h.update(b"SXSV-V1-ENC");
        h.update(vault_key);
        h.update(nonce);
        h.update(&counter.to_le_bytes());
        let block = h.finish();
        let take = (data.len() - offset).min(block.len());
        for i in 0..take {
            data[offset + i] ^= block[i];
        }
        offset += take;
        counter = counter.wrapping_add(1);
    }
}

fn compute_fnv1a64(data: &[u8]) -> u64 {
    let mut hasher = Fnv1a64Hasher::new();
    hasher.update(data);
    hasher.finish()
}

/// Computes RFC 2104 HMAC-SHA256 using an authentication subkey derived from `vault_key`.
fn compute_keyed_sha256_mac(vault_key: &[u8; 32], data: &[u8]) -> [u8; 32] {
    let mut kdf = Sha256Hasher::new();
    kdf.update(b"SXSV-V1-AUTH-KEY");
    kdf.update(vault_key);
    let auth_key = kdf.finish();

    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..32 {
        ipad[i] ^= auth_key[i];
        opad[i] ^= auth_key[i];
    }

    let mut inner = Sha256Hasher::new();
    inner.update(&ipad);
    inner.update(b"SXSV-V1-MAC");
    inner.update(data);
    let inner_hash = inner.finish();

    let mut outer = Sha256Hasher::new();
    outer.update(&opad);
    outer.update(&inner_hash);
    outer.finish()
}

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

// --- Compact Binary Record Codec ---

fn write_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), SyncVaultError> {
    let len = u32::try_from(bytes.len()).map_err(|_| SyncVaultError::PacketTooLarge)?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn write_str(out: &mut Vec<u8>, s: &str) -> Result<(), SyncVaultError> {
    write_bytes(out, s.as_bytes())
}

fn read_u8(buf: &[u8], cursor: &mut usize) -> Result<u8, SyncVaultError> {
    let b = *buf.get(*cursor).ok_or(SyncVaultError::MalformedRecord)?;
    *cursor += 1;
    Ok(b)
}

fn read_u32(buf: &[u8], cursor: &mut usize) -> Result<u32, SyncVaultError> {
    let end = cursor.checked_add(4).ok_or(SyncVaultError::MalformedRecord)?;
    let slice = buf.get(*cursor..end).ok_or(SyncVaultError::MalformedRecord)?;
    *cursor = end;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(buf: &[u8], cursor: &mut usize) -> Result<u64, SyncVaultError> {
    let end = cursor.checked_add(8).ok_or(SyncVaultError::MalformedRecord)?;
    let slice = buf.get(*cursor..end).ok_or(SyncVaultError::MalformedRecord)?;
    *cursor = end;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn read_bytes<'a>(buf: &'a [u8], cursor: &mut usize) -> Result<&'a [u8], SyncVaultError> {
    let len = read_u32(buf, cursor)? as usize;
    let end = cursor.checked_add(len).ok_or(SyncVaultError::MalformedRecord)?;
    let slice = buf.get(*cursor..end).ok_or(SyncVaultError::MalformedRecord)?;
    *cursor = end;
    Ok(slice)
}

fn read_str(buf: &[u8], cursor: &mut usize) -> Result<String, SyncVaultError> {
    let raw = read_bytes(buf, cursor)?;
    core::str::from_utf8(raw)
        .map(String::from)
        .map_err(|_| SyncVaultError::InvalidUtf8)
}

fn encode_record(rec: &SyncRecord, out: &mut Vec<u8>) -> Result<(), SyncVaultError> {
    write_str(out, &rec.record_id)?;
    out.push(rec.kind as u8);
    out.push(u8::from(rec.deleted));
    out.extend_from_slice(&rec.clock.physical_ms.to_le_bytes());
    out.extend_from_slice(&rec.clock.logical.to_le_bytes());
    out.extend_from_slice(&rec.clock.device_id);

    if rec.deleted {
        if rec.payload.is_some() {
            return Err(SyncVaultError::TombstoneWithPayload);
        }
        return Ok(());
    }

    let Some(ref payload) = rec.payload else {
        return Err(SyncVaultError::LiveRecordMissingPayload);
    };

    match (rec.kind, payload) {
        (
            SyncRecordKind::Bookmark,
            SyncPayload::Bookmark {
                url,
                title,
                folder,
                tags,
            },
        ) => {
            write_str(out, url)?;
            write_str(out, title)?;
            write_str(out, folder)?;
            let count = u32::try_from(tags.len()).map_err(|_| SyncVaultError::PacketTooLarge)?;
            out.extend_from_slice(&count.to_le_bytes());
            for tag in tags {
                write_str(out, tag)?;
            }
        }
        (
            SyncRecordKind::OpenTab,
            SyncPayload::OpenTab {
                url,
                title,
                pinned,
                group,
                scroll_y,
            },
        ) => {
            write_str(out, url)?;
            write_str(out, title)?;
            out.push(u8::from(*pinned));
            match group {
                Some(g) => {
                    out.push(1);
                    write_str(out, g)?;
                }
                None => out.push(0),
            }
            out.extend_from_slice(&scroll_y.to_le_bytes());
        }
        (
            SyncRecordKind::Passkey,
            SyncPayload::Passkey {
                rp_id,
                credential_id,
                user_handle,
                user_name,
                sign_count,
            },
        ) => {
            write_str(out, rp_id)?;
            write_bytes(out, credential_id)?;
            write_bytes(out, user_handle)?;
            write_str(out, user_name)?;
            out.extend_from_slice(&sign_count.to_le_bytes());
        }
        _ => return Err(SyncVaultError::MalformedRecord),
    }
    Ok(())
}

fn decode_record(buf: &[u8], cursor: &mut usize) -> Result<SyncRecord, SyncVaultError> {
    let record_id = read_str(buf, cursor)?;
    let kind = SyncRecordKind::from_u8(read_u8(buf, cursor)?)?;
    let deleted = match read_u8(buf, cursor)? {
        0 => false,
        1 => true,
        _ => return Err(SyncVaultError::MalformedRecord),
    };
    let physical_ms = read_u64(buf, cursor)?;
    let logical = read_u32(buf, cursor)?;
    let dev_end = cursor.checked_add(16).ok_or(SyncVaultError::MalformedRecord)?;
    let dev_slice = buf
        .get(*cursor..dev_end)
        .ok_or(SyncVaultError::MalformedRecord)?;
    *cursor = dev_end;
    let mut device_id = [0u8; 16];
    device_id.copy_from_slice(dev_slice);
    let clock = LwwSyncClock::new(physical_ms, logical, device_id);

    if deleted {
        return Ok(SyncRecord {
            record_id,
            kind,
            clock,
            deleted: true,
            payload: None,
        });
    }

    let payload = match kind {
        SyncRecordKind::Bookmark => {
            let url = read_str(buf, cursor)?;
            let title = read_str(buf, cursor)?;
            let folder = read_str(buf, cursor)?;
            let tag_count = read_u32(buf, cursor)? as usize;
            if tag_count > 256 {
                return Err(SyncVaultError::MalformedRecord);
            }
            let mut tags = Vec::with_capacity(tag_count);
            for _ in 0..tag_count {
                tags.push(read_str(buf, cursor)?);
            }
            SyncPayload::Bookmark {
                url,
                title,
                folder,
                tags,
            }
        }
        SyncRecordKind::OpenTab => {
            let url = read_str(buf, cursor)?;
            let title = read_str(buf, cursor)?;
            let pinned = match read_u8(buf, cursor)? {
                0 => false,
                1 => true,
                _ => return Err(SyncVaultError::MalformedRecord),
            };
            let group = match read_u8(buf, cursor)? {
                0 => None,
                1 => Some(read_str(buf, cursor)?),
                _ => return Err(SyncVaultError::MalformedRecord),
            };
            let scroll_y = read_u32(buf, cursor)?;
            SyncPayload::OpenTab {
                url,
                title,
                pinned,
                group,
                scroll_y,
            }
        }
        SyncRecordKind::Passkey => {
            let rp_id = read_str(buf, cursor)?;
            let credential_id = read_bytes(buf, cursor)?.to_vec();
            let user_handle = read_bytes(buf, cursor)?.to_vec();
            let user_name = read_str(buf, cursor)?;
            let sign_count = read_u32(buf, cursor)?;
            SyncPayload::Passkey {
                rp_id,
                credential_id,
                user_handle,
                user_name,
                sign_count,
            }
        }
    };

    Ok(SyncRecord {
        record_id,
        kind,
        clock,
        deleted: false,
        payload: Some(payload),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const SHARED_VAULT_KEY: [u8; 32] = [0xA5; 32];

    #[test]
    fn lww_crdt_three_device_commutative_convergence() {
        let dev_desktop = LwwSyncClock::device_id_from_u64(1);
        let dev_laptop = LwwSyncClock::device_id_from_u64(2);
        let dev_workstation = LwwSyncClock::device_id_from_u64(3);

        let mut desktop = X9SyncVault::new(dev_desktop, SHARED_VAULT_KEY, 1_000);
        let mut laptop = X9SyncVault::new(dev_laptop, SHARED_VAULT_KEY, 1_000);
        let mut workstation = X9SyncVault::new(dev_workstation, SHARED_VAULT_KEY, 1_000);

        // Concurrent edits on the exact same physical_ms (2_000) to exercise device_id tie-break!
        desktop.upsert_bookmark(
            "bm:sexos",
            "https://sexos.dev/desktop",
            "SexOS Desktop",
            "Dev",
            vec!["os".to_string()],
            2_000,
        );
        laptop.upsert_bookmark(
            "bm:sexos",
            "https://sexos.dev/laptop",
            "SexOS Laptop",
            "Dev",
            vec!["os".to_string(), "mobile".to_string()],
            2_000,
        );
        workstation.upsert_bookmark(
            "bm:sexos",
            "https://sexos.dev/workstation",
            "SexOS Workstation",
            "Dev",
            vec!["os".to_string(), "gpu".to_string()],
            2_000,
        );

        // Disjoint open tab and passkey records across devices.
        desktop.upsert_open_tab(
            "tab:gh-42",
            "https://github.com/sexos/kaleidoscope/pull/42",
            "PR #42",
            true,
            Some("Work".to_string()),
            480,
            2_100,
        );
        laptop.upsert_passkey(
            "pk:github",
            "github.com",
            vec![0xDE, 0xAD, 0xBE, 0xEF],
            vec![0x01, 0x02, 0x03],
            "xirtus",
            7,
            2_200,
        );
        workstation.upsert_open_tab(
            "tab:wiki",
            "https://en.wikipedia.org/wiki/Operating_system",
            "Operating system",
            false,
            None,
            120,
            2_300,
        );

        // Export encrypted SXSV v1 deltas from all 3 devices.
        let pkt_d = desktop.encode_delta_sxsv(0).unwrap();
        let pkt_l = laptop.encode_delta_sxsv(0).unwrap();
        let pkt_w = workstation.encode_delta_sxsv(0).unwrap();

        // Merge in DIFFERENT orders on each device:
        // Desktop receives (L, W), Laptop receives (W, D), Workstation receives (D, L).
        desktop.apply_delta_sxsv(&pkt_l, 3_000).unwrap();
        desktop.apply_delta_sxsv(&pkt_w, 3_001).unwrap();

        laptop.apply_delta_sxsv(&pkt_w, 3_000).unwrap();
        laptop.apply_delta_sxsv(&pkt_d, 3_001).unwrap();

        workstation.apply_delta_sxsv(&pkt_d, 3_000).unwrap();
        workstation.apply_delta_sxsv(&pkt_l, 3_001).unwrap();

        // All 3 devices MUST converge to the exact same state digest and winning values.
        assert_eq!(desktop.state_digest(), laptop.state_digest());
        assert_eq!(laptop.state_digest(), workstation.state_digest());
        assert_eq!(desktop.live_records().len(), 4);

        // Highest device_id (workstation = 3) must win the exact-timestamp tie on bm:sexos.
        let winner = desktop.get_live("bm:sexos").unwrap();
        assert_eq!(winner.clock.device_id, dev_workstation);
        assert!(matches!(
            winner.payload,
            Some(SyncPayload::Bookmark { ref title, .. }) if title == "SexOS Workstation"
        ));
    }

    #[test]
    fn tombstone_deletion_propagates_and_blocks_stale_resurrection() {
        let dev_a = LwwSyncClock::device_id_from_u64(10);
        let dev_b = LwwSyncClock::device_id_from_u64(20);

        let mut desktop = X9SyncVault::new(dev_a, SHARED_VAULT_KEY, 1_000);
        let mut laptop = X9SyncVault::new(dev_b, SHARED_VAULT_KEY, 1_000);

        desktop.upsert_bookmark(
            "bm:temp",
            "https://example.org/temp",
            "Temp",
            "Inbox",
            Vec::new(),
            1_500,
        );
        let init_pkt = desktop.encode_delta_sxsv(0).unwrap();
        laptop.apply_delta_sxsv(&init_pkt, 1_600).unwrap();
        assert!(laptop.get_live("bm:temp").is_some());

        // Laptop deletes the bookmark at t = 2_000 -> tombstone.
        let tomb = laptop.delete_record("bm:temp", 2_000).unwrap();
        assert!(tomb.is_tombstone());
        assert!(laptop.get_live("bm:temp").is_none());
        assert_eq!(laptop.tombstone_count(), 1);

        // Propagate tombstone over SXSV v1 to desktop.
        let del_pkt = laptop.encode_delta_sxsv(1_900).unwrap();
        assert_ne!(del_pkt[5] & SXSV_FLAG_HAS_TOMBSTONES, 0);
        let report = desktop.apply_delta_sxsv(&del_pkt, 2_100).unwrap();
        assert_eq!(report.tombstoned, 1);
        assert!(desktop.get_live("bm:temp").is_none());
        assert!(desktop.get("bm:temp").unwrap().is_tombstone());

        // Replaying the older creation packet MUST NOT resurrect the deleted record.
        let replay = desktop.apply_delta_sxsv(&init_pkt, 2_200).unwrap();
        assert_eq!(replay.ignored_stale, 1);
        assert!(desktop.get_live("bm:temp").is_none());
    }

    #[test]
    fn sxsv_v1_binary_round_trip_encrypts_payload_and_rejects_tampering() {
        let dev_a = LwwSyncClock::device_id_from_u64(100);
        let dev_b = LwwSyncClock::device_id_from_u64(200);
        let wrong_key = [0x5Au8; 32];

        let mut sender = X9SyncVault::new(dev_a, SHARED_VAULT_KEY, 5_000);
        let receiver = X9SyncVault::new(dev_b, SHARED_VAULT_KEY, 5_000);
        let attacker = X9SyncVault::new(dev_b, wrong_key, 5_000);

        sender.upsert_passkey(
            "pk:secret-bank",
            "vault.sexos.internal",
            b"super-secret-cred-id".to_vec(),
            b"user-handle-42".to_vec(),
            "alice@sexos",
            12,
            5_100,
        );

        let pkt = sender.encode_delta_sxsv(0).unwrap();
        assert_eq!(&pkt[..4], &SXSV_MAGIC);
        assert_eq!(pkt[4], SXSV_VERSION_V1);

        // Confidentiality check: plaintext secrets must not appear in wire ciphertext.
        assert!(!pkt
            .windows(b"super-secret-cred-id".len())
            .any(|w| w == b"super-secret-cred-id"));
        assert!(!pkt
            .windows(b"vault.sexos.internal".len())
            .any(|w| w == b"vault.sexos.internal"));

        // Valid peer decodes exact record.
        let decoded = receiver.decode_delta_sxsv(&pkt).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].record_id, "pk:secret-bank");

        // Wrong vault key fails SHA-256 keyed integrity check.
        assert_eq!(
            attacker.decode_delta_sxsv(&pkt),
            Err(SyncVaultError::Sha256IntegrityMismatch)
        );

        // Tampering with a ciphertext byte is caught by FNV-1a checksum.
        let mut tampered_body = pkt.clone();
        tampered_body[SXSV_HEADER_BYTES + 2] ^= 0x01;
        assert_eq!(
            receiver.decode_delta_sxsv(&tampered_body),
            Err(SyncVaultError::Fnv1aChecksumMismatch)
        );

        // Tampering with the SHA-256 MAC directly is caught by Sha256IntegrityMismatch.
        let mut tampered_mac = pkt.clone();
        let last = tampered_mac.len() - 1;
        tampered_mac[last] ^= 0x80;
        assert_eq!(
            receiver.decode_delta_sxsv(&tampered_mac),
            Err(SyncVaultError::Sha256IntegrityMismatch)
        );

        // Bad magic, bad version, and truncation are cleanly rejected.
        let mut bad_magic = pkt.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            receiver.decode_delta_sxsv(&bad_magic),
            Err(SyncVaultError::InvalidMagic)
        );

        let mut bad_ver = pkt.clone();
        bad_ver[4] = 99;
        assert_eq!(
            receiver.decode_delta_sxsv(&bad_ver),
            Err(SyncVaultError::UnsupportedVersion(99))
        );

        assert_eq!(
            receiver.decode_delta_sxsv(&pkt[..20]),
            Err(SyncVaultError::TruncatedPacket)
        );
    }
}
