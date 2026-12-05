// SPDX-License-Identifier: GPL-3.0-only
//! Content-addressed incremental build artifact cache.
//!
//! Computes deterministic canonical SHA-256 input-graph fingerprints over
//! `(compiler_version, target_triple, flags, sorted_source_hashes, sorted_dep_fingerprints)`,
//! stores build artifacts under a bounded byte budget with LRU eviction, tracks hit/miss and
//! bytes-saved telemetry, and verifies stored payload digests on every read.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

/// Domain separator for canonical build fingerprints.
pub const FINGERPRINT_DOMAIN: &[u8] = b"SexPkg build-cache fingerprint v1\0";

/// Computes the SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Deterministic SHA-256 fingerprint of a build target's canonical input graph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BuildFingerprint(pub [u8; 32]);

/// Inputs that uniquely determine a compiled build artifact.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuildInputs {
    pub compiler_version: String,
    pub target_triple: String,
    pub flags: Vec<String>,
    /// Pairs of `(source_path, sha256_digest)`. Order-independent: sorted canonically when hashed.
    pub source_hashes: Vec<(String, [u8; 32])>,
    /// Fingerprints of transitive dependencies. Order-independent: sorted canonically when hashed.
    pub dep_fingerprints: Vec<BuildFingerprint>,
}

fn update_len_prefixed(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}

impl BuildFingerprint {
    /// Returns the raw 32-byte digest.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Formats the fingerprint as 64 lowercase hex characters.
    pub fn to_hex(&self) -> String {
        crate::hex(&self.0)
    }

    /// Parses a 64-character hex fingerprint.
    pub fn from_hex(s: &str) -> Option<Self> {
        crate::unhex::<32>(s.as_bytes()).map(Self)
    }

    /// Computes a canonical SHA-256 fingerprint from structured [`BuildInputs`].
    pub fn compute(inputs: &BuildInputs) -> Self {
        let mut h = Sha256::new();
        h.update(FINGERPRINT_DOMAIN);

        update_len_prefixed(&mut h, inputs.compiler_version.as_bytes());
        update_len_prefixed(&mut h, inputs.target_triple.as_bytes());

        // Compiler flag order can change codegen/linking semantics, so preserve order.
        h.update((inputs.flags.len() as u64).to_le_bytes());
        for flag in &inputs.flags {
            update_len_prefixed(&mut h, flag.as_bytes());
        }

        // Source hashes are sorted canonically by `(path, digest)` for determinism.
        let mut sorted_sources: Vec<(&str, [u8; 32])> = inputs
            .source_hashes
            .iter()
            .map(|(p, d)| (p.as_str(), *d))
            .collect();
        sorted_sources.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(&b.1)));
        h.update((sorted_sources.len() as u64).to_le_bytes());
        for (path, digest) in sorted_sources {
            update_len_prefixed(&mut h, path.as_bytes());
            h.update(digest);
        }

        // Dependency fingerprints are sorted canonically for determinism.
        let mut sorted_deps: Vec<[u8; 32]> =
            inputs.dep_fingerprints.iter().map(|fp| fp.0).collect();
        sorted_deps.sort_unstable();
        h.update((sorted_deps.len() as u64).to_le_bytes());
        for dep in sorted_deps {
            h.update(dep);
        }

        let digest = h.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        Self(out)
    }

    /// Convenience helper to compute a fingerprint directly from borrowed slices.
    pub fn from_parts(
        compiler_version: &str,
        target_triple: &str,
        flags: &[&str],
        source_hashes: &[(&str, [u8; 32])],
        dep_fingerprints: &[BuildFingerprint],
    ) -> Self {
        let inputs = BuildInputs {
            compiler_version: String::from(compiler_version),
            target_triple: String::from(target_triple),
            flags: flags.iter().map(|&f| String::from(f)).collect(),
            source_hashes: source_hashes
                .iter()
                .map(|&(p, d)| (String::from(p), d))
                .collect(),
            dep_fingerprints: dep_fingerprints.to_vec(),
        };
        Self::compute(&inputs)
    }
}

/// A single build artifact stored in [`BuildArtifactCache`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedArtifact {
    pub fingerprint: BuildFingerprint,
    pub payload_sha256: [u8; 32],
    pub payload: Vec<u8>,
    pub metadata: String,
    pub last_access_tick: u64,
}

impl CachedArtifact {
    /// Creates a new artifact entry and computes its payload SHA-256 digest.
    pub fn new(
        fingerprint: BuildFingerprint,
        payload: Vec<u8>,
        metadata: impl Into<String>,
    ) -> Self {
        let payload_sha256 = sha256(&payload);
        Self {
            fingerprint,
            payload_sha256,
            payload,
            metadata: metadata.into(),
            last_access_tick: 0,
        }
    }

    /// Verifies that `payload` still matches `payload_sha256`.
    pub fn verify_integrity(&self) -> bool {
        sha256(&self.payload) == self.payload_sha256
    }

    /// Size of the stored artifact payload in bytes.
    pub fn size_bytes(&self) -> usize {
        self.payload.len()
    }
}

/// Errors returned by [`BuildArtifactCache`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheError {
    /// The artifact alone is larger than the cache's total byte budget.
    ExceedsBudget {
        artifact_bytes: usize,
        max_bytes: usize,
    },
    /// The stored payload digest did not match its recorded SHA-256 on read.
    IntegrityMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
}

/// Telemetry snapshot for [`BuildArtifactCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub corruptions_detected: u64,
    pub bytes_saved: u64,
    pub current_bytes: usize,
    pub max_bytes: usize,
    pub entry_count: usize,
}

impl CacheStats {
    /// Returns the hit ratio in `0.0..=1.0`, or `0.0` if no lookups have occurred.
    pub fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }
}

/// Bounded byte-budget, content-addressed LRU build artifact cache.
#[derive(Clone, Debug)]
pub struct BuildArtifactCache {
    entries: BTreeMap<BuildFingerprint, CachedArtifact>,
    max_bytes: usize,
    current_bytes: usize,
    clock: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
    corruptions_detected: u64,
    bytes_saved: u64,
}

impl BuildArtifactCache {
    /// Creates an empty cache with a maximum payload budget of `max_bytes`.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            max_bytes,
            current_bytes: 0,
            clock: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
            corruptions_detected: 0,
            bytes_saved: 0,
        }
    }

    /// Inserts or replaces an artifact under `fingerprint`, evicting LRU entries as needed
    /// to stay within `max_bytes`. Returns the number of evicted entries.
    pub fn put(
        &mut self,
        fingerprint: BuildFingerprint,
        payload: Vec<u8>,
        metadata: impl Into<String>,
    ) -> Result<usize, CacheError> {
        let needed = payload.len();
        if needed > self.max_bytes {
            return Err(CacheError::ExceedsBudget {
                artifact_bytes: needed,
                max_bytes: self.max_bytes,
            });
        }

        if let Some(old) = self.entries.remove(&fingerprint) {
            self.current_bytes = self.current_bytes.saturating_sub(old.payload.len());
        }

        let mut evicted = 0usize;
        while self.current_bytes.saturating_add(needed) > self.max_bytes {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(fp, art)| (art.last_access_tick, **fp))
                .map(|(fp, _)| *fp);
            match victim {
                Some(key) => {
                    if let Some(removed) = self.entries.remove(&key) {
                        self.current_bytes =
                            self.current_bytes.saturating_sub(removed.payload.len());
                        self.evictions += 1;
                        evicted += 1;
                    }
                }
                None => break,
            }
        }

        self.clock += 1;
        let mut artifact = CachedArtifact::new(fingerprint, payload, metadata);
        artifact.last_access_tick = self.clock;
        self.current_bytes += artifact.payload.len();
        self.entries.insert(fingerprint, artifact);
        Ok(evicted)
    }

    /// Retrieves a cached artifact, verifying its payload SHA-256 digest before returning it.
    ///
    /// On tamper/corruption detection, the corrupted entry is purged from the cache and
    /// `Err(CacheError::IntegrityMismatch { .. })` is returned.
    pub fn get(
        &mut self,
        fingerprint: &BuildFingerprint,
    ) -> Result<Option<&CachedArtifact>, CacheError> {
        let check = match self.entries.get(fingerprint) {
            None => {
                self.misses += 1;
                return Ok(None);
            }
            Some(entry) => {
                let actual = sha256(&entry.payload);
                if actual != entry.payload_sha256 {
                    Err((entry.payload_sha256, actual))
                } else {
                    Ok(entry.payload.len())
                }
            }
        };

        match check {
            Err((expected, actual)) => {
                if let Some(removed) = self.entries.remove(fingerprint) {
                    self.current_bytes = self.current_bytes.saturating_sub(removed.payload.len());
                }
                self.corruptions_detected += 1;
                self.misses += 1;
                Err(CacheError::IntegrityMismatch { expected, actual })
            }
            Ok(len) => {
                self.clock += 1;
                self.hits += 1;
                self.bytes_saved += len as u64;
                let entry = self
                    .entries
                    .get_mut(fingerprint)
                    .expect("entry verified present");
                entry.last_access_tick = self.clock;
                Ok(Some(&*entry))
            }
        }
    }

    /// Non-mutating check for whether `fingerprint` is currently present in the cache.
    pub fn contains(&self, fingerprint: &BuildFingerprint) -> bool {
        self.entries.contains_key(fingerprint)
    }

    /// Removes a specific entry from the cache, returning it if present.
    pub fn remove(&mut self, fingerprint: &BuildFingerprint) -> Option<CachedArtifact> {
        let removed = self.entries.remove(fingerprint)?;
        self.current_bytes = self.current_bytes.saturating_sub(removed.payload.len());
        Some(removed)
    }

    /// Clears all cached entries while preserving cumulative telemetry counters.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.current_bytes = 0;
    }

    /// Returns a snapshot of cache usage and telemetry.
    pub fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            corruptions_detected: self.corruptions_detected,
            bytes_saved: self.bytes_saved,
            current_bytes: self.current_bytes,
            max_bytes: self.max_bytes,
            entry_count: self.entries.len(),
        }
    }

    #[cfg(test)]
    pub(crate) fn entry_mut(
        &mut self,
        fingerprint: &BuildFingerprint,
    ) -> Option<&mut CachedArtifact> {
        self.entries.get_mut(fingerprint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn fingerprint_is_deterministic_and_order_independent_for_sources_and_deps() {
        let s1 = sha256(b"fn main() {}");
        let s2 = sha256(b"pub fn helper() -> u32 { 42 }");
        let d1 = BuildFingerprint(sha256(b"dep-alpha"));
        let d2 = BuildFingerprint(sha256(b"dep-beta"));

        let fp_a = BuildFingerprint::from_parts(
            "rustc 1.85.0",
            "x86_64-unknown-sexos",
            &["-C", "opt-level=3"],
            &[("src/main.rs", s1), ("src/helper.rs", s2)],
            &[d1, d2],
        );
        let fp_b = BuildFingerprint::from_parts(
            "rustc 1.85.0",
            "x86_64-unknown-sexos",
            &["-C", "opt-level=3"],
            &[("src/helper.rs", s2), ("src/main.rs", s1)],
            &[d2, d1],
        );
        assert_eq!(fp_a, fp_b);
        assert_eq!(BuildFingerprint::from_hex(&fp_a.to_hex()), Some(fp_a));
    }

    #[test]
    fn fingerprint_is_sensitive_to_every_input_axis() {
        let s1 = sha256(b"fn a() {}");
        let d1 = BuildFingerprint(sha256(b"dep-1"));

        let base = BuildFingerprint::from_parts(
            "rustc 1.85.0",
            "x86_64-unknown-sexos",
            &["-C", "opt-level=2"],
            &[("src/lib.rs", s1)],
            &[d1],
        );
        let diff_compiler = BuildFingerprint::from_parts(
            "rustc 1.86.0",
            "x86_64-unknown-sexos",
            &["-C", "opt-level=2"],
            &[("src/lib.rs", s1)],
            &[d1],
        );
        let diff_target = BuildFingerprint::from_parts(
            "rustc 1.85.0",
            "aarch64-unknown-sexos",
            &["-C", "opt-level=2"],
            &[("src/lib.rs", s1)],
            &[d1],
        );
        let diff_flags = BuildFingerprint::from_parts(
            "rustc 1.85.0",
            "x86_64-unknown-sexos",
            &["-C", "opt-level=3"],
            &[("src/lib.rs", s1)],
            &[d1],
        );
        let diff_source = BuildFingerprint::from_parts(
            "rustc 1.85.0",
            "x86_64-unknown-sexos",
            &["-C", "opt-level=2"],
            &[("src/lib.rs", sha256(b"fn a() { 1 }"))],
            &[d1],
        );
        let diff_dep = BuildFingerprint::from_parts(
            "rustc 1.85.0",
            "x86_64-unknown-sexos",
            &["-C", "opt-level=2"],
            &[("src/lib.rs", s1)],
            &[BuildFingerprint(sha256(b"dep-2"))],
        );

        for other in [
            diff_compiler,
            diff_target,
            diff_flags,
            diff_source,
            diff_dep,
        ] {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn lru_byte_budget_eviction_and_telemetry() {
        let mut cache = BuildArtifactCache::new(100);
        let fp1 = BuildFingerprint(sha256(b"art-1"));
        let fp2 = BuildFingerprint(sha256(b"art-2"));
        let fp3 = BuildFingerprint(sha256(b"art-3"));

        assert_eq!(cache.put(fp1, vec![1u8; 40], "crate-a.rlib"), Ok(0));
        assert_eq!(cache.put(fp2, vec![2u8; 40], "crate-b.rlib"), Ok(0));
        assert_eq!(cache.stats().current_bytes, 80);

        // Touch fp1 so fp2 becomes the least-recently-used entry.
        let hit = cache.get(&fp1).unwrap().expect("fp1 should hit");
        assert_eq!(hit.payload.len(), 40);
        assert_eq!(hit.metadata, "crate-a.rlib");

        // Inserting 50 bytes requires evicting fp2 (40 bytes) so 40 + 50 = 90 <= 100.
        assert_eq!(cache.put(fp3, vec![3u8; 50], "crate-c.rlib"), Ok(1));
        assert!(cache.contains(&fp1));
        assert!(!cache.contains(&fp2));
        assert!(cache.contains(&fp3));

        // Miss on evicted fp2.
        assert_eq!(cache.get(&fp2), Ok(None));

        // Artifact exceeding total budget is rejected without evicting existing entries.
        let oversized = BuildFingerprint(sha256(b"huge"));
        assert_eq!(
            cache.put(oversized, vec![9u8; 101], "huge.rlib"),
            Err(CacheError::ExceedsBudget {
                artifact_bytes: 101,
                max_bytes: 100
            })
        );

        let stats = cache.stats();
        assert_eq!(stats.hits, 1);
        assert_eq!(stats.misses, 1);
        assert_eq!(stats.evictions, 1);
        assert_eq!(stats.bytes_saved, 40);
        assert_eq!(stats.current_bytes, 90);
        assert_eq!(stats.entry_count, 2);
        assert!((stats.hit_rate() - 0.5).abs() < 1e-9);
    }

    #[test]
    fn corrupted_artifact_is_rejected_and_purged() {
        let mut cache = BuildArtifactCache::new(256);
        let fp = BuildFingerprint(sha256(b"tamper-target"));
        let payload = b"compiled-elf-bytes-0123456789".to_vec();
        let expected = sha256(&payload);

        cache.put(fp, payload, "bin/app").unwrap();

        // Simulate silent bit-flip / tampering in cache storage.
        let entry = cache.entry_mut(&fp).expect("entry present");
        entry.payload[5] ^= 0xff;
        let actual = sha256(&entry.payload);
        assert!(!entry.verify_integrity());

        assert_eq!(
            cache.get(&fp),
            Err(CacheError::IntegrityMismatch { expected, actual })
        );
        // Entry must be purged and telemetry updated.
        assert!(!cache.contains(&fp));
        let stats = cache.stats();
        assert_eq!(stats.corruptions_detected, 1);
        assert_eq!(stats.current_bytes, 0);
        assert_eq!(stats.entry_count, 0);
        assert_eq!(stats.hits, 0);
        assert_eq!(stats.misses, 1);
    }

    #[test]
    fn replacing_existing_fingerprint_updates_budget_without_leaking_bytes() {
        let mut cache = BuildArtifactCache::new(64);
        let fp = BuildFingerprint(sha256(b"replaceable"));

        assert_eq!(cache.put(fp, vec![0xaa; 50], "v1"), Ok(0));
        assert_eq!(cache.stats().current_bytes, 50);

        // Replacing same key with 60 bytes succeeds inside 64-byte budget with 0 evictions.
        assert_eq!(cache.put(fp, vec![0xbb; 60], "v2"), Ok(0));
        assert_eq!(cache.stats().current_bytes, 60);
        assert_eq!(cache.stats().entry_count, 1);
        assert_eq!(cache.stats().evictions, 0);

        let hit = cache.get(&fp).unwrap().expect("updated entry present");
        assert_eq!(hit.metadata, "v2");
        assert_eq!(hit.payload.len(), 60);
    }
}
