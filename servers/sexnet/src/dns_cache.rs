// SPDX-License-Identifier: GPL-3.0-only
//! Fixed-capacity, `no_std`, TTL-respecting DNS response cache for `sexnet`.
//!
//! - Zero heap allocations: fixed array of [`CAPACITY`] entries with FNV-1a
//!   hashed O(1) lookup (4-way set-associative across 16 buckets = 64 entries)
//!   and per-bucket LRU eviction.
//! - Case-insensitive ASCII hostname matching with trailing-dot normalization.
//! - Tracks IPv4 (`A`) and IPv6 (`AAAA`) answers as well as negative results
//!   (NXDOMAIN / NODATA) with bounded TTLs.
//! - Strictly respects TTL expiry against monotonic ticks (`1000 ticks/sec`
//!   nominal) and flushes all entries on clock rollback so stale records can
//!   never be resurrected.

/// Number of cache buckets (power of two).
const BUCKETS: usize = 16;
/// Associativity per bucket (4-way LRU).
const WAYS: usize = 4;
/// Total cached hostnames (`16 * 4 = 64`).
pub const CAPACITY: usize = BUCKETS * WAYS;
/// Maximum DNS hostname length per RFC 1035.
pub const MAX_HOST_LEN: usize = 253;
/// Nominal LAPIC tick cadence in ticks per second.
pub const TICKS_PER_SECOND: u64 = 1000;
/// Minimum positive TTL accepted (seconds). A 0-second TTL is not cached.
pub const MIN_TTL_SECS: u32 = 1;
/// Maximum positive TTL retained (1 hour).
pub const MAX_TTL_SECS: u32 = 3600;
/// Default positive TTL when an upstream path does not surface an explicit TTL (60 s).
pub const DEFAULT_POSITIVE_TTL_SECS: u32 = 60;
/// Bounded negative-cache TTL (30 s).
pub const DEFAULT_NEGATIVE_TTL_SECS: u32 = 30;

/// Cached IPv4/IPv6 answers for a hostname.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CachedAnswers {
    pub v4: Option<[u8; 4]>,
    pub v6: Option<[u8; 16]>,
}

impl CachedAnswers {
    pub const NEGATIVE: Self = Self { v4: None, v6: None };

    #[inline]
    pub const fn is_negative(&self) -> bool {
        self.v4.is_none() && self.v6.is_none()
    }
}

/// Diagnostic counters for [`DnsCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DnsCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub expirations: u64,
    pub evictions: u64,
    pub inserts: u64,
    pub rollbacks: u64,
    pub entries: usize,
}

#[derive(Clone, Copy)]
struct Entry {
    valid: bool,
    hash: u64,
    host: [u8; MAX_HOST_LEN],
    host_len: u8,
    /// True if IPv6 (`AAAA`) was queried when populating this entry.
    queried_v6: bool,
    answers: CachedAnswers,
    observed_tick: u64,
    expires_tick: u64,
    last_used: u64,
}

impl Entry {
    const EMPTY: Self = Self {
        valid: false,
        hash: 0,
        host: [0; MAX_HOST_LEN],
        host_len: 0,
        queried_v6: false,
        answers: CachedAnswers::NEGATIVE,
        observed_tick: 0,
        expires_tick: 0,
        last_used: 0,
    };

    #[inline]
    fn is_expired(&self, now: u64) -> bool {
        now < self.observed_tick || now >= self.expires_tick
    }
}

/// Normalizes a hostname by trimming a single trailing `.` and validating length.
#[inline]
fn normalize_host(raw: &[u8]) -> Option<&[u8]> {
    let trimmed = if raw.last() == Some(&b'.') {
        &raw[..raw.len() - 1]
    } else {
        raw
    };
    if trimmed.is_empty() || trimmed.len() > MAX_HOST_LEN {
        return None;
    }
    Some(trimmed)
}

/// Case-insensitive ASCII FNV-1a 64-bit hash.
#[inline]
fn hash_host(host: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in host {
        h ^= b.to_ascii_lowercase() as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[inline]
fn eq_ignore_ascii_case(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

/// Fixed-capacity 4-way set-associative TTL-respecting DNS response cache.
pub struct DnsCache {
    buckets: [[Entry; WAYS]; BUCKETS],
    last_clock: u64,
    use_seq: u64,
    entries: usize,
    stats: DnsCacheStats,
}

impl DnsCache {
    /// Creates an empty cache with zero heap allocation.
    pub const fn new() -> Self {
        Self {
            buckets: [[Entry::EMPTY; WAYS]; BUCKETS],
            last_clock: 0,
            use_seq: 0,
            entries: 0,
            stats: DnsCacheStats {
                hits: 0,
                misses: 0,
                expirations: 0,
                evictions: 0,
                inserts: 0,
                rollbacks: 0,
                entries: 0,
            },
        }
    }

    /// Clears all cached entries (e.g. on link change / network reset).
    pub fn clear(&mut self) {
        for bucket in self.buckets.iter_mut() {
            for slot in bucket.iter_mut() {
                slot.valid = false;
            }
        }
        self.entries = 0;
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries
    }

    #[inline]
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.entries == 0
    }

    #[inline]
    pub fn stats(&self) -> DnsCacheStats {
        DnsCacheStats {
            entries: self.entries,
            ..self.stats
        }
    }

    #[inline]
    fn check_clock(&mut self, now: u64) -> bool {
        if now < self.last_clock {
            self.clear();
            self.last_clock = now;
            self.stats.rollbacks = self.stats.rollbacks.saturating_add(1);
            return false;
        }
        self.last_clock = now;
        true
    }

    /// Looks up `host` at tick `now`.
    ///
    /// When `need_v6` is `true`, an entry populated only for IPv4 (`queried_v6 == false`)
    /// is treated as a miss so the caller can fetch AAAA records.
    pub fn lookup(&mut self, raw_host: &[u8], need_v6: bool, now: u64) -> Option<CachedAnswers> {
        if !self.check_clock(now) {
            self.stats.misses = self.stats.misses.saturating_add(1);
            return None;
        }
        let Some(host) = normalize_host(raw_host) else {
            self.stats.misses = self.stats.misses.saturating_add(1);
            return None;
        };
        let hash = hash_host(host);
        let bidx = (hash as usize) & (BUCKETS - 1);
        let bucket = &mut self.buckets[bidx];

        for slot in bucket.iter_mut() {
            if !slot.valid {
                continue;
            }
            if slot.is_expired(now) {
                slot.valid = false;
                self.entries = self.entries.saturating_sub(1);
                self.stats.expirations = self.stats.expirations.saturating_add(1);
                continue;
            }
            if slot.hash == hash
                && eq_ignore_ascii_case(&slot.host[..slot.host_len as usize], host)
            {
                if need_v6 && !slot.queried_v6 {
                    self.stats.misses = self.stats.misses.saturating_add(1);
                    return None;
                }
                self.use_seq = self.use_seq.saturating_add(1);
                slot.last_used = self.use_seq;
                self.stats.hits = self.stats.hits.saturating_add(1);
                return Some(slot.answers);
            }
        }

        self.stats.misses = self.stats.misses.saturating_add(1);
        None
    }

    /// Inserts or updates a DNS response with TTL `ttl_secs` (clamped to `[MIN_TTL_SECS, MAX_TTL_SECS]`).
    ///
    /// Entries with `ttl_secs == 0` are not cached per RFC 1035.
    pub fn insert(
        &mut self,
        raw_host: &[u8],
        queried_v6: bool,
        answers: CachedAnswers,
        ttl_secs: u32,
        now: u64,
    ) -> bool {
        let _ = self.check_clock(now);
        if ttl_secs == 0 {
            return false;
        }
        let Some(host) = normalize_host(raw_host) else {
            return false;
        };
        let clamped_ttl = if answers.is_negative() {
            ttl_secs.clamp(MIN_TTL_SECS, DEFAULT_NEGATIVE_TTL_SECS)
        } else {
            ttl_secs.clamp(MIN_TTL_SECS, MAX_TTL_SECS)
        };
        let Some(lifetime_ticks) = u64::from(clamped_ttl).checked_mul(TICKS_PER_SECOND) else {
            return false;
        };
        let Some(expires_tick) = now.checked_add(lifetime_ticks) else {
            return false;
        };

        let hash = hash_host(host);
        let bidx = (hash as usize) & (BUCKETS - 1);
        let bucket = &mut self.buckets[bidx];

        let mut target_way: Option<usize> = None;
        let mut free_way: Option<usize> = None;
        let mut lru_way: usize = 0;
        let mut lru_seq: u64 = u64::MAX;

        for (w, slot) in bucket.iter_mut().enumerate() {
            if slot.valid && slot.is_expired(now) {
                slot.valid = false;
                self.entries = self.entries.saturating_sub(1);
                self.stats.expirations = self.stats.expirations.saturating_add(1);
            }
            if !slot.valid {
                if free_way.is_none() {
                    free_way = Some(w);
                }
                continue;
            }
            if slot.hash == hash
                && eq_ignore_ascii_case(&slot.host[..slot.host_len as usize], host)
            {
                target_way = Some(w);
                break;
            }
            if slot.last_used < lru_seq {
                lru_seq = slot.last_used;
                lru_way = w;
            }
        }

        let (way, replacing_existing, evicted) = match target_way {
            Some(w) => (w, true, false),
            None => match free_way {
                Some(w) => (w, false, false),
                None => (lru_way, false, true),
            },
        };

        let slot = &mut bucket[way];
        self.use_seq = self.use_seq.saturating_add(1);

        // Preserve existing v4/v6 record if updating with a narrower positive query.
        let merged_answers = if replacing_existing && !answers.is_negative() {
            CachedAnswers {
                v4: answers.v4.or(slot.answers.v4),
                v6: answers.v6.or(slot.answers.v6),
            }
        } else {
            answers
        };
        let merged_v6 = if replacing_existing && !answers.is_negative() {
            slot.queried_v6 || queried_v6
        } else {
            queried_v6
        };
        // A family carried over from the older answer keeps that answer's
        // expiry: a fresh A answer must not extend a stale AAAA (or a cached
        // "no AAAA") past its own TTL.
        let carried = replacing_existing
            && !answers.is_negative()
            && ((answers.v4.is_none() && slot.answers.v4.is_some())
                || (answers.v6.is_none() && (slot.answers.v6.is_some() || slot.queried_v6)));
        let expires_tick = if carried { expires_tick.min(slot.expires_tick) } else { expires_tick };

        slot.valid = true;
        slot.hash = hash;
        slot.host[..host.len()].copy_from_slice(host);
        slot.host_len = host.len() as u8;
        slot.queried_v6 = merged_v6;
        slot.answers = merged_answers;
        slot.observed_tick = now;
        slot.expires_tick = expires_tick;
        slot.last_used = self.use_seq;

        if !replacing_existing && !evicted {
            self.entries += 1;
        }
        if evicted {
            self.stats.evictions = self.stats.evictions.saturating_add(1);
        }
        self.stats.inserts = self.stats.inserts.saturating_add(1);
        true
    }

    /// Actively sweeps expired entries at tick `now`.
    #[allow(dead_code)]
    pub fn purge_expired(&mut self, now: u64) -> usize {
        if !self.check_clock(now) {
            return 0;
        }
        let mut purged = 0usize;
        for bucket in self.buckets.iter_mut() {
            for slot in bucket.iter_mut() {
                if slot.valid && slot.is_expired(now) {
                    slot.valid = false;
                    self.entries = self.entries.saturating_sub(1);
                    self.stats.expirations = self.stats.expirations.saturating_add(1);
                    purged += 1;
                }
            }
        }
        purged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_miss_case_insensitive_and_trailing_dot() {
        let mut cache = DnsCache::new();
        assert!(cache.is_empty());
        assert_eq!(cache.lookup(b"example.com", false, 100), None);
        assert_eq!(cache.stats().misses, 1);

        let ans = CachedAnswers {
            v4: Some([93, 184, 216, 34]),
            v6: None,
        };
        assert!(cache.insert(b"Example.COM.", false, ans, 60, 100));
        assert_eq!(cache.len(), 1);

        assert_eq!(cache.lookup(b"example.com", false, 150), Some(ans));
        assert_eq!(cache.lookup(b"EXAMPLE.COM.", false, 200), Some(ans));
        // v4-only entry must miss when caller asks for v6 (`need_v6 = true`).
        assert_eq!(cache.lookup(b"example.com", true, 250), None);
        assert_eq!(cache.stats().hits, 2);
        assert_eq!(cache.stats().misses, 2);
    }

    #[test]
    fn ttl_expiry_zero_ttl_and_max_clamp() {
        let mut cache = DnsCache::new();
        let ans = CachedAnswers {
            v4: Some([1, 1, 1, 1]),
            v6: None,
        };
        // TTL 0 must not be cached.
        assert!(!cache.insert(b"zero.test", false, ans, 0, 1000));
        assert_eq!(cache.lookup(b"zero.test", false, 1000), None);

        // 5-second TTL expires at tick 1000 + 5000 = 6000.
        assert!(cache.insert(b"short.test", false, ans, 5, 1000));
        assert_eq!(cache.lookup(b"short.test", false, 5999), Some(ans));
        assert_eq!(cache.lookup(b"short.test", false, 6000), None);
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.stats().expirations, 1);

        // Huge TTL is clamped to MAX_TTL_SECS (3600s = 3_600_000 ticks).
        assert!(cache.insert(b"long.test", false, ans, u32::MAX, 10_000));
        assert_eq!(
            cache.lookup(b"long.test", false, 10_000 + u64::from(MAX_TTL_SECS) * TICKS_PER_SECOND - 1),
            Some(ans)
        );
        assert_eq!(
            cache.lookup(b"long.test", false, 10_000 + u64::from(MAX_TTL_SECS) * TICKS_PER_SECOND),
            None
        );
    }

    #[test]
    fn merged_family_keeps_its_own_expiry() {
        let mut cache = DnsCache::new();
        let v6 = CachedAnswers { v4: None, v6: Some([0x20, 1, 0xd, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]) };
        assert!(cache.insert(b"dual.test", true, v6, 1, 0));
        let v4 = CachedAnswers { v4: Some([192, 0, 2, 1]), v6: None };
        assert!(cache.insert(b"dual.test", false, v4, 3600, 500));
        // Both answers are served while the AAAA is still fresh...
        assert_eq!(
            cache.lookup(b"dual.test", true, 900),
            Some(CachedAnswers { v4: v4.v4, v6: v6.v6 })
        );
        // ...but the long A TTL must not keep the 1-second AAAA alive.
        assert_eq!(cache.lookup(b"dual.test", true, 1500), None);
    }

    #[test]
    fn negative_cache_and_clock_rollback_flush() {
        let mut cache = DnsCache::new();
        assert!(cache.insert(b"nx.invalid", true, CachedAnswers::NEGATIVE, 300, 500));
        // Negative TTL is clamped to DEFAULT_NEGATIVE_TTL_SECS (30s).
        assert_eq!(
            cache.lookup(b"nx.invalid", true, 500 + 29_999),
            Some(CachedAnswers::NEGATIVE)
        );
        assert_eq!(cache.lookup(b"nx.invalid", true, 500 + 30_000), None);

        // Clock rollback flushes all cached entries and never resurrects them.
        let ans = CachedAnswers {
            v4: Some([8, 8, 8, 8]),
            v6: None,
        };
        assert!(cache.insert(b"dns.google", false, ans, 60, 50_000));
        assert_eq!(cache.lookup(b"dns.google", false, 50_100), Some(ans));
        assert_eq!(cache.lookup(b"dns.google", false, 49_999), None);
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.stats().rollbacks, 1);
        // Even after clock moves forward again, entry stays gone.
        assert_eq!(cache.lookup(b"dns.google", false, 50_200), None);
    }

    #[test]
    fn lru_eviction_under_bucket_pressure() {
        let mut cache = DnsCache::new();
        // Insert more than CAPACITY distinct hostnames to force bucket LRU evictions.
        for i in 0..(CAPACITY * 2) {
            let name = format!("host-{i}.example.test");
            let ans = CachedAnswers {
                v4: Some([10, 0, (i >> 8) as u8, (i & 0xFF) as u8]),
                v6: None,
            };
            assert!(cache.insert(name.as_bytes(), false, ans, 60, 1000));
        }
        assert!(cache.len() <= CAPACITY);
        assert!(cache.stats().evictions > 0);
    }
}
