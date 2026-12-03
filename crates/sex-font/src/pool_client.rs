// SPDX-License-Identifier: GPL-3.0-only
//! Application-side zero-copy client for the [`SharedFontPool`] (`SXFP` v1).
//!
//! Apps migrating off megabytes of statically embedded TTF slices bind a
//! [`FontPoolClient`] to an optional mapped read-only [`SharedFontPool`] region
//! (verified via its `SXFP` header + FNV-1a table checksum). Every lookup of
//! `(family_name, weight, italic)` returns a zero-copy `&'a [u8]` directly from
//! the shared pool when present, or seamlessly falls back to the app's embedded
//! slice when the pool is unmapped or lacks the requested face — while tracking
//! [`PoolStats`] (`pool_hits`, `fallback_hits`, `bytes_saved`).

#![forbid(unsafe_code)]

use core::cell::Cell;

use crate::shared_pool::{family_hash, PoolError, SharedFontPool};
use crate::{Font, Weight};

/// Runtime accounting for [`FontPoolClient`] lookups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolStats {
    /// Lookups satisfied zero-copy from the mapped [`SharedFontPool`].
    pub pool_hits: u64,
    /// Lookups satisfied by the caller's embedded fallback slice.
    pub fallback_hits: u64,
    /// Cumulative font payload bytes served from the shared pool instead of
    /// private per-app static copies.
    pub bytes_saved: u64,
}

impl PoolStats {
    /// Total number of lookups recorded (`pool_hits + fallback_hits`).
    pub const fn total_lookups(&self) -> u64 {
        self.pool_hits.saturating_add(self.fallback_hits)
    }

    /// Fraction of lookups served from the shared pool in `[0.0, 1.0]`.
    pub fn hit_rate(&self) -> f32 {
        let total = self.total_lookups();
        if total == 0 {
            0.0
        } else {
            self.pool_hits as f32 / total as f32
        }
    }
}

/// Origin of a font face returned by [`FontPoolClient`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveSource {
    /// Exact `(family, weight, italic)` match served zero-copy from the shared pool.
    SharedPool,
    /// Closest weight/slant match in the same family served zero-copy from the shared pool.
    SharedPoolNearest,
    /// Served from the caller's embedded fallback slice.
    Fallback,
}

/// Result of resolving a font face through [`FontPoolClient`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedFace<'a> {
    /// Zero-copy font bytes (either inside the shared pool or the fallback slice).
    pub bytes: &'a [u8],
    /// Where the bytes came from.
    pub source: ResolveSource,
    /// OpenType `OS/2` weight class of the resolved face.
    pub weight: u16,
    /// Whether the resolved face is italic / oblique.
    pub italic: bool,
}

impl<'a> ResolvedFace<'a> {
    /// Returns `true` if this face was served zero-copy from the shared pool.
    pub const fn from_pool(&self) -> bool {
        matches!(
            self.source,
            ResolveSource::SharedPool | ResolveSource::SharedPoolNearest
        )
    }

    /// Parses the resolved bytes into a [`Font`] without copying.
    pub fn as_font(&self) -> Option<Font<'a>> {
        Font::new(self.bytes)
    }
}

/// Zero-copy, `#![no_std]` client binding an app to an optional [`SharedFontPool`].
///
/// Uses interior [`Cell`] counters so callers can share `&FontPoolClient<'a>`
/// across read-only rendering paths while still collecting [`PoolStats`].
#[derive(Clone, Debug)]
pub struct FontPoolClient<'a> {
    pool: Option<SharedFontPool<'a>>,
    last_bind_error: Option<PoolError>,
    stats: Cell<PoolStats>,
}

impl<'a> Default for FontPoolClient<'a> {
    fn default() -> Self {
        Self::unmapped()
    }
}

impl<'a> FontPoolClient<'a> {
    /// Creates an unmapped client that always serves caller fallback slices.
    pub const fn unmapped() -> Self {
        Self {
            pool: None,
            last_bind_error: None,
            stats: Cell::new(PoolStats {
                pool_hits: 0,
                fallback_hits: 0,
                bytes_saved: 0,
            }),
        }
    }

    /// Binds an already-validated [`SharedFontPool`].
    pub const fn from_pool(pool: SharedFontPool<'a>) -> Self {
        Self {
            pool: Some(pool),
            last_bind_error: None,
            stats: Cell::new(PoolStats {
                pool_hits: 0,
                fallback_hits: 0,
                bytes_saved: 0,
            }),
        }
    }

    /// Validates an `SXFP` v1 region (header + FNV-1a table checksum + entry bounds)
    /// and binds it to a new client.
    pub fn bind_bytes(data: &'a [u8]) -> Result<Self, PoolError> {
        let pool = SharedFontPool::from_bytes(data)?;
        Ok(Self::from_pool(pool))
    }

    /// Validates header, FNV-1a table checksum, entry bounds, **and** every entry's
    /// payload hash before binding.
    pub fn bind_bytes_verified(data: &'a [u8]) -> Result<Self, PoolError> {
        let pool = SharedFontPool::from_bytes_verified(data)?;
        Ok(Self::from_pool(pool))
    }

    /// Best-effort startup binder: validates `data` when `Some`, or degrades cleanly
    /// to an unmapped fallback client if `data` is `None` or fails `SXFP` validation
    /// (recording the [`PoolError`] in [`Self::last_bind_error`]).
    pub fn try_bind_bytes(data: Option<&'a [u8]>) -> Self {
        match data {
            None => Self::unmapped(),
            Some(bytes) => match SharedFontPool::from_bytes(bytes) {
                Ok(pool) => Self::from_pool(pool),
                Err(err) => Self {
                    pool: None,
                    last_bind_error: Some(err),
                    stats: Cell::new(PoolStats {
                        pool_hits: 0,
                        fallback_hits: 0,
                        bytes_saved: 0,
                    }),
                },
            },
        }
    }

    /// Returns `true` when backed by a validated [`SharedFontPool`].
    pub const fn is_mapped(&self) -> bool {
        self.pool.is_some()
    }

    /// Returns the bound [`SharedFontPool`], if any.
    pub const fn pool(&self) -> Option<SharedFontPool<'a>> {
        self.pool
    }

    /// Returns the validation error from [`Self::try_bind_bytes`], if binding failed.
    pub const fn last_bind_error(&self) -> Option<PoolError> {
        self.last_bind_error
    }

    /// Returns a snapshot of the accumulated [`PoolStats`].
    pub fn stats(&self) -> PoolStats {
        self.stats.get()
    }

    /// Resets `pool_hits`, `fallback_hits`, and `bytes_saved` to zero.
    pub fn reset_stats(&self) {
        self.stats.set(PoolStats::default());
    }

    /// Resolves `(family_name, weight, italic)` zero-copy from the shared pool,
    /// falling back to `fallback` if unmapped or missing.
    pub fn resolve(
        &self,
        family_name: &str,
        weight: Weight,
        italic: bool,
        fallback: &'a [u8],
    ) -> ResolvedFace<'a> {
        self.resolve_by_hash(family_hash(family_name), weight.number(), italic, fallback)
    }

    /// Resolves `(family_hash, weight, italic)` zero-copy using a precomputed family hash
    /// (such as [`crate::FAMILY_GEIST_SANS`]) and numeric OpenType weight.
    pub fn resolve_by_hash(
        &self,
        hash: u64,
        weight: u16,
        italic: bool,
        fallback: &'a [u8],
    ) -> ResolvedFace<'a> {
        if let Some(pool) = self.pool {
            if let Some(bytes) = pool.get(hash, weight, italic) {
                self.record_pool_hit(bytes.len());
                return ResolvedFace {
                    bytes,
                    source: ResolveSource::SharedPool,
                    weight,
                    italic,
                };
            }
        }
        self.record_fallback_hit();
        ResolvedFace {
            bytes: fallback,
            source: ResolveSource::Fallback,
            weight,
            italic,
        }
    }

    /// Convenience wrapper returning only the resolved zero-copy byte slice.
    pub fn resolve_bytes(
        &self,
        family_name: &str,
        weight: Weight,
        italic: bool,
        fallback: &'a [u8],
    ) -> &'a [u8] {
        self.resolve(family_name, weight, italic, fallback).bytes
    }

    /// Resolves `(family_name, weight, italic)` and verifies the entry's payload
    /// `sha_or_fnv` checksum before returning it. If the payload checksum fails,
    /// falls back cleanly to `fallback` instead of serving corrupted font bytes.
    pub fn resolve_verified(
        &self,
        family_name: &str,
        weight: Weight,
        italic: bool,
        fallback: &'a [u8],
    ) -> ResolvedFace<'a> {
        let hash = family_hash(family_name);
        let weight_num = weight.number();
        if let Some(pool) = self.pool {
            if let Ok(Some(bytes)) = pool.get_verified(hash, weight_num, italic) {
                self.record_pool_hit(bytes.len());
                return ResolvedFace {
                    bytes,
                    source: ResolveSource::SharedPool,
                    weight: weight_num,
                    italic,
                };
            }
        }
        self.record_fallback_hit();
        ResolvedFace {
            bytes: fallback,
            source: ResolveSource::Fallback,
            weight: weight_num,
            italic,
        }
    }

    /// Resolves `(family_name, weight, italic)` preferring an exact match, then the
    /// closest weight/slant in the same family from the shared pool, and finally
    /// `fallback` if the pool is unmapped or lacks the family altogether.
    pub fn resolve_best(
        &self,
        family_name: &str,
        weight: Weight,
        italic: bool,
        fallback: &'a [u8],
    ) -> ResolvedFace<'a> {
        let hash = family_hash(family_name);
        let weight_num = weight.number();
        if let Some(pool) = self.pool {
            if let Some(bytes) = pool.get(hash, weight_num, italic) {
                self.record_pool_hit(bytes.len());
                return ResolvedFace {
                    bytes,
                    source: ResolveSource::SharedPool,
                    weight: weight_num,
                    italic,
                };
            }
            if let Some((entry, bytes)) = pool.find_best(hash, weight_num, italic) {
                self.record_pool_hit(bytes.len());
                return ResolvedFace {
                    bytes,
                    source: ResolveSource::SharedPoolNearest,
                    weight: entry.weight,
                    italic: entry.italic,
                };
            }
        }
        self.record_fallback_hit();
        ResolvedFace {
            bytes: fallback,
            source: ResolveSource::Fallback,
            weight: weight_num,
            italic,
        }
    }

    /// Resolves `(family_name, weight, italic)` zero-copy and parses it directly into a [`Font`].
    pub fn resolve_font(
        &self,
        family_name: &str,
        weight: Weight,
        italic: bool,
        fallback: &'a [u8],
    ) -> Option<Font<'a>> {
        self.resolve(family_name, weight, italic, fallback).as_font()
    }

    /// Resolves `(family_name, weight, italic)` strictly from the mapped [`SharedFontPool`]
    /// without requiring an embedded fallback slice (ideal for `default-features = false`
    /// `shared-pool-only` builds).
    pub fn resolve_pool_only(
        &self,
        family_name: &str,
        weight: Weight,
        italic: bool,
    ) -> Option<ResolvedFace<'a>> {
        self.resolve_by_hash_pool_only(family_hash(family_name), weight.number(), italic)
    }

    /// Resolves `(family_hash, weight, italic)` strictly from the mapped [`SharedFontPool`]
    /// without an embedded fallback slice.
    pub fn resolve_by_hash_pool_only(
        &self,
        hash: u64,
        weight: u16,
        italic: bool,
    ) -> Option<ResolvedFace<'a>> {
        let pool = self.pool?;
        let bytes = pool.get(hash, weight, italic)?;
        self.record_pool_hit(bytes.len());
        Some(ResolvedFace {
            bytes,
            source: ResolveSource::SharedPool,
            weight,
            italic,
        })
    }

    /// Resolves `(family_name, weight, italic)` strictly from the mapped [`SharedFontPool`]
    /// after verifying the entry's payload checksum. Returns `None` if unmapped, missing,
    /// or if the payload checksum fails.
    pub fn resolve_verified_pool_only(
        &self,
        family_name: &str,
        weight: Weight,
        italic: bool,
    ) -> Option<ResolvedFace<'a>> {
        let hash = family_hash(family_name);
        let weight_num = weight.number();
        let pool = self.pool?;
        let bytes = pool.get_verified(hash, weight_num, italic).ok()??;
        self.record_pool_hit(bytes.len());
        Some(ResolvedFace {
            bytes,
            source: ResolveSource::SharedPool,
            weight: weight_num,
            italic,
        })
    }

    /// Resolves `(family_name, weight, italic)` strictly from the mapped [`SharedFontPool`],
    /// preferring an exact match and otherwise returning the closest weight/slant in the same
    /// family. Returns `None` if the pool is unmapped or lacks the family.
    pub fn resolve_best_pool_only(
        &self,
        family_name: &str,
        weight: Weight,
        italic: bool,
    ) -> Option<ResolvedFace<'a>> {
        let hash = family_hash(family_name);
        let weight_num = weight.number();
        let pool = self.pool?;
        if let Some(bytes) = pool.get(hash, weight_num, italic) {
            self.record_pool_hit(bytes.len());
            return Some(ResolvedFace {
                bytes,
                source: ResolveSource::SharedPool,
                weight: weight_num,
                italic,
            });
        }
        let (entry, bytes) = pool.find_best(hash, weight_num, italic)?;
        self.record_pool_hit(bytes.len());
        Some(ResolvedFace {
            bytes,
            source: ResolveSource::SharedPoolNearest,
            weight: entry.weight,
            italic: entry.italic,
        })
    }

    /// Resolves `(family_name, weight, italic)` strictly from the mapped [`SharedFontPool`]
    /// and parses it directly into a [`Font`] without copying.
    pub fn resolve_font_pool_only(
        &self,
        family_name: &str,
        weight: Weight,
        italic: bool,
    ) -> Option<Font<'a>> {
        self.resolve_pool_only(family_name, weight, italic)?.as_font()
    }

    #[inline]
    fn record_pool_hit(&self, bytes_len: usize) {
        let mut s = self.stats.get();
        s.pool_hits = s.pool_hits.saturating_add(1);
        s.bytes_saved = s.bytes_saved.saturating_add(bytes_len as u64);
        self.stats.set(s);
    }

    #[inline]
    fn record_fallback_hit(&self) {
        let mut s = self.stats.get();
        s.fallback_hits = s.fallback_hits.saturating_add(1);
        self.stats.set(s);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    use super::*;
    use crate::shared_pool::{pack_pool, required_pool_size, FontSpec, HEADER_SIZE};
    use crate::FAMILY_GEIST_MONO;
    #[cfg(feature = "bundled-fonts")]
    use crate::{
        FAMILY_GEIST_SANS, GEIST_MONO, GEIST_SANS, GEIST_SANS_BOLD, GEIST_SANS_ITALIC,
        JETBRAINS_MONO,
    };

    const SYNTH_SANS: &[u8] = b"SYNTH-TTF-GEIST-SANS-REGULAR-0001";
    const SYNTH_SANS_BOLD: &[u8] = b"SYNTH-TTF-GEIST-SANS-BOLD-0002";
    const SYNTH_MONO: &[u8] = b"SYNTH-TTF-GEIST-MONO-REGULAR-0003";
    const SYNTH_FALLBACK: &[u8] = b"SYNTH-TTF-FALLBACK-SLICE-0004";

    fn build_synthetic_pool() -> Vec<u8> {
        let specs = [
            FontSpec::new("Geist Sans", Weight::Regular, false, SYNTH_SANS),
            FontSpec::new("Geist Sans", Weight::Bold, false, SYNTH_SANS_BOLD),
            FontSpec::new("Geist Mono", Weight::Regular, false, SYNTH_MONO),
        ];
        let size = required_pool_size(&specs).expect("pool size");
        let mut buf = vec![0u8; size];
        let written = pack_pool(&specs, &mut buf).expect("pack pool");
        assert_eq!(written, size);
        buf
    }

    #[test]
    fn shared_pool_only_resolution_works_without_bundled_fonts() {
        let buf = build_synthetic_pool();
        let client = FontPoolClient::bind_bytes(&buf).expect("valid SXFP pool");
        assert!(client.is_mapped());
        assert_eq!(crate::HAS_BUNDLED_FONTS, cfg!(feature = "bundled-fonts"));

        // Exact pool-only hit (case-insensitive).
        let sans = client
            .resolve_pool_only("geist sans", Weight::Regular, false)
            .expect("Geist Sans in pool");
        assert_eq!(sans.source, ResolveSource::SharedPool);
        assert!(sans.from_pool());
        assert_eq!(sans.bytes, SYNTH_SANS);
        let buf_start = buf.as_ptr() as usize;
        let buf_end = buf_start + buf.len();
        let slice_start = sans.bytes.as_ptr() as usize;
        assert!(slice_start >= buf_start && slice_start + sans.bytes.len() <= buf_end);

        // Precomputed hash fast-path.
        let mono = client
            .resolve_by_hash_pool_only(FAMILY_GEIST_MONO, 400, false)
            .expect("Geist Mono by hash");
        assert_eq!(mono.bytes, SYNTH_MONO);

        // Nearest-weight pool-only match (600 -> 700).
        let nearest = client
            .resolve_best_pool_only("Geist Sans", Weight::SemiBold, false)
            .expect("nearest Geist Sans");
        assert_eq!(nearest.source, ResolveSource::SharedPoolNearest);
        assert_eq!(nearest.weight, 700);
        assert_eq!(nearest.bytes, SYNTH_SANS_BOLD);

        // Verified lookup succeeds on intact payload.
        let verified = client
            .resolve_verified_pool_only("Geist Mono", Weight::Regular, false)
            .expect("verified Geist Mono");
        assert_eq!(verified.bytes, SYNTH_MONO);

        // Missing family/slant returns None cleanly in pool-only mode.
        assert!(client
            .resolve_pool_only("JetBrains Mono", Weight::Regular, false)
            .is_none());
        assert!(client
            .resolve_best_pool_only("JetBrains Mono", Weight::Regular, false)
            .is_none());
        assert!(client
            .resolve_pool_only("Geist Sans", Weight::Regular, true)
            .is_none());

        // Fallback API still works with caller-supplied slice even without bundled-fonts.
        let fb = client.resolve("JetBrains Mono", Weight::Regular, false, SYNTH_FALLBACK);
        assert_eq!(fb.source, ResolveSource::Fallback);
        assert_eq!(fb.bytes.as_ptr(), SYNTH_FALLBACK.as_ptr());

        let stats = client.stats();
        assert_eq!(stats.pool_hits, 4);
        assert_eq!(stats.fallback_hits, 1);
        assert_eq!(
            stats.bytes_saved,
            (SYNTH_SANS.len() + SYNTH_MONO.len() + SYNTH_SANS_BOLD.len() + SYNTH_MONO.len()) as u64
        );

        // Unmapped client returns None for all pool-only lookups.
        let unmapped = FontPoolClient::unmapped();
        assert!(unmapped
            .resolve_pool_only("Geist Sans", Weight::Regular, false)
            .is_none());
        assert!(unmapped
            .resolve_best_pool_only("Geist Sans", Weight::Regular, false)
            .is_none());
        assert!(unmapped
            .resolve_verified_pool_only("Geist Sans", Weight::Regular, false)
            .is_none());
    }

    #[test]
    fn shared_pool_only_rejects_corrupted_payload_and_tampered_header() {
        let mut buf = build_synthetic_pool();
        let mono_entry = SharedFontPool::from_bytes(&buf)
            .expect("valid pool")
            .find_entry(FAMILY_GEIST_MONO, 400, false)
            .expect("Geist Mono entry");
        buf[mono_entry.offset as usize] ^= 0x5A;

        assert_eq!(
            FontPoolClient::bind_bytes_verified(&buf).unwrap_err(),
            PoolError::PayloadChecksumMismatch
        );
        let client = FontPoolClient::bind_bytes(&buf).expect("header/dir intact");
        assert!(client
            .resolve_verified_pool_only("Geist Mono", Weight::Regular, false)
            .is_none());
        assert!(client
            .resolve_verified_pool_only("Geist Sans", Weight::Regular, false)
            .is_some());

        // Tamper table checksum.
        buf[HEADER_SIZE - 1] ^= 0xFF;
        let degraded = FontPoolClient::try_bind_bytes(Some(&buf));
        assert!(!degraded.is_mapped());
        assert_eq!(
            degraded.last_bind_error(),
            Some(PoolError::TableChecksumMismatch)
        );
    }

    #[cfg(feature = "bundled-fonts")]
    fn build_sample_pool() -> Vec<u8> {
        let specs = [
            FontSpec::new("Geist Sans", Weight::Regular, false, GEIST_SANS),
            FontSpec::new("Geist Sans", Weight::Bold, false, GEIST_SANS_BOLD),
            FontSpec::new("Geist Mono", Weight::Regular, false, GEIST_MONO),
        ];
        let size = required_pool_size(&specs).expect("pool size");
        let mut buf = vec![0u8; size];
        let written = pack_pool(&specs, &mut buf).expect("pack pool");
        assert_eq!(written, size);
        buf
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn zero_copy_pool_hits_and_stats_accounting() {
        let buf = build_sample_pool();
        let client = FontPoolClient::bind_bytes(&buf).expect("valid SXFP pool");
        assert!(client.is_mapped());
        assert_eq!(client.last_bind_error(), None);

        // Case-insensitive family name lookup should resolve zero-copy inside `buf`.
        let face = client.resolve("geist sans", Weight::Regular, false, JETBRAINS_MONO);
        assert_eq!(face.source, ResolveSource::SharedPool);
        assert!(face.from_pool());
        assert_eq!(face.weight, 400);
        assert!(!face.italic);
        assert_eq!(face.bytes, GEIST_SANS);

        // Verify zero-copy: returned slice pointer lies strictly within `buf`.
        let buf_start = buf.as_ptr() as usize;
        let buf_end = buf_start + buf.len();
        let slice_start = face.bytes.as_ptr() as usize;
        assert!(slice_start >= buf_start && slice_start + face.bytes.len() <= buf_end);

        // Verify direct Font parsing works without copying.
        let font = client
            .resolve_font("Geist Mono", Weight::Regular, false, JETBRAINS_MONO)
            .expect("parse Geist Mono from pool");
        assert!(font.glyph('A' as u32).is_some());

        // Precomputed hash fast-path.
        let bold = client.resolve_by_hash(FAMILY_GEIST_SANS, 700, false, JETBRAINS_MONO);
        assert_eq!(bold.source, ResolveSource::SharedPool);
        assert_eq!(bold.bytes, GEIST_SANS_BOLD);

        let stats = client.stats();
        assert_eq!(stats.pool_hits, 3);
        assert_eq!(stats.fallback_hits, 0);
        assert_eq!(
            stats.bytes_saved,
            (GEIST_SANS.len() + GEIST_MONO.len() + GEIST_SANS_BOLD.len()) as u64
        );
        assert_eq!(stats.total_lookups(), 3);
        assert!((stats.hit_rate() - 1.0).abs() < 1e-6);

        client.reset_stats();
        assert_eq!(client.stats(), PoolStats::default());
        assert_eq!(client.stats().hit_rate(), 0.0);
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn fallback_when_unmapped_or_family_missing() {
        // 1. Unmapped client always returns the fallback slice.
        let unmapped = FontPoolClient::unmapped();
        assert!(!unmapped.is_mapped());
        let fb = unmapped.resolve("Geist Sans", Weight::Regular, false, GEIST_SANS);
        assert_eq!(fb.source, ResolveSource::Fallback);
        assert!(!fb.from_pool());
        assert_eq!(fb.bytes.as_ptr(), GEIST_SANS.as_ptr());
        assert_eq!(
            unmapped.stats(),
            PoolStats {
                pool_hits: 0,
                fallback_hits: 1,
                bytes_saved: 0,
            }
        );

        // 2. Mapped pool missing JetBrains Mono and missing Geist Sans Italic falls back cleanly.
        let buf = build_sample_pool();
        let client = FontPoolClient::bind_bytes(&buf).expect("valid pool");

        let hit = client.resolve_bytes("Geist Mono", Weight::Regular, false, JETBRAINS_MONO);
        assert_eq!(hit, GEIST_MONO);

        let missing_family =
            client.resolve("JetBrains Mono", Weight::Regular, false, JETBRAINS_MONO);
        assert_eq!(missing_family.source, ResolveSource::Fallback);
        assert_eq!(missing_family.bytes.as_ptr(), JETBRAINS_MONO.as_ptr());

        let missing_slant = client.resolve("Geist Sans", Weight::Regular, true, GEIST_SANS_ITALIC);
        assert_eq!(missing_slant.source, ResolveSource::Fallback);
        assert_eq!(missing_slant.bytes.as_ptr(), GEIST_SANS_ITALIC.as_ptr());

        let stats = client.stats();
        assert_eq!(stats.pool_hits, 1);
        assert_eq!(stats.fallback_hits, 2);
        assert_eq!(stats.bytes_saved, GEIST_MONO.len() as u64);
        assert!((stats.hit_rate() - (1.0 / 3.0)).abs() < 1e-5);
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn tampered_pool_checksum_rejected_and_try_bind_degrades_gracefully() {
        let mut buf = build_sample_pool();
        // Flip a byte in the table checksum.
        buf[HEADER_SIZE - 1] ^= 0xFF;

        assert_eq!(
            FontPoolClient::bind_bytes(&buf).unwrap_err(),
            PoolError::TableChecksumMismatch
        );

        let client = FontPoolClient::try_bind_bytes(Some(&buf));
        assert!(!client.is_mapped());
        assert_eq!(client.last_bind_error(), Some(PoolError::TableChecksumMismatch));

        let face = client.resolve("Geist Sans", Weight::Regular, false, GEIST_SANS);
        assert_eq!(face.source, ResolveSource::Fallback);
        assert_eq!(face.bytes.as_ptr(), GEIST_SANS.as_ptr());
        assert_eq!(client.stats().fallback_hits, 1);

        let none_client = FontPoolClient::try_bind_bytes(None);
        assert!(!none_client.is_mapped());
        assert_eq!(none_client.last_bind_error(), None);
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn resolve_verified_falls_back_on_corrupted_payload() {
        let mut buf = build_sample_pool();
        // Locate Geist Mono's payload offset and corrupt a byte inside its actual payload
        // (not trailing 8-byte alignment padding).
        let mono_entry = SharedFontPool::from_bytes(&buf)
            .expect("valid pool")
            .find_entry(FAMILY_GEIST_MONO, 400, false)
            .expect("Geist Mono entry");
        buf[mono_entry.offset as usize] ^= 0x5A;

        // `bind_bytes_verified` catches it upfront.
        assert_eq!(
            FontPoolClient::bind_bytes_verified(&buf).unwrap_err(),
            PoolError::PayloadChecksumMismatch
        );

        // Even with lazy `bind_bytes`, `resolve_verified` detects the corrupted Geist Mono
        // payload and falls back safely instead of serving corrupt bytes.
        let client = FontPoolClient::bind_bytes(&buf).expect("header/dir still valid");
        let corrupted = client.resolve_verified("Geist Mono", Weight::Regular, false, GEIST_MONO);
        assert_eq!(corrupted.source, ResolveSource::Fallback);
        assert_eq!(corrupted.bytes.as_ptr(), GEIST_MONO.as_ptr());

        // Untouched Geist Sans entry still verifies and serves zero-copy.
        let intact = client.resolve_verified("Geist Sans", Weight::Regular, false, JETBRAINS_MONO);
        assert_eq!(intact.source, ResolveSource::SharedPool);
        assert_eq!(intact.bytes, GEIST_SANS);

        assert_eq!(client.stats().pool_hits, 1);
        assert_eq!(client.stats().fallback_hits, 1);
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn resolve_best_picks_nearest_weight_in_family_and_falls_back_when_family_absent() {
        let buf = build_sample_pool();
        let client = FontPoolClient::bind_bytes(&buf).expect("valid pool");

        // Pool has Geist Sans 400 and 700, not 600 (SemiBold). Nearest is 700 (Bold).
        let nearest = client.resolve_best("Geist Sans", Weight::SemiBold, false, GEIST_SANS);
        assert_eq!(nearest.source, ResolveSource::SharedPoolNearest);
        assert!(nearest.from_pool());
        assert_eq!(nearest.weight, 700);
        assert!(!nearest.italic);
        assert_eq!(nearest.bytes, GEIST_SANS_BOLD);

        // Exact match returns SharedPool (not SharedPoolNearest).
        let exact = client.resolve_best("Geist Mono", Weight::Regular, false, JETBRAINS_MONO);
        assert_eq!(exact.source, ResolveSource::SharedPool);
        assert_eq!(exact.bytes, GEIST_MONO);
        assert_eq!(
            client
                .resolve_by_hash(FAMILY_GEIST_MONO, 400, false, JETBRAINS_MONO)
                .source,
            ResolveSource::SharedPool
        );

        // Family absent from pool falls back to embedded slice.
        let absent = client.resolve_best("JetBrains Mono", Weight::Regular, false, JETBRAINS_MONO);
        assert_eq!(absent.source, ResolveSource::Fallback);
        assert_eq!(absent.bytes.as_ptr(), JETBRAINS_MONO.as_ptr());
    }
}
