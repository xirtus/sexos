// SPDX-License-Identifier: GPL-3.0-only
//! Live `SexFiles` Origin-Quota Encrypted Web Storage Store.
//!
//! Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency
//! encrypted backing store for browser web storage buckets:
//! - [`StorageBucketKind::IndexedDb`] — IndexedDB structured stores & blobs
//! - [`StorageBucketKind::HttpCache`] — HTTP disk cache (lowest retention priority)
//! - [`StorageBucketKind::CacheStorage`] — Service Worker Cache API entries
//! - [`StorageBucketKind::Opfs`] — Origin Private File System (OPFS) files
//!
//! ## Security & Isolation Properties
//! 1. **Per-Origin Derived Keys**: Every origin derives independent 256-bit
//!    ChaCha20 encryption and HMAC-SHA256 authentication subkeys from the vault
//!    master key, canonical origin string, per-origin epoch, and per-epoch salt.
//! 2. **Encrypt-then-MAC AEAD**: Every stored blob is encrypted with RFC 8439
//!    ChaCha20 and authenticated with a 128-bit HMAC-SHA256-128 tag binding
//!    `(origin, bucket_kind, key, key_epoch, nonce, ciphertext)` verified in
//!    constant time before decryption.
//! 3. **Per-Origin Quota & Global Disk-Pressure LRU Eviction**: Enforces strict
//!    per-origin byte ceilings ([`WebStorageError::QuotaExceededError`]) and
//!    global disk-pressure LRU eviction that evicts [`StorageBucketKind::HttpCache`]
//!    before [`StorageBucketKind::CacheStorage`] and **never** silently evicts
//!    origins granted `PersistentStorage`.
//! 4. **Instant Cryptographic `clear_site_data(origin)`**: Zeroizes and rotates
//!    the origin's derived encryption/authentication keys (bumping `key_epoch`)
//!    and purges + zeroizes all stored records for that origin so deleted
//!    browsing data is cryptographically unrecoverable.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::hint::black_box;
use core::sync::atomic::{compiler_fence, Ordering};

/// 256-bit key length in bytes.
pub const KEY_LEN: usize = 32;
/// 96-bit ChaCha20 nonce length in bytes (RFC 8439).
pub const NONCE_LEN: usize = 12;
/// 128-bit truncated HMAC-SHA256 authentication tag length in bytes.
pub const TAG_LEN: usize = 16;
/// 128-bit per-epoch origin KDF salt length in bytes.
pub const SALT_LEN: usize = 16;
/// Fixed per-record cryptographic metadata overhead counted toward quotas.
pub const RECORD_OVERHEAD_BYTES: u64 = (NONCE_LEN + TAG_LEN) as u64;

/// Default per-origin storage quota (50 MiB).
pub const DEFAULT_ORIGIN_QUOTA_BYTES: u64 = 50 * 1024 * 1024;
/// Default global vault storage capacity (512 MiB).
pub const DEFAULT_GLOBAL_CAPACITY_BYTES: u64 = 512 * 1024 * 1024;

const KDF_ENC_DOMAIN: &[u8] = b"sexfiles.webstorage.v1.enc";
const KDF_MAC_DOMAIN: &[u8] = b"sexfiles.webstorage.v1.mac";
const KDF_SALT_DOMAIN: &[u8] = b"sexfiles.webstorage.v1.salt";
const AEAD_DOMAIN: &[u8] = b"sexfiles.webstorage.v1.aead";

/// Browser web storage bucket category backed by [`WebStorageVault`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum StorageBucketKind {
    /// IndexedDB object stores and blob backing.
    IndexedDb = 1,
    /// HTTP disk cache (lowest retention priority; evicted first under pressure).
    HttpCache = 2,
    /// Service Worker `CacheStorage` API entries (evicted after `HttpCache`).
    CacheStorage = 3,
    /// Origin Private File System (OPFS) backing files.
    Opfs = 4,
}

impl StorageBucketKind {
    /// Stable wire/AAD discriminant for this bucket kind.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Global disk-pressure eviction priority (lower values are evicted first).
    ///
    /// Order: `HttpCache` (0) -> `CacheStorage` (1) -> `IndexedDb` (2) -> `Opfs` (3).
    #[inline]
    pub const fn eviction_priority(self) -> u8 {
        match self {
            Self::HttpCache => 0,
            Self::CacheStorage => 1,
            Self::IndexedDb => 2,
            Self::Opfs => 3,
        }
    }
}

/// Per-origin quota, persistence, and key-epoch accounting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OriginQuota {
    /// Maximum encrypted storage bytes permitted for this origin.
    pub max_bytes: u64,
    /// Current encrypted storage bytes consumed by this origin across all buckets.
    pub used_bytes: u64,
    /// Whether this origin has been granted `PersistentStorage` (`navigator.storage.persist()`).
    /// Persistent origins are never silently evicted under global disk pressure.
    pub persistent_storage: bool,
    /// Current cryptographic key epoch for this origin (incremented on `clear_site_data`).
    pub key_epoch: u64,
}

impl OriginQuota {
    /// Remaining byte headroom before hitting `max_bytes`.
    #[inline]
    pub const fn remaining_bytes(&self) -> u64 {
        self.max_bytes.saturating_sub(self.used_bytes)
    }

    /// Usage ratio in permille (`0..=1000`), saturating at `1000`.
    #[inline]
    pub const fn usage_permille(&self) -> u32 {
        if self.max_bytes == 0 {
            return if self.used_bytes == 0 { 0 } else { 1000 };
        }
        let scaled = (self.used_bytes as u128)
            .saturating_mul(1000)
            / (self.max_bytes as u128);
        if scaled > 1000 {
            1000
        } else {
            scaled as u32
        }
    }
}

/// Encrypted blob record stored inside [`WebStorageVault`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncryptedBlobRecord {
    /// Canonical origin string (e.g. `"https://example.org"`).
    pub origin: String,
    /// Storage bucket within the origin.
    pub bucket: StorageBucketKind,
    /// Bucket-scoped storage key.
    pub key: String,
    /// Origin key epoch under which this record was sealed.
    pub key_epoch: u64,
    /// Unique 96-bit ChaCha20 nonce.
    pub nonce: [u8; NONCE_LEN],
    /// ChaCha20 ciphertext bytes (same length as plaintext).
    pub ciphertext: Vec<u8>,
    /// 128-bit HMAC-SHA256-128 Encrypt-then-MAC authentication tag.
    pub tag: [u8; TAG_LEN],
    /// Original plaintext byte length.
    pub plaintext_len: usize,
    /// Monotonic LRU access sequence number.
    pub last_accessed_seq: u64,
}

impl EncryptedBlobRecord {
    /// Total accounted storage bytes for quota and disk-pressure tracking.
    #[inline]
    pub fn accounted_bytes(&self) -> u64 {
        record_storage_bytes(self.ciphertext.len())
    }

    fn zeroize_and_clear(&mut self) {
        zeroize_slice(&mut self.ciphertext);
        self.ciphertext.clear();
        zeroize_slice(&mut self.tag);
        zeroize_slice(&mut self.nonce);
    }
}

/// Returns the accounted storage footprint in bytes for a plaintext of length `plaintext_len`.
#[inline]
pub const fn record_storage_bytes(plaintext_len: usize) -> u64 {
    (plaintext_len as u64).saturating_add(RECORD_OVERHEAD_BYTES)
}

/// Errors returned by [`WebStorageVault`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebStorageError {
    /// Origin string was empty.
    InvalidOrigin,
    /// Record key string was empty.
    InvalidKey,
    /// Per-origin storage quota would be exceeded (maps to DOM `QuotaExceededError`).
    QuotaExceededError {
        origin: String,
        requested_bytes: u64,
        available_bytes: u64,
    },
    /// Global vault capacity would be exceeded even after evicting all eligible
    /// non-persistent records.
    GlobalCapacityExceeded {
        requested_bytes: u64,
        available_bytes: u64,
    },
    /// Requested `(origin, bucket, key)` record does not exist.
    NotFound,
    /// HMAC-SHA256-128 AEAD tag verification failed (tampered ciphertext, tag,
    /// nonce, or cross-origin/cross-key mismatch).
    AuthenticationFailed,
    /// Record was sealed under a shredded/rotated origin key epoch.
    KeyEpochMismatch {
        record_epoch: u64,
        current_epoch: u64,
    },
}

/// Telemetry returned by disk-pressure LRU eviction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvictionReport {
    pub evicted_records: usize,
    pub evicted_bytes: u64,
    pub evicted_http_cache: usize,
    pub evicted_cache_storage: usize,
    pub evicted_indexed_db: usize,
    pub evicted_opfs: usize,
}

/// Telemetry returned by cryptographic [`WebStorageVault::clear_site_data`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClearSiteDataReport {
    pub purged_records: usize,
    pub freed_bytes: u64,
    pub previous_key_epoch: u64,
    pub new_key_epoch: u64,
}

/// Aggregate vault health and usage counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VaultStats {
    pub total_used_bytes: u64,
    pub global_capacity_bytes: u64,
    pub total_records: usize,
    pub total_origins: usize,
    pub total_evictions: u64,
    pub total_evicted_bytes: u64,
    pub total_clear_site_data_calls: u64,
    pub total_auth_failures: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct RecordKey {
    origin: String,
    bucket: StorageBucketKind,
    key: String,
}

struct OriginKeyState {
    salt: [u8; SALT_LEN],
    enc_key: [u8; KEY_LEN],
    mac_key: [u8; KEY_LEN],
}

impl OriginKeyState {
    fn derive(master_key: &[u8; KEY_LEN], origin: &str, epoch: u64, salt: [u8; SALT_LEN]) -> Self {
        let enc_key = derive_origin_subkey(master_key, KDF_ENC_DOMAIN, origin, epoch, &salt);
        let mac_key = derive_origin_subkey(master_key, KDF_MAC_DOMAIN, origin, epoch, &salt);
        Self {
            salt,
            enc_key,
            mac_key,
        }
    }

    fn zeroize(&mut self) {
        zeroize_slice(&mut self.salt);
        zeroize_slice(&mut self.enc_key);
        zeroize_slice(&mut self.mac_key);
    }
}

impl Drop for OriginKeyState {
    fn drop(&mut self) {
        self.zeroize();
    }
}

struct OriginState {
    quota: OriginQuota,
    keys: OriginKeyState,
}

/// Live `SexFiles` Origin-Quota Encrypted Web Storage Store.
pub struct WebStorageVault {
    master_key: [u8; KEY_LEN],
    global_capacity_bytes: u64,
    default_origin_quota_bytes: u64,
    total_used_bytes: u64,
    origins: BTreeMap<String, OriginState>,
    records: BTreeMap<RecordKey, EncryptedBlobRecord>,
    access_seq: u64,
    nonce_counter: u64,
    salt_counter: u64,
    total_evictions: u64,
    total_evicted_bytes: u64,
    total_clear_site_data_calls: u64,
    total_auth_failures: u64,
}

impl Drop for WebStorageVault {
    fn drop(&mut self) {
        zeroize_slice(&mut self.master_key);
        for record in self.records.values_mut() {
            record.zeroize_and_clear();
        }
    }
}

impl WebStorageVault {
    /// Creates a new vault with explicit global capacity and default per-origin quota.
    pub fn new(
        master_key: [u8; KEY_LEN],
        global_capacity_bytes: u64,
        default_origin_quota_bytes: u64,
    ) -> Self {
        Self {
            master_key,
            global_capacity_bytes,
            default_origin_quota_bytes,
            total_used_bytes: 0,
            origins: BTreeMap::new(),
            records: BTreeMap::new(),
            access_seq: 0,
            nonce_counter: 1,
            salt_counter: 1,
            total_evictions: 0,
            total_evicted_bytes: 0,
            total_clear_site_data_calls: 0,
            total_auth_failures: 0,
        }
    }

    /// Creates a new vault with [`DEFAULT_GLOBAL_CAPACITY_BYTES`] and
    /// [`DEFAULT_ORIGIN_QUOTA_BYTES`].
    pub fn with_defaults(master_key: [u8; KEY_LEN]) -> Self {
        Self::new(
            master_key,
            DEFAULT_GLOBAL_CAPACITY_BYTES,
            DEFAULT_ORIGIN_QUOTA_BYTES,
        )
    }

    /// Sets or updates the per-origin byte quota ceiling.
    pub fn set_origin_quota(
        &mut self,
        origin: &str,
        max_bytes: u64,
    ) -> Result<OriginQuota, WebStorageError> {
        validate_origin(origin)?;
        let state = self.ensure_origin(origin);
        state.quota.max_bytes = max_bytes;
        Ok(state.quota)
    }

    /// Grants `PersistentStorage` to `origin`, protecting all of its buckets from
    /// silent global disk-pressure eviction.
    pub fn grant_persistent_storage(&mut self, origin: &str) -> Result<OriginQuota, WebStorageError> {
        validate_origin(origin)?;
        let state = self.ensure_origin(origin);
        state.quota.persistent_storage = true;
        Ok(state.quota)
    }

    /// Revokes `PersistentStorage` from `origin`.
    pub fn revoke_persistent_storage(
        &mut self,
        origin: &str,
    ) -> Result<OriginQuota, WebStorageError> {
        validate_origin(origin)?;
        let state = self.ensure_origin(origin);
        state.quota.persistent_storage = false;
        Ok(state.quota)
    }

    /// Returns the current [`OriginQuota`] snapshot for `origin`, if registered.
    pub fn origin_quota(&self, origin: &str) -> Option<OriginQuota> {
        self.origins.get(origin).map(|s| s.quota)
    }

    /// Returns a snapshot of aggregate vault statistics.
    pub fn stats(&self) -> VaultStats {
        VaultStats {
            total_used_bytes: self.total_used_bytes,
            global_capacity_bytes: self.global_capacity_bytes,
            total_records: self.records.len(),
            total_origins: self.origins.len(),
            total_evictions: self.total_evictions,
            total_evicted_bytes: self.total_evicted_bytes,
            total_clear_site_data_calls: self.total_clear_site_data_calls,
            total_auth_failures: self.total_auth_failures,
        }
    }

    /// Lists all keys currently stored for `(origin, bucket)`.
    pub fn list_keys(&self, origin: &str, bucket: StorageBucketKind) -> Vec<String> {
        self.records
            .keys()
            .filter(|rk| rk.origin == origin && rk.bucket == bucket)
            .map(|rk| rk.key.clone())
            .collect()
    }

    /// Returns an immutable reference to the encrypted on-disk record, if present.
    pub fn raw_record(
        &self,
        origin: &str,
        bucket: StorageBucketKind,
        key: &str,
    ) -> Option<&EncryptedBlobRecord> {
        let rk = RecordKey {
            origin: origin.to_string(),
            bucket,
            key: key.to_string(),
        };
        self.records.get(&rk)
    }

    /// Returns a mutable reference to the encrypted on-disk record (useful for
    /// scrub verification and tamper-rejection testing).
    pub fn raw_record_mut(
        &mut self,
        origin: &str,
        bucket: StorageBucketKind,
        key: &str,
    ) -> Option<&mut EncryptedBlobRecord> {
        let rk = RecordKey {
            origin: origin.to_string(),
            bucket,
            key: key.to_string(),
        };
        self.records.get_mut(&rk)
    }

    /// Encrypts and stores `plaintext` under `(origin, bucket, key)`.
    ///
    /// Enforces:
    /// 1. Per-origin byte quota ([`WebStorageError::QuotaExceededError`]).
    /// 2. Global disk-pressure LRU eviction (`HttpCache` -> `CacheStorage` ->
    ///    non-persistent `IndexedDb` -> non-persistent `Opfs`), never silently
    ///    evicting `PersistentStorage`-granted origins.
    pub fn put(
        &mut self,
        origin: &str,
        bucket: StorageBucketKind,
        key: &str,
        plaintext: &[u8],
    ) -> Result<EvictionReport, WebStorageError> {
        validate_origin(origin)?;
        validate_key(key)?;

        self.ensure_origin(origin);

        let rk = RecordKey {
            origin: origin.to_string(),
            bucket,
            key: key.to_string(),
        };
        let new_bytes = record_storage_bytes(plaintext.len());
        let existing_bytes = self
            .records
            .get(&rk)
            .map(EncryptedBlobRecord::accounted_bytes)
            .unwrap_or(0);

        // 1. Per-origin quota admission check.
        {
            let origin_state = &self.origins[origin];
            let projected_origin = origin_state
                .quota
                .used_bytes
                .saturating_sub(existing_bytes)
                .checked_add(new_bytes)
                .unwrap_or(u64::MAX);
            if projected_origin > origin_state.quota.max_bytes {
                let available = origin_state
                    .quota
                    .max_bytes
                    .saturating_sub(origin_state.quota.used_bytes.saturating_sub(existing_bytes));
                return Err(WebStorageError::QuotaExceededError {
                    origin: origin.to_string(),
                    requested_bytes: new_bytes,
                    available_bytes: available,
                });
            }
        }

        // 2. Global disk-pressure LRU eviction if needed.
        let mut eviction_report = EvictionReport::default();
        let projected_global = self
            .total_used_bytes
            .saturating_sub(existing_bytes)
            .checked_add(new_bytes)
            .unwrap_or(u64::MAX);
        if projected_global > self.global_capacity_bytes {
            let needed = projected_global.saturating_sub(self.global_capacity_bytes);
            eviction_report = self.evict_internal(needed, Some(&rk));

            let after_evict_global = self
                .total_used_bytes
                .saturating_sub(existing_bytes)
                .checked_add(new_bytes)
                .unwrap_or(u64::MAX);
            if after_evict_global > self.global_capacity_bytes {
                let available = self
                    .global_capacity_bytes
                    .saturating_sub(self.total_used_bytes.saturating_sub(existing_bytes));
                return Err(WebStorageError::GlobalCapacityExceeded {
                    requested_bytes: new_bytes,
                    available_bytes: available,
                });
            }
        }

        // 3. Encrypt with per-origin derived ChaCha20 key & compute HMAC-SHA256-128 tag.
        let nonce_id = self.nonce_counter;
        self.nonce_counter = self.nonce_counter.wrapping_add(1).max(1);
        self.access_seq = self.access_seq.saturating_add(1);
        let access_seq = self.access_seq;

        let (key_epoch, nonce, ciphertext, tag) = {
            let origin_state = &self.origins[origin];
            let epoch = origin_state.quota.key_epoch;
            let nonce = build_nonce(epoch, nonce_id);
            let mut ct = plaintext.to_vec();
            chacha20_xor(&origin_state.keys.enc_key, &nonce, 1, &mut ct);
            let tag = compute_record_tag(
                &origin_state.keys.mac_key,
                origin,
                bucket,
                key,
                epoch,
                &nonce,
                &ct,
            );
            (epoch, nonce, ct, tag)
        };

        let record = EncryptedBlobRecord {
            origin: origin.to_string(),
            bucket,
            key: key.to_string(),
            key_epoch,
            nonce,
            ciphertext,
            tag,
            plaintext_len: plaintext.len(),
            last_accessed_seq: access_seq,
        };

        if let Some(mut old) = self.records.insert(rk, record) {
            let old_bytes = old.accounted_bytes();
            old.zeroize_and_clear();
            if let Some(origin_state) = self.origins.get_mut(origin) {
                origin_state.quota.used_bytes =
                    origin_state.quota.used_bytes.saturating_sub(old_bytes);
            }
            self.total_used_bytes = self.total_used_bytes.saturating_sub(old_bytes);
        }

        if let Some(origin_state) = self.origins.get_mut(origin) {
            origin_state.quota.used_bytes =
                origin_state.quota.used_bytes.saturating_add(new_bytes);
        }
        self.total_used_bytes = self.total_used_bytes.saturating_add(new_bytes);

        Ok(eviction_report)
    }

    /// Authenticates and decrypts the blob stored at `(origin, bucket, key)`,
    /// updating its LRU access sequence on success.
    pub fn get(
        &mut self,
        origin: &str,
        bucket: StorageBucketKind,
        key: &str,
    ) -> Result<Vec<u8>, WebStorageError> {
        validate_origin(origin)?;
        validate_key(key)?;

        let rk = RecordKey {
            origin: origin.to_string(),
            bucket,
            key: key.to_string(),
        };

        let (key_epoch, nonce, tag, ciphertext) = {
            let rec = self.records.get(&rk).ok_or(WebStorageError::NotFound)?;
            (
                rec.key_epoch,
                rec.nonce,
                rec.tag,
                rec.ciphertext.clone(),
            )
        };

        let plaintext = self.verify_and_decrypt(origin, bucket, key, key_epoch, &nonce, &tag, ciphertext)?;

        self.access_seq = self.access_seq.saturating_add(1);
        if let Some(rec) = self.records.get_mut(&rk) {
            rec.last_accessed_seq = self.access_seq;
        }

        Ok(plaintext)
    }

    /// Attempts to authenticate and decrypt a detached [`EncryptedBlobRecord`]
    /// using the vault's current key state for `record.origin`.
    ///
    /// Returns [`WebStorageError::KeyEpochMismatch`] or
    /// [`WebStorageError::AuthenticationFailed`] if the origin's key was shredded
    /// via [`Self::clear_site_data`] or if the record was tampered with.
    pub fn open_raw_record(
        &mut self,
        record: &EncryptedBlobRecord,
    ) -> Result<Vec<u8>, WebStorageError> {
        validate_origin(&record.origin)?;
        validate_key(&record.key)?;
        self.verify_and_decrypt(
            &record.origin,
            record.bucket,
            &record.key,
            record.key_epoch,
            &record.nonce,
            &record.tag,
            record.ciphertext.clone(),
        )
    }

    /// Deletes a single record at `(origin, bucket, key)`, zeroizing its ciphertext
    /// and releasing its accounted quota bytes.
    pub fn delete(
        &mut self,
        origin: &str,
        bucket: StorageBucketKind,
        key: &str,
    ) -> Result<u64, WebStorageError> {
        validate_origin(origin)?;
        validate_key(key)?;

        let rk = RecordKey {
            origin: origin.to_string(),
            bucket,
            key: key.to_string(),
        };

        let mut rec = self.records.remove(&rk).ok_or(WebStorageError::NotFound)?;
        let freed = rec.accounted_bytes();
        rec.zeroize_and_clear();

        if let Some(origin_state) = self.origins.get_mut(origin) {
            origin_state.quota.used_bytes = origin_state.quota.used_bytes.saturating_sub(freed);
        }
        self.total_used_bytes = self.total_used_bytes.saturating_sub(freed);

        Ok(freed)
    }

    /// Explicitly runs global disk-pressure LRU eviction to free at least
    /// `target_free_bytes`.
    ///
    /// Priority order: `HttpCache` -> `CacheStorage` -> non-persistent `IndexedDb`
    /// -> non-persistent `Opfs`. Origins with `PersistentStorage` granted are
    /// **never** evicted.
    pub fn evict_under_pressure(&mut self, target_free_bytes: u64) -> EvictionReport {
        self.evict_internal(target_free_bytes, None)
    }

    /// Instant cryptographic `clear_site_data(origin)`:
    /// 1. Purges and zeroizes all records belonging to `origin` across all buckets.
    /// 2. Zeroizes the origin's current encryption & MAC keys.
    /// 3. Increments `key_epoch` and derives a brand-new per-origin key pair with
    ///    a fresh salt, rendering any previously captured ciphertext for `origin`
    ///    cryptographically unrecoverable.
    pub fn clear_site_data(
        &mut self,
        origin: &str,
    ) -> Result<ClearSiteDataReport, WebStorageError> {
        validate_origin(origin)?;

        let keys_to_purge: Vec<RecordKey> = self
            .records
            .keys()
            .filter(|rk| rk.origin == origin)
            .cloned()
            .collect();

        let mut purged_records = 0usize;
        let mut freed_bytes = 0u64;
        for rk in keys_to_purge {
            if let Some(mut rec) = self.records.remove(&rk) {
                freed_bytes = freed_bytes.saturating_add(rec.accounted_bytes());
                purged_records = purged_records.saturating_add(1);
                rec.zeroize_and_clear();
            }
        }

        self.total_used_bytes = self.total_used_bytes.saturating_sub(freed_bytes);
        self.total_clear_site_data_calls = self.total_clear_site_data_calls.saturating_add(1);

        let master_key = self.master_key;
        let next_salt_id = self.salt_counter;
        self.salt_counter = self.salt_counter.wrapping_add(1).max(1);

        let (previous_key_epoch, new_key_epoch) = if let Some(origin_state) =
            self.origins.get_mut(origin)
        {
            let prev = origin_state.quota.key_epoch;
            let next = prev.saturating_add(1);
            origin_state.keys.zeroize();
            let new_salt = derive_salt(&master_key, origin, next, next_salt_id);
            origin_state.keys = OriginKeyState::derive(&master_key, origin, next, new_salt);
            origin_state.quota.key_epoch = next;
            origin_state.quota.used_bytes = 0;
            (prev, next)
        } else {
            // Even if the origin had no prior records, establish a fresh epoch >= 2
            // so any subsequent writes use a post-clear key epoch.
            let prev = 1;
            let next = 2;
            let new_salt = derive_salt(&master_key, origin, next, next_salt_id);
            let keys = OriginKeyState::derive(&master_key, origin, next, new_salt);
            let quota = OriginQuota {
                max_bytes: self.default_origin_quota_bytes,
                used_bytes: 0,
                persistent_storage: false,
                key_epoch: next,
            };
            self.origins
                .insert(origin.to_string(), OriginState { quota, keys });
            (prev, next)
        };

        Ok(ClearSiteDataReport {
            purged_records,
            freed_bytes,
            previous_key_epoch,
            new_key_epoch,
        })
    }

    fn ensure_origin(&mut self, origin: &str) -> &mut OriginState {
        if !self.origins.contains_key(origin) {
            let salt_id = self.salt_counter;
            self.salt_counter = self.salt_counter.wrapping_add(1).max(1);
            let epoch = 1u64;
            let salt = derive_salt(&self.master_key, origin, epoch, salt_id);
            let keys = OriginKeyState::derive(&self.master_key, origin, epoch, salt);
            let quota = OriginQuota {
                max_bytes: self.default_origin_quota_bytes,
                used_bytes: 0,
                persistent_storage: false,
                key_epoch: epoch,
            };
            self.origins
                .insert(origin.to_string(), OriginState { quota, keys });
        }
        self.origins.get_mut(origin).expect("origin just inserted")
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_and_decrypt(
        &mut self,
        origin: &str,
        bucket: StorageBucketKind,
        key: &str,
        record_epoch: u64,
        nonce: &[u8; NONCE_LEN],
        tag: &[u8; TAG_LEN],
        mut ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>, WebStorageError> {
        let origin_state = self.origins.get(origin).ok_or(WebStorageError::NotFound)?;

        if record_epoch != origin_state.quota.key_epoch {
            self.total_auth_failures = self.total_auth_failures.saturating_add(1);
            zeroize_slice(&mut ciphertext);
            return Err(WebStorageError::KeyEpochMismatch {
                record_epoch,
                current_epoch: origin_state.quota.key_epoch,
            });
        }

        let expected_tag = compute_record_tag(
            &origin_state.keys.mac_key,
            origin,
            bucket,
            key,
            record_epoch,
            nonce,
            &ciphertext,
        );

        if !ct_eq_16(&expected_tag, tag) {
            self.total_auth_failures = self.total_auth_failures.saturating_add(1);
            zeroize_slice(&mut ciphertext);
            return Err(WebStorageError::AuthenticationFailed);
        }

        chacha20_xor(&origin_state.keys.enc_key, nonce, 1, &mut ciphertext);
        Ok(ciphertext)
    }

    fn evict_internal(
        &mut self,
        target_free_bytes: u64,
        exclude_key: Option<&RecordKey>,
    ) -> EvictionReport {
        if target_free_bytes == 0 {
            return EvictionReport::default();
        }

        // Gather all evictable candidates: strictly excluding PersistentStorage origins.
        let mut candidates: Vec<(u8, u64, RecordKey)> = self
            .records
            .iter()
            .filter(|(rk, _)| {
                if let Some(ex) = exclude_key {
                    if *rk == ex {
                        return false;
                    }
                }
                self.origins
                    .get(&rk.origin)
                    .map(|o| !o.quota.persistent_storage)
                    .unwrap_or(true)
            })
            .map(|(rk, rec)| (rec.bucket.eviction_priority(), rec.last_accessed_seq, rk.clone()))
            .collect();

        // Sort by (bucket priority ascending, LRU last_accessed_seq ascending).
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut report = EvictionReport::default();
        for (_, _, rk) in candidates {
            if report.evicted_bytes >= target_free_bytes {
                break;
            }
            if let Some(mut rec) = self.records.remove(&rk) {
                let freed = rec.accounted_bytes();
                let bucket = rec.bucket;
                rec.zeroize_and_clear();

                if let Some(origin_state) = self.origins.get_mut(&rk.origin) {
                    origin_state.quota.used_bytes =
                        origin_state.quota.used_bytes.saturating_sub(freed);
                }
                self.total_used_bytes = self.total_used_bytes.saturating_sub(freed);

                report.evicted_records = report.evicted_records.saturating_add(1);
                report.evicted_bytes = report.evicted_bytes.saturating_add(freed);
                match bucket {
                    StorageBucketKind::HttpCache => {
                        report.evicted_http_cache = report.evicted_http_cache.saturating_add(1);
                    }
                    StorageBucketKind::CacheStorage => {
                        report.evicted_cache_storage =
                            report.evicted_cache_storage.saturating_add(1);
                    }
                    StorageBucketKind::IndexedDb => {
                        report.evicted_indexed_db = report.evicted_indexed_db.saturating_add(1);
                    }
                    StorageBucketKind::Opfs => {
                        report.evicted_opfs = report.evicted_opfs.saturating_add(1);
                    }
                }
            }
        }

        self.total_evictions = self
            .total_evictions
            .saturating_add(report.evicted_records as u64);
        self.total_evicted_bytes = self
            .total_evicted_bytes
            .saturating_add(report.evicted_bytes);

        report
    }
}

#[inline]
fn validate_origin(origin: &str) -> Result<(), WebStorageError> {
    if origin.is_empty() {
        Err(WebStorageError::InvalidOrigin)
    } else {
        Ok(())
    }
}

#[inline]
fn validate_key(key: &str) -> Result<(), WebStorageError> {
    if key.is_empty() {
        Err(WebStorageError::InvalidKey)
    } else {
        Ok(())
    }
}

#[inline]
fn build_nonce(epoch: u64, counter: u64) -> [u8; NONCE_LEN] {
    let mut nonce = [0u8; NONCE_LEN];
    let epoch_lo = (epoch as u32).to_le_bytes();
    let ctr_bytes = counter.to_le_bytes();
    nonce[0..4].copy_from_slice(&epoch_lo);
    nonce[4..12].copy_from_slice(&ctr_bytes);
    nonce
}

fn derive_salt(
    master_key: &[u8; KEY_LEN],
    origin: &str,
    epoch: u64,
    salt_counter: u64,
) -> [u8; SALT_LEN] {
    let mut mac = HmacSha256::new(master_key);
    mac.update(KDF_SALT_DOMAIN);
    mac.update(&(origin.len() as u32).to_le_bytes());
    mac.update(origin.as_bytes());
    mac.update(&epoch.to_le_bytes());
    mac.update(&salt_counter.to_le_bytes());
    let digest = mac.finalize();
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&digest[..SALT_LEN]);
    salt
}

fn derive_origin_subkey(
    master_key: &[u8; KEY_LEN],
    domain: &[u8],
    origin: &str,
    epoch: u64,
    salt: &[u8; SALT_LEN],
) -> [u8; KEY_LEN] {
    let mut mac = HmacSha256::new(master_key);
    mac.update(domain);
    mac.update(&(origin.len() as u32).to_le_bytes());
    mac.update(origin.as_bytes());
    mac.update(&epoch.to_le_bytes());
    mac.update(salt);
    mac.finalize()
}

fn compute_record_tag(
    mac_key: &[u8; KEY_LEN],
    origin: &str,
    bucket: StorageBucketKind,
    key: &str,
    epoch: u64,
    nonce: &[u8; NONCE_LEN],
    ciphertext: &[u8],
) -> [u8; TAG_LEN] {
    let mut mac = HmacSha256::new(mac_key);
    mac.update(AEAD_DOMAIN);
    mac.update(&(origin.len() as u32).to_le_bytes());
    mac.update(origin.as_bytes());
    mac.update(&[bucket.as_u8()]);
    mac.update(&(key.len() as u32).to_le_bytes());
    mac.update(key.as_bytes());
    mac.update(&epoch.to_le_bytes());
    mac.update(nonce);
    mac.update(&(ciphertext.len() as u64).to_le_bytes());
    mac.update(ciphertext);
    let full = mac.finalize();
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&full[..TAG_LEN]);
    tag
}

// ============================================================================
// Pure-Rust Safe Zeroization & Constant-Time Comparison (#![forbid(unsafe_code)])
// ============================================================================

#[inline(never)]
fn zeroize_slice(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        *b = 0;
    }
    black_box(buf);
    compiler_fence(Ordering::SeqCst);
}

#[inline(never)]
fn ct_eq_16(a: &[u8; TAG_LEN], b: &[u8; TAG_LEN]) -> bool {
    let mut diff = 0u8;
    for i in 0..TAG_LEN {
        diff |= a[i] ^ b[i];
    }
    black_box(diff) == 0
}

// ============================================================================
// Pure-Rust RFC 8439 ChaCha20 Stream Cipher
// ============================================================================

#[inline]
fn quarter_round(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(16);

    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(12);

    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(8);

    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(7);
}

fn chacha20_block(key: &[u8; KEY_LEN], counter: u32, nonce: &[u8; NONCE_LEN]) -> [u8; 64] {
    let mut initial = [0u32; 16];
    initial[0] = 0x6170_7865;
    initial[1] = 0x3320_646e;
    initial[2] = 0x7962_2d32;
    initial[3] = 0x6b20_6574;

    for i in 0..8 {
        let off = i * 4;
        initial[4 + i] = u32::from_le_bytes([
            key[off],
            key[off + 1],
            key[off + 2],
            key[off + 3],
        ]);
    }
    initial[12] = counter;
    for i in 0..3 {
        let off = i * 4;
        initial[13 + i] = u32::from_le_bytes([
            nonce[off],
            nonce[off + 1],
            nonce[off + 2],
            nonce[off + 3],
        ]);
    }

    let mut working = initial;
    for _ in 0..10 {
        // Column rounds
        quarter_round(&mut working, 0, 4, 8, 12);
        quarter_round(&mut working, 1, 5, 9, 13);
        quarter_round(&mut working, 2, 6, 10, 14);
        quarter_round(&mut working, 3, 7, 11, 15);
        // Diagonal rounds
        quarter_round(&mut working, 0, 5, 10, 15);
        quarter_round(&mut working, 1, 6, 11, 12);
        quarter_round(&mut working, 2, 7, 8, 13);
        quarter_round(&mut working, 3, 4, 9, 14);
    }

    let mut out = [0u8; 64];
    for i in 0..16 {
        let word = working[i].wrapping_add(initial[i]).to_le_bytes();
        out[i * 4..i * 4 + 4].copy_from_slice(&word);
    }
    out
}

fn chacha20_xor(key: &[u8; KEY_LEN], nonce: &[u8; NONCE_LEN], initial_counter: u32, data: &mut [u8]) {
    let mut counter = initial_counter;
    for chunk in data.chunks_mut(64) {
        let mut keystream = chacha20_block(key, counter, nonce);
        for (b, ks) in chunk.iter_mut().zip(keystream.iter()) {
            *b ^= *ks;
        }
        zeroize_slice(&mut keystream);
        counter = counter.wrapping_add(1);
    }
}

// ============================================================================
// Pure-Rust FIPS 180-4 SHA-256 & RFC 2104 HMAC-SHA256
// ============================================================================

const SHA256_H0: [u32; 8] = [
    0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a,
    0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19,
];

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5,
    0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
    0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3,
    0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
    0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc,
    0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
    0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
    0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13,
    0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
    0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3,
    0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
    0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5,
    0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208,
    0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
];

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: SHA256_H0,
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);

        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            if data.len() < need {
                self.buf[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buf[self.buf_len..64].copy_from_slice(&data[..need]);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
            data = &data[need..];
        }

        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }

        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }

        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for i in 0..8 {
            out[i * 4..i * 4 + 4].copy_from_slice(&self.state[i].to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            let off = i * 4;
            w[i] = u32::from_be_bytes([
                block[off],
                block[off + 1],
                block[off + 2],
                block[off + 3],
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

        let mut a = self.state[0];
        let mut b = self.state[1];
        let mut c = self.state[2];
        let mut d = self.state[3];
        let mut e = self.state[4];
        let mut f = self.state[5];
        let mut g = self.state[6];
        let mut h = self.state[7];

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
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

struct HmacSha256 {
    inner: Sha256,
    outer_key_pad: [u8; 64],
}

impl HmacSha256 {
    fn new(key: &[u8]) -> Self {
        let mut key_block = [0u8; 64];
        if key.len() > 64 {
            let mut h = Sha256::new();
            h.update(key);
            let digest = h.finalize();
            key_block[..32].copy_from_slice(&digest);
        } else {
            key_block[..key.len()].copy_from_slice(key);
        }

        let mut ipad = [0x36u8; 64];
        let mut opad = [0x5cu8; 64];
        for i in 0..64 {
            ipad[i] ^= key_block[i];
            opad[i] ^= key_block[i];
        }
        zeroize_slice(&mut key_block);

        let mut inner = Sha256::new();
        inner.update(&ipad);
        zeroize_slice(&mut ipad);

        Self {
            inner,
            outer_key_pad: opad,
        }
    }

    fn update(&mut self, data: &[u8]) {
        self.inner.update(data);
    }

    fn finalize(mut self) -> [u8; 32] {
        let inner_hash = self.inner.finalize();
        let mut outer = Sha256::new();
        outer.update(&self.outer_key_pad);
        outer.update(&inner_hash);
        zeroize_slice(&mut self.outer_key_pad);
        outer.finalize()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn test_master_key() -> [u8; KEY_LEN] {
        [
            0x91, 0x4c, 0x0a, 0xef, 0x33, 0x78, 0xb2, 0x15,
            0xd6, 0x20, 0x89, 0x5e, 0xc3, 0x41, 0xfa, 0x07,
            0x68, 0xbe, 0x19, 0x84, 0x52, 0xdd, 0x3b, 0x70,
            0x0e, 0xa5, 0x61, 0x99, 0x2f, 0xec, 0x44, 0xb8,
        ]
    }

    #[test]
    fn crypto_primitives_match_standard_rfc_vectors() {
        // FIPS 180-4 SHA-256("abc")
        let mut h = Sha256::new();
        h.update(b"abc");
        let sha = h.finalize();
        assert_eq!(
            sha,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea,
                0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
                0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c,
                0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
            ]
        );

        // RFC 4231 Test Case 2: HMAC-SHA256("Jefe", "what do ya want for nothing?")
        let mut mac = HmacSha256::new(b"Jefe");
        mac.update(b"what do ya want for nothing?");
        let hmac = mac.finalize();
        assert_eq!(
            hmac,
            [
                0x5b, 0xdc, 0xc1, 0x46, 0xbf, 0x60, 0x75, 0x4e,
                0x6a, 0x04, 0x24, 0x26, 0x08, 0x95, 0x75, 0xc7,
                0x5a, 0x00, 0x3f, 0x08, 0x9d, 0x27, 0x39, 0x83,
                0x9d, 0xec, 0x58, 0xb9, 0x64, 0xec, 0x38, 0x43,
            ]
        );

        // RFC 8439 Section 2.3.2 ChaCha20 block test vector (first 16 bytes)
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = i as u8;
        }
        let nonce = [
            0x00, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00, 0x4a, 0x00, 0x00, 0x00, 0x00,
        ];
        let block = chacha20_block(&key, 1, &nonce);
        assert_eq!(
            &block[..16],
            &[
                0x10, 0xf1, 0xe7, 0xe4, 0xd1, 0x3b, 0x59, 0x15,
                0x50, 0x0f, 0xdd, 0x1f, 0xa3, 0x20, 0x71, 0xc4,
            ]
        );
    }

    #[test]
    fn encrypted_put_get_round_trip_across_all_buckets() {
        let mut vault = WebStorageVault::with_defaults(test_master_key());
        let origin = "https://kaleidoscope.sexos.local";

        let samples: &[(StorageBucketKind, &str, &[u8])] = &[
            (StorageBucketKind::IndexedDb, "users/profile/42", b"{\"name\":\"Ada\",\"role\":\"admin\"}"),
            (StorageBucketKind::HttpCache, "GET:/assets/app.wasm", b"\x00asm\x01\x00\x00\x00wasm-payload"),
            (StorageBucketKind::CacheStorage, "v1:/index.html", b"<!doctype html><h1>Hello SexOS</h1>"),
            (StorageBucketKind::Opfs, "/workspace/draft.bin", &[0xA5u8; 2048]),
        ];

        for &(bucket, key, payload) in samples {
            let ev = vault.put(origin, bucket, key, payload).unwrap();
            assert_eq!(ev.evicted_records, 0);

            // Stored ciphertext must not match plaintext.
            let raw = vault.raw_record(origin, bucket, key).unwrap();
            assert_ne!(raw.ciphertext.as_slice(), payload);
            assert_eq!(raw.plaintext_len, payload.len());
            assert_eq!(raw.key_epoch, 1);

            // Round-trip decrypt must be bit-exact.
            let decrypted = vault.get(origin, bucket, key).unwrap();
            assert_eq!(decrypted.as_slice(), payload);
        }

        let quota = vault.origin_quota(origin).unwrap();
        let expected_used: u64 = samples
            .iter()
            .map(|&(_, _, p)| record_storage_bytes(p.len()))
            .sum();
        assert_eq!(quota.used_bytes, expected_used);
        assert_eq!(vault.stats().total_records, 4);
    }

    #[test]
    fn tampered_ciphertext_or_tag_rejected_with_authentication_failed() {
        let mut vault = WebStorageVault::with_defaults(test_master_key());
        let origin = "https://bank.example";

        vault
            .put(origin, StorageBucketKind::IndexedDb, "ledger-1", b"balance=100000")
            .unwrap();
        vault
            .put(origin, StorageBucketKind::Opfs, "ledger-2", b"balance=200000")
            .unwrap();

        // Flip 1 bit in ciphertext of ledger-1.
        {
            let rec = vault
                .raw_record_mut(origin, StorageBucketKind::IndexedDb, "ledger-1")
                .unwrap();
            rec.ciphertext[0] ^= 0x01;
        }
        assert_eq!(
            vault.get(origin, StorageBucketKind::IndexedDb, "ledger-1"),
            Err(WebStorageError::AuthenticationFailed)
        );

        // Flip 1 bit in HMAC-SHA256-128 tag of ledger-2.
        {
            let rec = vault
                .raw_record_mut(origin, StorageBucketKind::Opfs, "ledger-2")
                .unwrap();
            rec.tag[TAG_LEN - 1] ^= 0x80;
        }
        assert_eq!(
            vault.get(origin, StorageBucketKind::Opfs, "ledger-2"),
            Err(WebStorageError::AuthenticationFailed)
        );

        assert_eq!(vault.stats().total_auth_failures, 2);
    }

    #[test]
    fn cross_origin_and_cross_bucket_isolation_enforced() {
        let mut vault = WebStorageVault::with_defaults(test_master_key());
        let origin_a = "https://alpha.example";
        let origin_b = "https://beta.example";
        let secret = b"top-secret-session-token-for-alpha";

        vault
            .put(origin_a, StorageBucketKind::IndexedDb, "session", secret)
            .unwrap();
        vault
            .put(origin_b, StorageBucketKind::IndexedDb, "session", secret)
            .unwrap();

        let rec_a = vault
            .raw_record(origin_a, StorageBucketKind::IndexedDb, "session")
            .unwrap()
            .clone();
        let rec_b = vault
            .raw_record(origin_b, StorageBucketKind::IndexedDb, "session")
            .unwrap()
            .clone();

        // Same plaintext under two origins must produce distinct ciphertexts & tags.
        assert_ne!(rec_a.ciphertext, rec_b.ciphertext);
        assert_ne!(rec_a.tag, rec_b.tag);

        // Transplanting origin A's ciphertext/tag/nonce into origin B must fail AEAD verification.
        let mut transplanted = rec_a.clone();
        transplanted.origin = origin_b.to_string();
        assert_eq!(
            vault.open_raw_record(&transplanted),
            Err(WebStorageError::AuthenticationFailed)
        );

        // Transplanting IndexedDb record into Opfs bucket of same origin must also fail AAD check.
        let mut cross_bucket = rec_a;
        cross_bucket.bucket = StorageBucketKind::Opfs;
        assert_eq!(
            vault.open_raw_record(&cross_bucket),
            Err(WebStorageError::AuthenticationFailed)
        );
    }

    #[test]
    fn per_origin_quota_enforcement_returns_quota_exceeded_error() {
        let mut vault = WebStorageVault::new(test_master_key(), 1024 * 1024, 1024);
        let origin = "https://tight-quota.example";
        // Allow exactly 2 records of 100 bytes plaintext (2 * 128 = 256 bytes).
        let quota_limit = record_storage_bytes(100) * 2;
        vault.set_origin_quota(origin, quota_limit).unwrap();

        let p1 = vec![0x11u8; 100];
        let p2 = vec![0x22u8; 100];
        let p3 = vec![0x33u8; 100];

        vault.put(origin, StorageBucketKind::IndexedDb, "k1", &p1).unwrap();
        vault.put(origin, StorageBucketKind::IndexedDb, "k2", &p2).unwrap();

        let err = vault
            .put(origin, StorageBucketKind::IndexedDb, "k3", &p3)
            .unwrap_err();
        assert_eq!(
            err,
            WebStorageError::QuotaExceededError {
                origin: origin.to_string(),
                requested_bytes: record_storage_bytes(100),
                available_bytes: 0,
            }
        );

        // Overwriting an existing key with same size must succeed within quota.
        let p2_updated = vec![0x44u8; 100];
        vault
            .put(origin, StorageBucketKind::IndexedDb, "k2", &p2_updated)
            .unwrap();
        assert_eq!(
            vault.get(origin, StorageBucketKind::IndexedDb, "k2").unwrap(),
            p2_updated
        );
        assert_eq!(vault.origin_quota(origin).unwrap().used_bytes, quota_limit);
    }

    #[test]
    fn global_disk_pressure_evicts_http_cache_before_cache_storage_in_lru_order() {
        // Each 100-byte payload occupies 128 accounted bytes.
        // Global capacity = 4 * 128 = 512 bytes.
        let unit = record_storage_bytes(100);
        let mut vault = WebStorageVault::new(test_master_key(), unit * 4, unit * 10);
        let origin = "https://media.example";

        vault
            .put(origin, StorageBucketKind::HttpCache, "http-old", &vec![1u8; 100])
            .unwrap();
        vault
            .put(origin, StorageBucketKind::HttpCache, "http-new", &vec![2u8; 100])
            .unwrap();
        vault
            .put(origin, StorageBucketKind::CacheStorage, "sw-old", &vec![3u8; 100])
            .unwrap();
        vault
            .put(origin, StorageBucketKind::IndexedDb, "idb-doc", &vec![4u8; 100])
            .unwrap();

        // Touch `http-old` so `http-new` becomes the LRU among HttpCache entries.
        let _ = vault
            .get(origin, StorageBucketKind::HttpCache, "http-old")
            .unwrap();

        // Insert a 200-byte payload (228 bytes > 128 -> requires freeing >= 228 bytes,
        // i.e., 2 existing 128-byte records = 256 bytes). Both HttpCache entries should be
        // evicted before CacheStorage or IndexedDb are touched.
        let report = vault
            .put(origin, StorageBucketKind::Opfs, "opfs-new", &vec![5u8; 200])
            .unwrap();

        assert_eq!(report.evicted_records, 2);
        assert_eq!(report.evicted_http_cache, 2);
        assert_eq!(report.evicted_cache_storage, 0);
        assert_eq!(report.evicted_indexed_db, 0);

        // Both HttpCache entries are gone; CacheStorage and IndexedDb survive.
        assert_eq!(
            vault.get(origin, StorageBucketKind::HttpCache, "http-old"),
            Err(WebStorageError::NotFound)
        );
        assert_eq!(
            vault.get(origin, StorageBucketKind::HttpCache, "http-new"),
            Err(WebStorageError::NotFound)
        );
        assert!(vault.get(origin, StorageBucketKind::CacheStorage, "sw-old").is_ok());
        assert!(vault.get(origin, StorageBucketKind::IndexedDb, "idb-doc").is_ok());

        // Now trigger another eviction needing 128 bytes -> CacheStorage must be evicted
        // before IndexedDb / Opfs.
        let report2 = vault.evict_under_pressure(unit);
        assert_eq!(report2.evicted_records, 1);
        assert_eq!(report2.evicted_cache_storage, 1);
        assert_eq!(report2.evicted_indexed_db, 0);
        assert_eq!(
            vault.get(origin, StorageBucketKind::CacheStorage, "sw-old"),
            Err(WebStorageError::NotFound)
        );
        assert!(vault.get(origin, StorageBucketKind::IndexedDb, "idb-doc").is_ok());
    }

    #[test]
    fn persistent_storage_origins_are_never_silently_evicted_under_pressure() {
        let unit = record_storage_bytes(100);
        // Global capacity fits 3 records of 100 bytes plaintext.
        let mut vault = WebStorageVault::new(test_master_key(), unit * 3, unit * 10);

        let persistent_origin = "https://notes.persistent.example";
        let ephemeral_origin = "https://news.ephemeral.example";

        vault.grant_persistent_storage(persistent_origin).unwrap();
        assert!(vault.origin_quota(persistent_origin).unwrap().persistent_storage);

        // Fill 2 slots with persistent origin (even in HttpCache and CacheStorage!)
        vault
            .put(persistent_origin, StorageBucketKind::HttpCache, "p-http", &vec![0xA1; 100])
            .unwrap();
        vault
            .put(persistent_origin, StorageBucketKind::IndexedDb, "p-idb", &vec![0xA2; 100])
            .unwrap();
        // Fill 1 slot with ephemeral origin.
        vault
            .put(ephemeral_origin, StorageBucketKind::HttpCache, "e-http", &vec![0xB1; 100])
            .unwrap();

        // Writing a new ephemeral record (100B) should evict ONLY the ephemeral record,
        // leaving both persistent records completely untouched.
        let ev = vault
            .put(ephemeral_origin, StorageBucketKind::CacheStorage, "e-sw", &vec![0xB2; 100])
            .unwrap();
        assert_eq!(ev.evicted_records, 1);
        assert_eq!(ev.evicted_http_cache, 1);
        assert!(vault.get(persistent_origin, StorageBucketKind::HttpCache, "p-http").is_ok());
        assert!(vault.get(persistent_origin, StorageBucketKind::IndexedDb, "p-idb").is_ok());

        // Attempting to write a 200-byte record (228B) when only 128B of ephemeral data
        // exists and 256B is persistent must NOT evict persistent data — must fail with
        // GlobalCapacityExceeded!
        let err = vault
            .put(ephemeral_origin, StorageBucketKind::Opfs, "e-big", &vec![0xCC; 200])
            .unwrap_err();
        assert!(matches!(err, WebStorageError::GlobalCapacityExceeded { .. }));

        // Persistent origin's records are STILL intact and readable!
        assert_eq!(
            vault.get(persistent_origin, StorageBucketKind::HttpCache, "p-http").unwrap(),
            vec![0xA1; 100]
        );
        assert_eq!(
            vault.get(persistent_origin, StorageBucketKind::IndexedDb, "p-idb").unwrap(),
            vec![0xA2; 100]
        );
    }

    #[test]
    fn cryptographic_clear_site_data_shreds_key_purges_records_and_isolates_other_origins() {
        let mut vault = WebStorageVault::with_defaults(test_master_key());
        let victim = "https://private-mail.example";
        let bystander = "https://keep-me.example";

        vault
            .put(victim, StorageBucketKind::IndexedDb, "inbox", b"sensitive-email-body")
            .unwrap();
        vault
            .put(victim, StorageBucketKind::HttpCache, "avatar.png", b"png-bytes-1234")
            .unwrap();
        vault
            .put(victim, StorageBucketKind::Opfs, "draft.txt", b"secret-draft")
            .unwrap();
        vault
            .put(bystander, StorageBucketKind::IndexedDb, "state", b"bystander-data")
            .unwrap();

        // Snapshot a raw encrypted record before clear_site_data to simulate an attacker
        // holding a disk image of deleted blocks.
        let captured_record = vault
            .raw_record(victim, StorageBucketKind::IndexedDb, "inbox")
            .unwrap()
            .clone();
        assert_eq!(captured_record.key_epoch, 1);

        // Execute instant cryptographic clear_site_data(victim).
        let report = vault.clear_site_data(victim).unwrap();
        assert_eq!(report.purged_records, 3);
        assert!(report.freed_bytes > 0);
        assert_eq!(report.previous_key_epoch, 1);
        assert_eq!(report.new_key_epoch, 2);

        // All victim records are purged and quota is reset to 0.
        assert_eq!(vault.origin_quota(victim).unwrap().used_bytes, 0);
        assert_eq!(vault.origin_quota(victim).unwrap().key_epoch, 2);
        assert_eq!(
            vault.get(victim, StorageBucketKind::IndexedDb, "inbox"),
            Err(WebStorageError::NotFound)
        );
        assert!(vault.list_keys(victim, StorageBucketKind::HttpCache).is_empty());

        // Captured old ciphertext is cryptographically unrecoverable (epoch shredded).
        assert_eq!(
            vault.open_raw_record(&captured_record),
            Err(WebStorageError::KeyEpochMismatch {
                record_epoch: 1,
                current_epoch: 2,
            })
        );

        // Even if an attacker forges the epoch field on the captured record to 2,
        // the rotated per-origin MAC/encryption keys reject it with AuthenticationFailed!
        let mut forged_epoch = captured_record;
        forged_epoch.key_epoch = 2;
        assert_eq!(
            vault.open_raw_record(&forged_epoch),
            Err(WebStorageError::AuthenticationFailed)
        );

        // New writes under the cleared origin use epoch 2 and round-trip cleanly.
        vault
            .put(victim, StorageBucketKind::IndexedDb, "inbox", b"fresh-session")
            .unwrap();
        assert_eq!(
            vault
                .raw_record(victim, StorageBucketKind::IndexedDb, "inbox")
                .unwrap()
                .key_epoch,
            2
        );
        assert_eq!(
            vault.get(victim, StorageBucketKind::IndexedDb, "inbox").unwrap(),
            b"fresh-session"
        );

        // Bystander origin is completely unaffected.
        assert_eq!(
            vault.get(bystander, StorageBucketKind::IndexedDb, "state").unwrap(),
            b"bystander-data"
        );
        assert_eq!(vault.origin_quota(bystander).unwrap().key_epoch, 1);
        assert_eq!(vault.stats().total_clear_site_data_calls, 1);
    }

    #[test]
    fn delete_and_validation_errors_maintain_exact_accounting() {
        let mut vault = WebStorageVault::with_defaults(test_master_key());

        // Empty origin / empty key validation.
        assert_eq!(
            vault.put("", StorageBucketKind::IndexedDb, "k", b"v"),
            Err(WebStorageError::InvalidOrigin)
        );
        assert_eq!(
            vault.put("https://a.example", StorageBucketKind::IndexedDb, "", b"v"),
            Err(WebStorageError::InvalidKey)
        );
        assert_eq!(
            vault.clear_site_data(""),
            Err(WebStorageError::InvalidOrigin)
        );

        // Delete releases exact bytes and returns NotFound on second delete.
        let origin = "https://cleanup.example";
        vault
            .put(origin, StorageBucketKind::CacheStorage, "item", b"hello-world")
            .unwrap();
        let expected = record_storage_bytes(11);
        assert_eq!(vault.origin_quota(origin).unwrap().used_bytes, expected);
        assert_eq!(vault.stats().total_used_bytes, expected);

        let freed = vault
            .delete(origin, StorageBucketKind::CacheStorage, "item")
            .unwrap();
        assert_eq!(freed, expected);
        assert_eq!(vault.origin_quota(origin).unwrap().used_bytes, 0);
        assert_eq!(vault.stats().total_used_bytes, 0);
        assert_eq!(
            vault.delete(origin, StorageBucketKind::CacheStorage, "item"),
            Err(WebStorageError::NotFound)
        );
    }

    #[test]
    fn revoke_persistent_storage_re_enables_eviction_and_quota_helpers() {
        let unit = record_storage_bytes(100);
        let mut vault = WebStorageVault::new(test_master_key(), unit * 2, unit * 4);
        let origin = "https://toggle.example";

        vault.grant_persistent_storage(origin).unwrap();
        vault
            .put(origin, StorageBucketKind::HttpCache, "k1", &vec![7u8; 100])
            .unwrap();
        assert_eq!(vault.evict_under_pressure(unit).evicted_records, 0);

        let q = vault.origin_quota(origin).unwrap();
        assert_eq!(q.remaining_bytes(), unit * 3);
        assert_eq!(q.usage_permille(), 250);

        vault.revoke_persistent_storage(origin).unwrap();
        let ev = vault.evict_under_pressure(unit);
        assert_eq!(ev.evicted_records, 1);
        assert_eq!(ev.evicted_http_cache, 1);
        assert_eq!(vault.origin_quota(origin).unwrap().used_bytes, 0);
    }
}
