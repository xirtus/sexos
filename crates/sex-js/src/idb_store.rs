// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` IndexedDB transactional B-Tree object store engine.
//!
//! Provides a spec-aligned embedded IndexedDB storage core for Kaleidoscope:
//! - [`IdbKey`] with W3C IndexedDB total ordering (`Number < String < Binary < Array`).
//! - [`KeyRange`] (`Only`, `LowerBound`, `UpperBound`, `Bound`) mapped directly onto
//!   `alloc::collections::BTreeMap::range` for `O(log N + K)` range scans.
//! - [`IdbEngine::open_db`], [`IdbDatabase::create_object_store`], and [`ObjectStore`]
//!   supporting `put`, `add`, `get`, `get_all`, `delete`, `delete_range`, `clear`,
//!   `count`, and auto-increment key generation.
//! - Secondary B-Tree indexes (`create_index`, `index_get`, `index_get_key`,
//!   `index_get_all`, `index_count`) with `unique` constraint enforcement and
//!   `multi_entry` support.
//! - Atomic [`Transaction`] (`ReadOnly`, `ReadWrite`, `VersionChange`) with
//!   read-your-own-writes staging, explicit [`Transaction::commit`], explicit
//!   [`Transaction::abort`], and implicit rollback on drop.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::ops::Bound;

/// Errors returned by IndexedDB storage and transaction operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdbError {
    /// Attempted to construct a numeric key from `NaN`.
    InvalidKey,
    /// Invalid [`KeyRange`] bounds (e.g. `lower > upper`, or equal bounds with open flag).
    DataError,
    /// Requested database version is lower than the existing version, or `0`.
    VersionError,
    /// Object store or index already exists.
    AlreadyExists,
    /// Object store or index does not exist, or is outside the transaction scope.
    NotFound,
    /// Uniqueness violation (`add` on an existing primary key, or `unique` index collision).
    ConstraintError,
    /// Write attempted inside a `ReadOnly` transaction, or schema change outside `VersionChange`.
    ReadOnlyError,
    /// Operation attempted on a transaction that is no longer active.
    TransactionInactive,
    /// Primary key omitted on a store without `auto_increment`.
    MissingKey,
}

/// Ordered IndexedDB key following the W3C IndexedDB key ordering hierarchy:
/// `Number < String < Binary < Array`.
#[derive(Clone, Debug)]
pub enum IdbKey {
    Number(f64),
    String(String),
    Binary(Vec<u8>),
    Array(Vec<IdbKey>),
}

impl IdbKey {
    /// Constructs a numeric key, rejecting `NaN` and normalizing `-0.0` to `+0.0`.
    pub fn number(n: f64) -> Result<Self, IdbError> {
        if n.is_nan() {
            return Err(IdbError::InvalidKey);
        }
        let norm = if n == 0.0 { 0.0 } else { n };
        Ok(Self::Number(norm))
    }

    /// Convenience constructor for integer numeric keys.
    #[inline]
    pub fn int(n: i64) -> Self {
        Self::Number(n as f64)
    }

    /// Convenience constructor for string keys.
    #[inline]
    pub fn string(s: impl Into<String>) -> Self {
        Self::String(s.into())
    }

    /// Convenience constructor for binary keys.
    #[inline]
    pub fn binary(bytes: impl Into<Vec<u8>>) -> Self {
        Self::Binary(bytes.into())
    }

    /// Convenience constructor for compound array keys.
    #[inline]
    pub fn array(items: Vec<IdbKey>) -> Self {
        Self::Array(items)
    }

    #[inline]
    fn type_rank(&self) -> u8 {
        match self {
            Self::Number(_) => 0,
            Self::String(_) => 1,
            Self::Binary(_) => 2,
            Self::Array(_) => 3,
        }
    }
}

impl PartialEq for IdbKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for IdbKey {}

impl PartialOrd for IdbKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for IdbKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let rank_ord = self.type_rank().cmp(&other.type_rank());
        if rank_ord != Ordering::Equal {
            return rank_ord;
        }
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => {
                let na = if *a == 0.0 { 0.0 } else { *a };
                let nb = if *b == 0.0 { 0.0 } else { *b };
                na.total_cmp(&nb)
            }
            (Self::String(a), Self::String(b)) => a.cmp(b),
            (Self::Binary(a), Self::Binary(b)) => a.cmp(b),
            (Self::Array(a), Self::Array(b)) => a.cmp(b),
            _ => unreachable!(),
        }
    }
}

/// W3C `IDBKeyRange` predicate for B-Tree range queries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyRange {
    Only(IdbKey),
    LowerBound {
        lower: IdbKey,
        open: bool,
    },
    UpperBound {
        upper: IdbKey,
        open: bool,
    },
    Bound {
        lower: IdbKey,
        upper: IdbKey,
        lower_open: bool,
        upper_open: bool,
    },
}

impl KeyRange {
    /// Matches a single exact key.
    #[inline]
    pub fn only(key: IdbKey) -> Self {
        Self::Only(key)
    }

    /// Matches all keys `>= lower` (if `!open`) or `> lower` (if `open`).
    #[inline]
    pub fn lower_bound(lower: IdbKey, open: bool) -> Self {
        Self::LowerBound { lower, open }
    }

    /// Matches all keys `<= upper` (if `!open`) or `< upper` (if `open`).
    #[inline]
    pub fn upper_bound(upper: IdbKey, open: bool) -> Self {
        Self::UpperBound { upper, open }
    }

    /// Matches all keys between `lower` and `upper`, validating spec invariants.
    pub fn bound(
        lower: IdbKey,
        upper: IdbKey,
        lower_open: bool,
        upper_open: bool,
    ) -> Result<Self, IdbError> {
        match lower.cmp(&upper) {
            Ordering::Greater => Err(IdbError::DataError),
            Ordering::Equal if lower_open || upper_open => Err(IdbError::DataError),
            _ => Ok(Self::Bound {
                lower,
                upper,
                lower_open,
                upper_open,
            }),
        }
    }

    /// Returns `true` if `key` falls within this range.
    pub fn contains(&self, key: &IdbKey) -> bool {
        match self {
            Self::Only(k) => key == k,
            Self::LowerBound { lower, open } => {
                if *open {
                    key > lower
                } else {
                    key >= lower
                }
            }
            Self::UpperBound { upper, open } => {
                if *open {
                    key < upper
                } else {
                    key <= upper
                }
            }
            Self::Bound {
                lower,
                upper,
                lower_open,
                upper_open,
            } => {
                let lo_ok = if *lower_open {
                    key > lower
                } else {
                    key >= lower
                };
                let hi_ok = if *upper_open {
                    key < upper
                } else {
                    key <= upper
                };
                lo_ok && hi_ok
            }
        }
    }

    /// Converts this range into `core::ops::Bound` endpoints for `BTreeMap::range`.
    pub fn as_bounds(&self) -> (Bound<&IdbKey>, Bound<&IdbKey>) {
        match self {
            Self::Only(k) => (Bound::Included(k), Bound::Included(k)),
            Self::LowerBound { lower, open } => (
                if *open {
                    Bound::Excluded(lower)
                } else {
                    Bound::Included(lower)
                },
                Bound::Unbounded,
            ),
            Self::UpperBound { upper, open } => (
                Bound::Unbounded,
                if *open {
                    Bound::Excluded(upper)
                } else {
                    Bound::Included(upper)
                },
            ),
            Self::Bound {
                lower,
                upper,
                lower_open,
                upper_open,
            } => (
                if *lower_open {
                    Bound::Excluded(lower)
                } else {
                    Bound::Included(lower)
                },
                if *upper_open {
                    Bound::Excluded(upper)
                } else {
                    Bound::Included(upper)
                },
            ),
        }
    }
}

/// Stored record value: opaque serialized payload bytes plus optional extracted
/// secondary-index keys keyed by index `key_path`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdbRecord {
    pub payload: Vec<u8>,
    pub index_keys: BTreeMap<String, Vec<IdbKey>>,
}

impl IdbRecord {
    /// Creates a record with opaque payload bytes and no extracted index keys.
    pub fn new(payload: impl Into<Vec<u8>>) -> Self {
        Self {
            payload: payload.into(),
            index_keys: BTreeMap::new(),
        }
    }

    /// Convenience constructor from UTF-8 text (e.g. JSON).
    pub fn from_text(text: &str) -> Self {
        Self::new(text.as_bytes().to_vec())
    }

    /// Attaches a single secondary-index key for `key_path`.
    pub fn with_index_key(mut self, key_path: impl Into<String>, key: IdbKey) -> Self {
        self.index_keys
            .entry(key_path.into())
            .or_default()
            .push(key);
        self
    }

    /// Attaches multiple secondary-index keys for a `multi_entry` `key_path`.
    pub fn with_index_keys(mut self, key_path: impl Into<String>, keys: Vec<IdbKey>) -> Self {
        self.index_keys
            .entry(key_path.into())
            .or_default()
            .extend(keys);
        self
    }
}

/// Configuration for a secondary index on an [`ObjectStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexSpec {
    pub name: String,
    pub key_path: String,
    pub unique: bool,
    pub multi_entry: bool,
}

impl IndexSpec {
    pub fn new(
        name: impl Into<String>,
        key_path: impl Into<String>,
        unique: bool,
        multi_entry: bool,
    ) -> Self {
        Self {
            name: name.into(),
            key_path: key_path.into(),
            unique,
            multi_entry,
        }
    }
}

/// Secondary B-Tree index mapping `index_key -> ordered set of primary keys`.
#[derive(Clone, Debug)]
pub struct SecondaryIndex {
    spec: IndexSpec,
    entries: BTreeMap<IdbKey, BTreeSet<IdbKey>>,
}

impl SecondaryIndex {
    fn new(spec: IndexSpec) -> Self {
        Self {
            spec,
            entries: BTreeMap::new(),
        }
    }

    #[inline]
    pub fn spec(&self) -> &IndexSpec {
        &self.spec
    }

    fn extract_keys<'a>(&self, record: &'a IdbRecord) -> Vec<IdbKey> {
        let Some(keys) = record.index_keys.get(&self.spec.key_path) else {
            return Vec::new();
        };
        if keys.is_empty() {
            return Vec::new();
        }
        if self.spec.multi_entry {
            // Deduplicate multi_entry keys per IDB spec.
            let mut dedup = BTreeSet::new();
            for k in keys {
                dedup.insert(k.clone());
            }
            dedup.into_iter().collect()
        } else {
            alloc::vec![keys[0].clone()]
        }
    }

    fn check_unique(&self, primary_key: &IdbKey, new_keys: &[IdbKey]) -> Result<(), IdbError> {
        if !self.spec.unique {
            return Ok(());
        }
        for ik in new_keys {
            if let Some(pks) = self.entries.get(ik) {
                if pks.iter().any(|existing| existing != primary_key) {
                    return Err(IdbError::ConstraintError);
                }
            }
        }
        Ok(())
    }

    fn insert_record(&mut self, primary_key: &IdbKey, keys: &[IdbKey]) {
        for ik in keys {
            self.entries
                .entry(ik.clone())
                .or_default()
                .insert(primary_key.clone());
        }
    }

    fn remove_record(&mut self, primary_key: &IdbKey, record: &IdbRecord) {
        let keys = self.extract_keys(record);
        for ik in &keys {
            let empty = if let Some(pks) = self.entries.get_mut(ik) {
                pks.remove(primary_key);
                pks.is_empty()
            } else {
                false
            };
            if empty {
                self.entries.remove(ik);
            }
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
    }

    /// Returns the first primary key matching `index_key`.
    pub fn get_key(&self, index_key: &IdbKey) -> Option<&IdbKey> {
        self.entries.get(index_key).and_then(|pks| pks.first())
    }

    /// Returns all `(index_key, primary_key)` pairs within `range` (or all if `None`).
    pub fn scan_keys(&self, range: Option<&KeyRange>) -> Vec<(IdbKey, IdbKey)> {
        let mut out = Vec::new();
        match range {
            Some(r) => {
                let (lo, hi) = r.as_bounds();
                for (ik, pks) in self.entries.range::<IdbKey, _>((lo, hi)) {
                    for pk in pks {
                        out.push((ik.clone(), pk.clone()));
                    }
                }
            }
            None => {
                for (ik, pks) in &self.entries {
                    for pk in pks {
                        out.push((ik.clone(), pk.clone()));
                    }
                }
            }
        }
        out
    }

    /// Counts index entries within `range` (or all if `None`).
    pub fn count(&self, range: Option<&KeyRange>) -> usize {
        match range {
            Some(r) => {
                let (lo, hi) = r.as_bounds();
                self.entries
                    .range::<IdbKey, _>((lo, hi))
                    .map(|(_, pks)| pks.len())
                    .sum()
            }
            None => self.entries.values().map(BTreeSet::len).sum(),
        }
    }
}

/// Options for creating an [`ObjectStore`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectStoreOptions {
    pub key_path: Option<String>,
    pub auto_increment: bool,
}

impl ObjectStoreOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_key_path(mut self, key_path: impl Into<String>) -> Self {
        self.key_path = Some(key_path.into());
        self
    }

    pub fn with_auto_increment(mut self, auto_increment: bool) -> Self {
        self.auto_increment = auto_increment;
        self
    }
}

/// A B-Tree backed IndexedDB object store with secondary indexes.
#[derive(Clone, Debug)]
pub struct ObjectStore {
    name: String,
    options: ObjectStoreOptions,
    next_auto_key: u64,
    records: BTreeMap<IdbKey, IdbRecord>,
    indexes: BTreeMap<String, SecondaryIndex>,
}

impl ObjectStore {
    pub fn new(name: impl Into<String>, options: ObjectStoreOptions) -> Self {
        Self {
            name: name.into(),
            options,
            next_auto_key: 1,
            records: BTreeMap::new(),
            indexes: BTreeMap::new(),
        }
    }

    #[inline]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[inline]
    pub fn options(&self) -> &ObjectStoreOptions {
        &self.options
    }

    /// Creates a secondary index and backfills all existing records atomically.
    pub fn create_index(&mut self, spec: IndexSpec) -> Result<(), IdbError> {
        if self.indexes.contains_key(&spec.name) {
            return Err(IdbError::AlreadyExists);
        }
        let mut idx = SecondaryIndex::new(spec);
        for (pk, rec) in &self.records {
            let keys = idx.extract_keys(rec);
            idx.check_unique(pk, &keys)?;
            idx.insert_record(pk, &keys);
        }
        self.indexes.insert(idx.spec.name.clone(), idx);
        Ok(())
    }

    /// Deletes a secondary index by name.
    pub fn delete_index(&mut self, name: &str) -> Result<(), IdbError> {
        self.indexes.remove(name).map(|_| ()).ok_or(IdbError::NotFound)
    }

    fn resolve_key(&mut self, key: Option<IdbKey>) -> Result<IdbKey, IdbError> {
        match key {
            Some(k) => {
                if self.options.auto_increment {
                    if let IdbKey::Number(n) = k {
                        if n >= self.next_auto_key as f64 && n.is_finite() {
                            self.next_auto_key = (n as u64).saturating_add(1);
                        }
                    }
                }
                Ok(k)
            }
            None if self.options.auto_increment => {
                let k = self.next_auto_key;
                self.next_auto_key = self.next_auto_key.saturating_add(1);
                Ok(IdbKey::Number(k as f64))
            }
            None => Err(IdbError::MissingKey),
        }
    }

    /// Inserts or replaces a record, updating all secondary indexes atomically.
    pub fn put(&mut self, key: Option<IdbKey>, record: IdbRecord) -> Result<IdbKey, IdbError> {
        let pk = self.resolve_key(key)?;
        self.write_checked(pk, record, true)
    }

    /// Inserts a record only if `key` does not already exist.
    pub fn add(&mut self, key: Option<IdbKey>, record: IdbRecord) -> Result<IdbKey, IdbError> {
        let pk = self.resolve_key(key)?;
        if self.records.contains_key(&pk) {
            return Err(IdbError::ConstraintError);
        }
        self.write_checked(pk, record, false)
    }

    fn write_checked(
        &mut self,
        pk: IdbKey,
        record: IdbRecord,
        allow_overwrite: bool,
    ) -> Result<IdbKey, IdbError> {
        if !allow_overwrite && self.records.contains_key(&pk) {
            return Err(IdbError::ConstraintError);
        }

        // Pre-validate all unique index constraints before mutating any state.
        let mut extracted: Vec<(String, Vec<IdbKey>)> = Vec::with_capacity(self.indexes.len());
        for (idx_name, idx) in &self.indexes {
            let keys = idx.extract_keys(&record);
            idx.check_unique(&pk, &keys)?;
            extracted.push((idx_name.clone(), keys));
        }

        // Remove old index entries if overwriting an existing record.
        if let Some(old_rec) = self.records.insert(pk.clone(), record) {
            for idx in self.indexes.values_mut() {
                idx.remove_record(&pk, &old_rec);
            }
        }

        // Insert new index entries.
        for (idx_name, keys) in extracted {
            if let Some(idx) = self.indexes.get_mut(&idx_name) {
                idx.insert_record(&pk, &keys);
            }
        }

        Ok(pk)
    }

    /// Retrieves a record by exact primary key.
    pub fn get(&self, key: &IdbKey) -> Option<&IdbRecord> {
        self.records.get(key)
    }

    /// Retrieves all `(key, record)` pairs within `range` (or all if `None`) in B-Tree key order.
    pub fn get_all(&self, range: Option<&KeyRange>) -> Vec<(&IdbKey, &IdbRecord)> {
        match range {
            Some(r) => {
                let (lo, hi) = r.as_bounds();
                self.records.range::<IdbKey, _>((lo, hi)).collect()
            }
            None => self.records.iter().collect(),
        }
    }

    /// Retrieves all primary keys within `range` (or all if `None`).
    pub fn get_all_keys(&self, range: Option<&KeyRange>) -> Vec<&IdbKey> {
        match range {
            Some(r) => {
                let (lo, hi) = r.as_bounds();
                self.records.range::<IdbKey, _>((lo, hi)).map(|(k, _)| k).collect()
            }
            None => self.records.keys().collect(),
        }
    }

    /// Deletes a record by exact primary key, returning `true` if a record was removed.
    pub fn delete(&mut self, key: &IdbKey) -> bool {
        if let Some(old_rec) = self.records.remove(key) {
            for idx in self.indexes.values_mut() {
                idx.remove_record(key, &old_rec);
            }
            true
        } else {
            false
        }
    }

    /// Deletes all records whose primary key falls within `range`, returning count removed.
    pub fn delete_range(&mut self, range: &KeyRange) -> usize {
        let keys: Vec<IdbKey> = self
            .get_all_keys(Some(range))
            .into_iter()
            .cloned()
            .collect();
        let mut removed = 0;
        for k in keys {
            if self.delete(&k) {
                removed += 1;
            }
        }
        removed
    }

    /// Clears all records and secondary index entries.
    pub fn clear(&mut self) {
        self.records.clear();
        for idx in self.indexes.values_mut() {
            idx.clear();
        }
    }

    /// Counts records within `range` (or all records if `None`).
    pub fn count(&self, range: Option<&KeyRange>) -> usize {
        match range {
            Some(r) => {
                let (lo, hi) = r.as_bounds();
                self.records.range::<IdbKey, _>((lo, hi)).count()
            }
            None => self.records.len(),
        }
    }

    /// Looks up the first record matching `index_key` via secondary index `index_name`.
    pub fn index_get(&self, index_name: &str, index_key: &IdbKey) -> Result<Option<&IdbRecord>, IdbError> {
        let idx = self.indexes.get(index_name).ok_or(IdbError::NotFound)?;
        let Some(pk) = idx.get_key(index_key) else {
            return Ok(None);
        };
        Ok(self.records.get(pk))
    }

    /// Looks up the first primary key matching `index_key` via secondary index `index_name`.
    pub fn index_get_key(&self, index_name: &str, index_key: &IdbKey) -> Result<Option<IdbKey>, IdbError> {
        let idx = self.indexes.get(index_name).ok_or(IdbError::NotFound)?;
        Ok(idx.get_key(index_key).cloned())
    }

    /// Scans all `(primary_key, record)` pairs matching `range` via secondary index `index_name`.
    pub fn index_get_all(
        &self,
        index_name: &str,
        range: Option<&KeyRange>,
    ) -> Result<Vec<(IdbKey, &IdbRecord)>, IdbError> {
        let idx = self.indexes.get(index_name).ok_or(IdbError::NotFound)?;
        let pairs = idx.scan_keys(range);
        let mut out = Vec::with_capacity(pairs.len());
        for (_ik, pk) in pairs {
            if let Some(rec) = self.records.get(&pk) {
                out.push((pk, rec));
            }
        }
        Ok(out)
    }

    /// Counts entries matching `range` in secondary index `index_name`.
    pub fn index_count(&self, index_name: &str, range: Option<&KeyRange>) -> Result<usize, IdbError> {
        let idx = self.indexes.get(index_name).ok_or(IdbError::NotFound)?;
        Ok(idx.count(range))
    }
}

/// Access mode for an IndexedDB [`Transaction`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionMode {
    ReadOnly,
    ReadWrite,
    VersionChange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransactionState {
    Active,
    Committed,
    Aborted,
}

/// An IndexedDB database owning a collection of B-Tree [`ObjectStore`]s.
#[derive(Clone, Debug)]
pub struct IdbDatabase {
    name: String,
    version: u64,
    stores: BTreeMap<String, ObjectStore>,
}

impl IdbDatabase {
    pub fn new(name: impl Into<String>, version: u64) -> Result<Self, IdbError> {
        if version == 0 {
            return Err(IdbError::VersionError);
        }
        Ok(Self {
            name: name.into(),
            version,
            stores: BTreeMap::new(),
        })
    }

    #[inline]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[inline]
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Creates a new object store directly on the database.
    pub fn create_object_store(
        &mut self,
        name: &str,
        options: ObjectStoreOptions,
    ) -> Result<&mut ObjectStore, IdbError> {
        if self.stores.contains_key(name) {
            return Err(IdbError::AlreadyExists);
        }
        self.stores
            .insert(name.to_string(), ObjectStore::new(name, options));
        Ok(self.stores.get_mut(name).unwrap())
    }

    /// Deletes an object store from the database.
    pub fn delete_object_store(&mut self, name: &str) -> Result<(), IdbError> {
        self.stores.remove(name).map(|_| ()).ok_or(IdbError::NotFound)
    }

    /// Borrows an object store for direct read-only inspection.
    #[inline]
    pub fn store(&self, name: &str) -> Option<&ObjectStore> {
        self.stores.get(name)
    }

    /// Lists all object store names in lexicographic order.
    pub fn store_names(&self) -> Vec<&str> {
        self.stores.keys().map(String::as_str).collect()
    }

    /// Opens an atomic [`Transaction`] scoped to `store_names` with `mode`.
    ///
    /// For `TransactionMode::VersionChange`, `store_names` may be empty and all
    /// stores (including newly created ones) are accessible.
    pub fn transaction<'a>(
        &'a mut self,
        store_names: &[&str],
        mode: TransactionMode,
    ) -> Result<Transaction<'a>, IdbError> {
        let mut scope = BTreeSet::new();
        if mode != TransactionMode::VersionChange {
            if store_names.is_empty() {
                return Err(IdbError::NotFound);
            }
            for &s in store_names {
                if !self.stores.contains_key(s) {
                    return Err(IdbError::NotFound);
                }
                scope.insert(s.to_string());
            }
        }
        Ok(Transaction {
            db: self,
            mode,
            state: TransactionState::Active,
            scope,
            staged: BTreeMap::new(),
        })
    }
}

/// Top-level IndexedDB storage engine managing multiple named databases.
#[derive(Clone, Debug, Default)]
pub struct IdbEngine {
    databases: BTreeMap<String, IdbDatabase>,
}

impl IdbEngine {
    pub fn new() -> Self {
        Self {
            databases: BTreeMap::new(),
        }
    }

    /// Opens (or creates/upgrades) a database by `name` at `version`.
    ///
    /// Returns `Err(IdbError::VersionError)` if `version == 0` or is lower than
    /// the existing database's version.
    pub fn open_db(&mut self, name: &str, version: u64) -> Result<&mut IdbDatabase, IdbError> {
        if version == 0 {
            return Err(IdbError::VersionError);
        }
        if let Some(existing) = self.databases.get(name) {
            if version < existing.version {
                return Err(IdbError::VersionError);
            }
        } else {
            let db = IdbDatabase::new(name, version)?;
            self.databases.insert(name.to_string(), db);
        }
        let db = self.databases.get_mut(name).unwrap();
        if version > db.version {
            db.version = version;
        }
        Ok(db)
    }

    /// Deletes a database by name, returning `true` if it existed.
    pub fn delete_db(&mut self, name: &str) -> bool {
        self.databases.remove(name).is_some()
    }

    /// Borrows an open database.
    #[inline]
    pub fn get_db(&self, name: &str) -> Option<&IdbDatabase> {
        self.databases.get(name)
    }

    /// Mutably borrows an open database.
    #[inline]
    pub fn get_db_mut(&mut self, name: &str) -> Option<&mut IdbDatabase> {
        self.databases.get_mut(name)
    }
}

/// Atomic IndexedDB transaction with staged read-your-own-writes and full
/// rollback on [`Transaction::abort`] or drop without [`Transaction::commit`].
pub struct Transaction<'a> {
    db: &'a mut IdbDatabase,
    mode: TransactionMode,
    state: TransactionState,
    scope: BTreeSet<String>,
    /// Staged per-store overlays: `Some(store)` for modified/created stores,
    /// `None` for stores deleted within a `VersionChange` transaction.
    staged: BTreeMap<String, Option<ObjectStore>>,
}

impl<'a> Transaction<'a> {
    #[inline]
    pub fn mode(&self) -> TransactionMode {
        self.mode
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.state == TransactionState::Active
    }

    fn ensure_active(&self) -> Result<(), IdbError> {
        if self.state != TransactionState::Active {
            Err(IdbError::TransactionInactive)
        } else {
            Ok(())
        }
    }

    fn ensure_writable(&self) -> Result<(), IdbError> {
        self.ensure_active()?;
        if self.mode == TransactionMode::ReadOnly {
            Err(IdbError::ReadOnlyError)
        } else {
            Ok(())
        }
    }

    fn ensure_version_change(&self) -> Result<(), IdbError> {
        self.ensure_active()?;
        if self.mode != TransactionMode::VersionChange {
            Err(IdbError::ReadOnlyError)
        } else {
            Ok(())
        }
    }

    fn check_scope(&self, store: &str) -> Result<(), IdbError> {
        if self.mode == TransactionMode::VersionChange || self.scope.contains(store) {
            Ok(())
        } else {
            Err(IdbError::NotFound)
        }
    }

    fn read_store(&self, store: &str) -> Result<&ObjectStore, IdbError> {
        self.ensure_active()?;
        self.check_scope(store)?;
        if let Some(entry) = self.staged.get(store) {
            entry.as_ref().ok_or(IdbError::NotFound)
        } else {
            self.db.stores.get(store).ok_or(IdbError::NotFound)
        }
    }

    fn write_store(&mut self, store: &str) -> Result<&mut ObjectStore, IdbError> {
        self.ensure_writable()?;
        self.check_scope(store)?;
        if !self.staged.contains_key(store) {
            let cloned = self
                .db
                .stores
                .get(store)
                .cloned()
                .ok_or(IdbError::NotFound)?;
            self.staged.insert(store.to_string(), Some(cloned));
        }
        self.staged
            .get_mut(store)
            .and_then(Option::as_mut)
            .ok_or(IdbError::NotFound)
    }

    /// Creates a new object store inside a `VersionChange` transaction (rolled
    /// back if the transaction aborts).
    pub fn create_object_store(
        &mut self,
        name: &str,
        options: ObjectStoreOptions,
    ) -> Result<(), IdbError> {
        self.ensure_version_change()?;
        let exists = match self.staged.get(name) {
            Some(Some(_)) => true,
            Some(None) => false,
            None => self.db.stores.contains_key(name),
        };
        if exists {
            return Err(IdbError::AlreadyExists);
        }
        self.staged
            .insert(name.to_string(), Some(ObjectStore::new(name, options)));
        Ok(())
    }

    /// Deletes an object store inside a `VersionChange` transaction.
    pub fn delete_object_store(&mut self, name: &str) -> Result<(), IdbError> {
        self.ensure_version_change()?;
        let exists = match self.staged.get(name) {
            Some(Some(_)) => true,
            Some(None) => false,
            None => self.db.stores.contains_key(name),
        };
        if !exists {
            return Err(IdbError::NotFound);
        }
        self.staged.insert(name.to_string(), None);
        Ok(())
    }

    /// Creates a secondary index inside a `VersionChange` transaction.
    pub fn create_index(&mut self, store: &str, spec: IndexSpec) -> Result<(), IdbError> {
        self.ensure_version_change()?;
        self.write_store(store)?.create_index(spec)
    }

    /// Inserts or replaces a record in `store`.
    pub fn put(
        &mut self,
        store: &str,
        key: Option<IdbKey>,
        record: IdbRecord,
    ) -> Result<IdbKey, IdbError> {
        self.write_store(store)?.put(key, record)
    }

    /// Inserts a record in `store`, failing with `ConstraintError` if key exists.
    pub fn add(
        &mut self,
        store: &str,
        key: Option<IdbKey>,
        record: IdbRecord,
    ) -> Result<IdbKey, IdbError> {
        self.write_store(store)?.add(key, record)
    }

    /// Retrieves a record by exact primary key (reflecting uncommitted writes in this transaction).
    pub fn get(&self, store: &str, key: &IdbKey) -> Result<Option<&IdbRecord>, IdbError> {
        Ok(self.read_store(store)?.get(key))
    }

    /// Retrieves all `(key, record)` pairs within `range` (or all if `None`).
    pub fn get_all(
        &self,
        store: &str,
        range: Option<&KeyRange>,
    ) -> Result<Vec<(&IdbKey, &IdbRecord)>, IdbError> {
        Ok(self.read_store(store)?.get_all(range))
    }

    /// Deletes a record by exact primary key.
    pub fn delete(&mut self, store: &str, key: &IdbKey) -> Result<bool, IdbError> {
        Ok(self.write_store(store)?.delete(key))
    }

    /// Deletes all records matching `range`.
    pub fn delete_range(&mut self, store: &str, range: &KeyRange) -> Result<usize, IdbError> {
        Ok(self.write_store(store)?.delete_range(range))
    }

    /// Clears all records in `store`.
    pub fn clear(&mut self, store: &str) -> Result<(), IdbError> {
        self.write_store(store)?.clear();
        Ok(())
    }

    /// Counts records in `store` matching `range`.
    pub fn count(&self, store: &str, range: Option<&KeyRange>) -> Result<usize, IdbError> {
        Ok(self.read_store(store)?.count(range))
    }

    /// Looks up the first record matching `index_key` on secondary index `index_name`.
    pub fn index_get(
        &self,
        store: &str,
        index_name: &str,
        index_key: &IdbKey,
    ) -> Result<Option<&IdbRecord>, IdbError> {
        self.read_store(store)?.index_get(index_name, index_key)
    }

    /// Looks up the first primary key matching `index_key` on secondary index `index_name`.
    pub fn index_get_key(
        &self,
        store: &str,
        index_name: &str,
        index_key: &IdbKey,
    ) -> Result<Option<IdbKey>, IdbError> {
        self.read_store(store)?.index_get_key(index_name, index_key)
    }

    /// Scans all `(primary_key, record)` pairs matching `range` on secondary index `index_name`.
    pub fn index_get_all(
        &self,
        store: &str,
        index_name: &str,
        range: Option<&KeyRange>,
    ) -> Result<Vec<(IdbKey, &IdbRecord)>, IdbError> {
        self.read_store(store)?.index_get_all(index_name, range)
    }

    /// Counts entries matching `range` on secondary index `index_name`.
    pub fn index_count(
        &self,
        store: &str,
        index_name: &str,
        range: Option<&KeyRange>,
    ) -> Result<usize, IdbError> {
        self.read_store(store)?.index_count(index_name, range)
    }

    /// Atomically commits all staged changes to the database.
    pub fn commit(mut self) -> Result<(), IdbError> {
        self.ensure_active()?;
        let staged = core::mem::take(&mut self.staged);
        for (name, overlay) in staged {
            match overlay {
                Some(store) => {
                    self.db.stores.insert(name, store);
                }
                None => {
                    self.db.stores.remove(&name);
                }
            }
        }
        self.state = TransactionState::Committed;
        Ok(())
    }

    /// Atomically aborts the transaction, discarding all staged mutations.
    pub fn abort(mut self) {
        self.staged.clear();
        self.state = TransactionState::Aborted;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn key_ordering_follows_idb_hierarchy() {
        let mut keys = vec![
            IdbKey::array(vec![IdbKey::int(1)]),
            IdbKey::binary(vec![0x01, 0x02]),
            IdbKey::string("alpha"),
            IdbKey::int(10),
            IdbKey::int(-5),
            IdbKey::number(0.0).unwrap(),
        ];
        keys.sort();
        assert_eq!(
            keys,
            vec![
                IdbKey::int(-5),
                IdbKey::number(0.0).unwrap(),
                IdbKey::int(10),
                IdbKey::string("alpha"),
                IdbKey::binary(vec![0x01, 0x02]),
                IdbKey::array(vec![IdbKey::int(1)]),
            ]
        );
        assert_eq!(IdbKey::number(f64::NAN), Err(IdbError::InvalidKey));
        assert_eq!(IdbKey::number(-0.0).unwrap(), IdbKey::number(0.0).unwrap());
    }

    #[test]
    fn open_db_create_store_put_get_delete_and_key_ranges() {
        let mut engine = IdbEngine::new();
        assert_eq!(engine.open_db("app", 0).unwrap_err(), IdbError::VersionError);

        let db = engine.open_db("app", 1).unwrap();
        db.create_object_store("items", ObjectStoreOptions::new().with_auto_increment(true))
            .unwrap();
        assert_eq!(
            db.create_object_store("items", ObjectStoreOptions::new())
                .unwrap_err(),
            IdbError::AlreadyExists
        );

        let mut tx = db.transaction(&["items"], TransactionMode::ReadWrite).unwrap();
        let k1 = tx.put("items", None, IdbRecord::from_text("one")).unwrap();
        let k2 = tx.put("items", None, IdbRecord::from_text("two")).unwrap();
        let k3 = tx.put("items", None, IdbRecord::from_text("three")).unwrap();
        let k4 = tx.put("items", None, IdbRecord::from_text("four")).unwrap();
        assert_eq!(k1, IdbKey::int(1));
        assert_eq!(k4, IdbKey::int(4));
        tx.commit().unwrap();

        let tx = db.transaction(&["items"], TransactionMode::ReadOnly).unwrap();
        assert_eq!(tx.get("items", &k2).unwrap().unwrap().payload, b"two");

        // KeyRange::Only
        let only = KeyRange::only(IdbKey::int(3));
        let res = tx.get_all("items", Some(&only)).unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].1.payload, b"three");

        // KeyRange::LowerBound (open=true -> > 2 => 3, 4)
        let lb = KeyRange::lower_bound(IdbKey::int(2), true);
        assert_eq!(tx.count("items", Some(&lb)).unwrap(), 2);

        // KeyRange::UpperBound (open=false -> <= 2 => 1, 2)
        let ub = KeyRange::upper_bound(IdbKey::int(2), false);
        assert_eq!(tx.count("items", Some(&ub)).unwrap(), 2);

        // KeyRange::Bound (1 < k <= 3 => 2, 3)
        let bnd = KeyRange::bound(IdbKey::int(1), IdbKey::int(3), true, false).unwrap();
        let bnd_vals: Vec<&[u8]> = tx
            .get_all("items", Some(&bnd))
            .unwrap()
            .into_iter()
            .map(|(_, r)| r.payload.as_slice())
            .collect();
        assert_eq!(bnd_vals, vec![b"two".as_slice(), b"three".as_slice()]);
        assert_eq!(
            KeyRange::bound(IdbKey::int(3), IdbKey::int(1), false, false),
            Err(IdbError::DataError)
        );
        assert_eq!(
            KeyRange::bound(IdbKey::int(2), IdbKey::int(2), true, false),
            Err(IdbError::DataError)
        );
        tx.commit().unwrap();

        // Delete & verify
        let mut tx = db.transaction(&["items"], TransactionMode::ReadWrite).unwrap();
        assert!(tx.delete("items", &k3).unwrap());
        assert!(!tx.delete("items", &k3).unwrap());
        assert_eq!(tx.count("items", None).unwrap(), 3);
        tx.commit().unwrap();

        // Downgrade rejected, upgrade accepted
        assert_eq!(engine.open_db("app", 1).unwrap().version(), 1);
        assert_eq!(engine.open_db("app", 2).unwrap().version(), 2);
        assert_eq!(engine.open_db("app", 1).unwrap_err(), IdbError::VersionError);
    }

    #[test]
    fn atomic_transaction_commit_and_abort_rollback() {
        let mut engine = IdbEngine::new();
        let db = engine.open_db("ledger", 1).unwrap();
        db.create_object_store("accounts", ObjectStoreOptions::new())
            .unwrap();

        // Seed committed state
        {
            let mut tx = db
                .transaction(&["accounts"], TransactionMode::ReadWrite)
                .unwrap();
            tx.put(
                "accounts",
                Some(IdbKey::string("alice")),
                IdbRecord::from_text("100"),
            )
            .unwrap();
            tx.commit().unwrap();
        }

        // Mutate and explicitly abort -> database must remain unchanged
        {
            let mut tx = db
                .transaction(&["accounts"], TransactionMode::ReadWrite)
                .unwrap();
            tx.put(
                "accounts",
                Some(IdbKey::string("alice")),
                IdbRecord::from_text("0"),
            )
            .unwrap();
            tx.put(
                "accounts",
                Some(IdbKey::string("bob")),
                IdbRecord::from_text("100"),
            )
            .unwrap();
            // Read-your-own-writes visible inside the active transaction
            assert_eq!(
                tx.get("accounts", &IdbKey::string("alice"))
                    .unwrap()
                    .unwrap()
                    .payload,
                b"0"
            );
            assert_eq!(tx.count("accounts", None).unwrap(), 2);
            tx.abort();
        }

        // Verify rollback after abort
        {
            let tx = db
                .transaction(&["accounts"], TransactionMode::ReadOnly)
                .unwrap();
            assert_eq!(
                tx.get("accounts", &IdbKey::string("alice"))
                    .unwrap()
                    .unwrap()
                    .payload,
                b"100"
            );
            assert!(tx.get("accounts", &IdbKey::string("bob")).unwrap().is_none());
            assert_eq!(tx.count("accounts", None).unwrap(), 1);
            tx.commit().unwrap();
        }

        // Mutate and drop without commit -> implicit atomic rollback
        {
            let mut tx = db
                .transaction(&["accounts"], TransactionMode::ReadWrite)
                .unwrap();
            tx.delete("accounts", &IdbKey::string("alice")).unwrap();
            assert_eq!(tx.count("accounts", None).unwrap(), 0);
            // dropped here without commit()
        }
        assert_eq!(db.store("accounts").unwrap().count(None), 1);

        // ReadOnly transaction rejects writes
        {
            let mut tx = db
                .transaction(&["accounts"], TransactionMode::ReadOnly)
                .unwrap();
            assert_eq!(
                tx.put(
                    "accounts",
                    Some(IdbKey::string("charlie")),
                    IdbRecord::from_text("50"),
                ),
                Err(IdbError::ReadOnlyError)
            );
        }
    }

    #[test]
    fn secondary_index_lookup_unique_and_multi_entry() {
        let mut engine = IdbEngine::new();
        let db = engine.open_db("contacts", 1).unwrap();

        {
            let mut tx = db.transaction(&[], TransactionMode::VersionChange).unwrap();
            tx.create_object_store("users", ObjectStoreOptions::new())
                .unwrap();
            tx.create_index(
                "users",
                IndexSpec::new("by_email", "email", true, false),
            )
            .unwrap();
            tx.create_index(
                "users",
                IndexSpec::new("by_tag", "tags", false, true),
            )
            .unwrap();

            tx.put(
                "users",
                Some(IdbKey::int(1)),
                IdbRecord::from_text("Alice")
                    .with_index_key("email", IdbKey::string("alice@example.com"))
                    .with_index_keys(
                        "tags",
                        vec![IdbKey::string("admin"), IdbKey::string("rust")],
                    ),
            )
            .unwrap();
            tx.put(
                "users",
                Some(IdbKey::int(2)),
                IdbRecord::from_text("Bob")
                    .with_index_key("email", IdbKey::string("bob@example.com"))
                    .with_index_keys(
                        "tags",
                        vec![IdbKey::string("rust"), IdbKey::string("web")],
                    ),
            )
            .unwrap();

            // Duplicate unique email on different primary key must fail cleanly
            assert_eq!(
                tx.put(
                    "users",
                    Some(IdbKey::int(3)),
                    IdbRecord::from_text("Impostor")
                        .with_index_key("email", IdbKey::string("alice@example.com")),
                ),
                Err(IdbError::ConstraintError)
            );
            tx.commit().unwrap();
        }

        let tx = db.transaction(&["users"], TransactionMode::ReadOnly).unwrap();
        let found = tx
            .index_get("users", "by_email", &IdbKey::string("bob@example.com"))
            .unwrap()
            .unwrap();
        assert_eq!(found.payload, b"Bob");
        assert_eq!(
            tx.index_get_key("users", "by_email", &IdbKey::string("alice@example.com"))
                .unwrap(),
            Some(IdbKey::int(1))
        );

        // Multi-entry tag lookup: "rust" matches both user 1 and user 2
        let rust_range = KeyRange::only(IdbKey::string("rust"));
        let rust_users = tx
            .index_get_all("users", "by_tag", Some(&rust_range))
            .unwrap();
        assert_eq!(rust_users.len(), 2);
        assert_eq!(rust_users[0].0, IdbKey::int(1));
        assert_eq!(rust_users[1].0, IdbKey::int(2));
        assert_eq!(
            tx.index_count("users", "by_tag", Some(&rust_range)).unwrap(),
            2
        );
        tx.commit().unwrap();

        // Updating user 1's email removes stale index entry
        {
            let mut tx = db
                .transaction(&["users"], TransactionMode::ReadWrite)
                .unwrap();
            tx.put(
                "users",
                Some(IdbKey::int(1)),
                IdbRecord::from_text("Alice New")
                    .with_index_key("email", IdbKey::string("alice2@example.com")),
            )
            .unwrap();
            assert!(tx
                .index_get("users", "by_email", &IdbKey::string("alice@example.com"))
                .unwrap()
                .is_none());
            assert_eq!(
                tx.index_get("users", "by_email", &IdbKey::string("alice2@example.com"))
                    .unwrap()
                    .unwrap()
                    .payload,
                b"Alice New"
            );
            tx.commit().unwrap();
        }
    }
}
