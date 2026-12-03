// SPDX-License-Identifier: GPL-3.0-only
//! ZFS-style Self-Healing Mirrored Multi-Disk Pool for `sexfiles`.
//!
//! Pure-Rust `#![no_std]` + `alloc` implementation providing:
//! - Mirrored writes across `N >= 2` member disks with per-extent FIPS 180-4
//!   SHA-256 checksums stored in the pool's authoritative extent manifest.
//! - Transparent read-path verification and self-healing: if Disk A returns
//!   silent bit-rot (corrupted bytes), the pool fails over to Disk B, verifies
//!   its SHA-256 digest, returns the clean bytes to the caller, AND heals Disk A
//!   in-place while incrementing `healed_extents`.
//! - Background [`MirrorPool::scrub`] that verifies all replicas across all
//!   non-faulted disks, heals corrupted or missing replicas from healthy peers,
//!   and emits a [`ScrubReport`].
//! - Degraded-disk resilience ([`DiskState::Online`], [`DiskState::Degraded`],
//!   [`DiskState::Faulted`]) and full online resilvering ([`MirrorPool::resilver_disk`]).

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// SHA-256 digest length in bytes.
pub const SHA256_LEN: usize = 32;
/// Minimum number of mirror member disks required for redundancy.
pub const MIN_MIRROR_DISKS: usize = 2;

// ============================================================================
// Pure-Rust FIPS 180-4 SHA-256
// ============================================================================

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

const SHA256_H0: [u32; 8] = [
    0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a,
    0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19,
];

#[inline]
fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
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

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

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

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

/// Computes a FIPS 180-4 SHA-256 digest over `data`.
pub fn sha256(data: &[u8]) -> [u8; SHA256_LEN] {
    let mut state = SHA256_H0;
    let mut offset = 0usize;
    while offset + 64 <= data.len() {
        let mut block = [0u8; 64];
        block.copy_from_slice(&data[offset..offset + 64]);
        sha256_compress(&mut state, &block);
        offset += 64;
    }

    let rem = &data[offset..];
    let mut tail = [0u8; 64];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;

    if rem.len() >= 56 {
        sha256_compress(&mut state, &tail);
        tail = [0u8; 64];
    }

    let bit_len = (data.len() as u64).wrapping_mul(8);
    tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
    sha256_compress(&mut state, &tail);

    let mut out = [0u8; SHA256_LEN];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&state[i].to_be_bytes());
    }
    out
}

// ============================================================================
// Mirror Pool Types & State
// ============================================================================

/// Operational state of an individual mirror member disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DiskState {
    /// Disk is healthy and participating in all mirrored reads and writes.
    Online = 0,
    /// Disk has experienced checksum or I/O faults or needs resilvering,
    /// but remains readable/writable for self-healing.
    Degraded = 1,
    /// Disk is offline/failed; bypassed on reads and writes until resilvered.
    Faulted = 2,
}

/// Aggregate health status of a [`MirrorPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolHealth {
    /// All member disks are [`DiskState::Online`].
    Online,
    /// At least one disk is [`DiskState::Online`] or [`DiskState::Degraded`],
    /// but redundancy is reduced.
    Degraded,
    /// All member disks are [`DiskState::Faulted`]; pool cannot serve I/O.
    Faulted,
}

/// Errors returned by [`MirrorPool`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorError {
    /// Mirror pool requires at least [`MIN_MIRROR_DISKS`] (2) disks.
    InsufficientDisks { provided: usize, minimum: usize },
    /// Two member disks were configured with the same disk ID.
    DuplicateDiskId(u32),
    /// Referenced disk ID does not exist in the pool.
    DiskNotFound(u32),
    /// Extent ID is not present in the pool manifest.
    ExtentNotFound(u64),
    /// Every non-faulted replica of `extent_id` was missing or failed SHA-256 verification.
    NoHealthyReplica(u64),
    /// No non-faulted disks are available to accept writes.
    NoWritableDisks,
    /// Empty extent writes are rejected.
    EmptyExtent,
}

/// Authoritative per-extent integrity record maintained by [`MirrorPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtentChecksum {
    pub sha256: [u8; SHA256_LEN],
    pub len: usize,
    pub generation: u64,
}

/// Summary counters returned by [`MirrorPool::scrub`] and [`MirrorPool::resilver_disk`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrubReport {
    /// Total logical extents inspected from the manifest.
    pub scanned_extents: u64,
    /// Total individual disk replicas that passed SHA-256 verification.
    pub verified_replicas: u64,
    /// Total replicas that failed SHA-256 verification (silent bit-rot).
    pub corrupt_replicas: u64,
    /// Total corrupted or missing replicas automatically healed in-place.
    pub healed_extents: u64,
    /// Total extents where zero healthy replicas survived.
    pub unrecoverable_extents: u64,
    /// Total missing replicas rebuilt onto non-faulted disks.
    pub missing_replicas_rebuilt: u64,
}

/// Result returned by [`MirrorPool::read_extent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirrorReadResult {
    /// Verified clean extent bytes.
    pub data: Vec<u8>,
    /// Member disk ID that supplied the verified replica.
    pub served_from_disk: u32,
    /// Member disk IDs that were healed in-place during this read.
    pub healed_disks: Vec<u32>,
}

/// Backing storage and telemetry for a single mirror member disk.
#[derive(Clone, Debug)]
pub struct MirrorDisk {
    pub id: u32,
    pub state: DiskState,
    extents: BTreeMap<u64, Vec<u8>>,
    pub checksum_errors: u64,
    pub read_errors: u64,
    pub write_errors: u64,
    pub healed_writes: u64,
}

impl MirrorDisk {
    fn new(id: u32) -> Self {
        Self {
            id,
            state: DiskState::Online,
            extents: BTreeMap::new(),
            checksum_errors: 0,
            read_errors: 0,
            write_errors: 0,
            healed_writes: 0,
        }
    }

    /// Returns the raw stored bytes for `extent_id` on this disk, if present.
    #[inline]
    pub fn raw_extent(&self, extent_id: u64) -> Option<&[u8]> {
        self.extents.get(&extent_id).map(|v| v.as_slice())
    }

    /// Returns the number of extents currently stored on this disk.
    #[inline]
    pub fn stored_extent_count(&self) -> usize {
        self.extents.len()
    }
}

/// ZFS-style self-healing mirrored multi-disk pool (`N >= 2`).
#[derive(Clone, Debug)]
pub struct MirrorPool {
    disks: Vec<MirrorDisk>,
    manifest: BTreeMap<u64, ExtentChecksum>,
    next_generation: u64,
    total_healed_extents: u64,
}

impl MirrorPool {
    /// Creates a new mirrored pool across `disk_ids` (`disk_ids.len() >= 2`).
    pub fn new(disk_ids: &[u32]) -> Result<Self, MirrorError> {
        if disk_ids.len() < MIN_MIRROR_DISKS {
            return Err(MirrorError::InsufficientDisks {
                provided: disk_ids.len(),
                minimum: MIN_MIRROR_DISKS,
            });
        }
        let mut disks = Vec::with_capacity(disk_ids.len());
        for &id in disk_ids {
            if disks.iter().any(|d: &MirrorDisk| d.id == id) {
                return Err(MirrorError::DuplicateDiskId(id));
            }
            disks.push(MirrorDisk::new(id));
        }
        Ok(Self {
            disks,
            manifest: BTreeMap::new(),
            next_generation: 1,
            total_healed_extents: 0,
        })
    }

    /// Returns a read-only slice of all member disks.
    #[inline]
    pub fn disks(&self) -> &[MirrorDisk] {
        &self.disks
    }

    /// Returns a read-only reference to disk `disk_id`, if present.
    #[inline]
    pub fn disk(&self, disk_id: u32) -> Option<&MirrorDisk> {
        self.disks.iter().find(|d| d.id == disk_id)
    }

    /// Returns the number of logical extents tracked in the pool manifest.
    #[inline]
    pub fn extent_count(&self) -> usize {
        self.manifest.len()
    }

    /// Returns the authoritative SHA-256 checksum record for `extent_id`.
    #[inline]
    pub fn extent_checksum(&self, extent_id: u64) -> Option<ExtentChecksum> {
        self.manifest.get(&extent_id).copied()
    }

    /// Returns cumulative extents healed across both read-path self-healing and
    /// background [`Self::scrub`] / [`Self::resilver_disk`] operations.
    #[inline]
    pub const fn total_healed_extents(&self) -> u64 {
        self.total_healed_extents
    }

    /// Computes aggregate [`PoolHealth`] from member disk states.
    pub fn pool_health(&self) -> PoolHealth {
        let online = self
            .disks
            .iter()
            .filter(|d| d.state == DiskState::Online)
            .count();
        let faulted = self
            .disks
            .iter()
            .filter(|d| d.state == DiskState::Faulted)
            .count();

        if online == self.disks.len() {
            PoolHealth::Online
        } else if faulted == self.disks.len() {
            PoolHealth::Faulted
        } else {
            PoolHealth::Degraded
        }
    }

    /// Updates the operational [`DiskState`] of member disk `disk_id`.
    pub fn set_disk_state(&mut self, disk_id: u32, state: DiskState) -> Result<(), MirrorError> {
        let disk = self
            .disks
            .iter_mut()
            .find(|d| d.id == disk_id)
            .ok_or(MirrorError::DiskNotFound(disk_id))?;
        disk.state = state;
        Ok(())
    }

    /// Fault-injection helper: flips bits (`^= xor_mask`) at `byte_offset` of
    /// `extent_id` on `disk_id` without updating the pool checksum manifest,
    /// simulating silent NVMe/SATA bit-rot.
    pub fn inject_bit_rot(
        &mut self,
        disk_id: u32,
        extent_id: u64,
        byte_offset: usize,
        xor_mask: u8,
    ) -> Result<(), MirrorError> {
        let disk = self
            .disks
            .iter_mut()
            .find(|d| d.id == disk_id)
            .ok_or(MirrorError::DiskNotFound(disk_id))?;
        let data = disk
            .extents
            .get_mut(&extent_id)
            .ok_or(MirrorError::ExtentNotFound(extent_id))?;
        if byte_offset < data.len() {
            data[byte_offset] ^= xor_mask;
        }
        Ok(())
    }

    /// Writes `data` for `extent_id` across all non-faulted mirror disks and
    /// records its authoritative SHA-256 checksum in the pool manifest.
    ///
    /// Returns the number of disks that received the write.
    pub fn write_extent(&mut self, extent_id: u64, data: &[u8]) -> Result<usize, MirrorError> {
        if data.is_empty() {
            return Err(MirrorError::EmptyExtent);
        }

        let writable = self
            .disks
            .iter()
            .filter(|d| d.state != DiskState::Faulted)
            .count();
        if writable == 0 {
            return Err(MirrorError::NoWritableDisks);
        }

        let digest = sha256(data);
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);

        let mut written = 0usize;
        for disk in &mut self.disks {
            if disk.state == DiskState::Faulted {
                disk.write_errors = disk.write_errors.saturating_add(1);
                continue;
            }
            disk.extents.insert(extent_id, data.to_vec());
            written += 1;
        }

        self.manifest.insert(
            extent_id,
            ExtentChecksum {
                sha256: digest,
                len: data.len(),
                generation,
            },
        );
        Ok(written)
    }

    /// Deletes `extent_id` from the manifest and all member disks.
    pub fn delete_extent(&mut self, extent_id: u64) -> Result<(), MirrorError> {
        self.manifest
            .remove(&extent_id)
            .ok_or(MirrorError::ExtentNotFound(extent_id))?;
        for disk in &mut self.disks {
            disk.extents.remove(&extent_id);
        }
        Ok(())
    }

    /// Reads `extent_id` with SHA-256 verification and transparent in-place self-healing.
    ///
    /// Iterates non-faulted disks in order:
    /// - If Disk A has silent bit-rot (SHA-256 mismatch) or is missing the extent,
    ///   it is flagged for healing and the pool fails over to Disk B.
    /// - Once a clean replica matching the manifest SHA-256 is found, every bad
    ///   disk encountered is healed in-place with the clean bytes, incrementing
    ///   `total_healed_extents` and each healed disk's `healed_writes`.
    pub fn read_extent(&mut self, extent_id: u64) -> Result<MirrorReadResult, MirrorError> {
        let record = *self
            .manifest
            .get(&extent_id)
            .ok_or(MirrorError::ExtentNotFound(extent_id))?;

        let mut bad_indices: Vec<usize> = Vec::new();
        let mut clean_data: Option<Vec<u8>> = None;
        let mut served_from_disk = 0u32;

        for (idx, disk) in self.disks.iter_mut().enumerate() {
            if disk.state == DiskState::Faulted {
                continue;
            }
            match disk.extents.get(&extent_id) {
                Some(bytes) if bytes.len() == record.len && sha256(bytes) == record.sha256 => {
                    clean_data = Some(bytes.clone());
                    served_from_disk = disk.id;
                    break;
                }
                Some(_) => {
                    disk.checksum_errors = disk.checksum_errors.saturating_add(1);
                    bad_indices.push(idx);
                }
                None => {
                    disk.read_errors = disk.read_errors.saturating_add(1);
                    bad_indices.push(idx);
                }
            }
        }

        let Some(data) = clean_data else {
            return Err(MirrorError::NoHealthyReplica(extent_id));
        };

        let mut healed_disks = Vec::with_capacity(bad_indices.len());
        for idx in bad_indices {
            let disk = &mut self.disks[idx];
            disk.extents.insert(extent_id, data.clone());
            disk.healed_writes = disk.healed_writes.saturating_add(1);
            self.total_healed_extents = self.total_healed_extents.saturating_add(1);
            healed_disks.push(disk.id);
        }

        Ok(MirrorReadResult {
            data,
            served_from_disk,
            healed_disks,
        })
    }

    /// Runs a full ZFS-style background scrub across every extent in the pool.
    ///
    /// Verifies SHA-256 checksums on every non-faulted member disk. Whenever any
    /// disk has silent bit-rot or a missing replica and at least one healthy peer
    /// exists, the bad replica is overwritten with clean bytes in-place and
    /// `report.healed_extents` (plus `self.total_healed_extents`) is incremented.
    pub fn scrub(&mut self) -> ScrubReport {
        let mut report = ScrubReport::default();
        let extent_ids: Vec<(u64, ExtentChecksum)> =
            self.manifest.iter().map(|(&id, &rec)| (id, rec)).collect();

        for (extent_id, record) in extent_ids {
            report.scanned_extents = report.scanned_extents.saturating_add(1);

            let mut clean_copy: Option<Vec<u8>> = None;
            let mut corrupt_indices: Vec<usize> = Vec::new();
            let mut missing_indices: Vec<usize> = Vec::new();

            for (idx, disk) in self.disks.iter_mut().enumerate() {
                if disk.state == DiskState::Faulted {
                    continue;
                }
                match disk.extents.get(&extent_id) {
                    Some(bytes) if bytes.len() == record.len && sha256(bytes) == record.sha256 => {
                        report.verified_replicas = report.verified_replicas.saturating_add(1);
                        if clean_copy.is_none() {
                            clean_copy = Some(bytes.clone());
                        }
                    }
                    Some(_) => {
                        disk.checksum_errors = disk.checksum_errors.saturating_add(1);
                        report.corrupt_replicas = report.corrupt_replicas.saturating_add(1);
                        corrupt_indices.push(idx);
                    }
                    None => {
                        disk.read_errors = disk.read_errors.saturating_add(1);
                        missing_indices.push(idx);
                    }
                }
            }

            if let Some(clean) = clean_copy {
                for idx in corrupt_indices {
                    let disk = &mut self.disks[idx];
                    disk.extents.insert(extent_id, clean.clone());
                    disk.healed_writes = disk.healed_writes.saturating_add(1);
                    report.healed_extents = report.healed_extents.saturating_add(1);
                    self.total_healed_extents = self.total_healed_extents.saturating_add(1);
                }
                for idx in missing_indices {
                    let disk = &mut self.disks[idx];
                    disk.extents.insert(extent_id, clean.clone());
                    disk.healed_writes = disk.healed_writes.saturating_add(1);
                    report.missing_replicas_rebuilt =
                        report.missing_replicas_rebuilt.saturating_add(1);
                    report.healed_extents = report.healed_extents.saturating_add(1);
                    self.total_healed_extents = self.total_healed_extents.saturating_add(1);
                }
            } else {
                report.unrecoverable_extents = report.unrecoverable_extents.saturating_add(1);
            }
        }

        report
    }

    /// Resilvers a `Faulted` or `Degraded` disk by transitioning it to `Degraded`,
    /// rebuilding all missing/corrupt extents from healthy mirror peers, and
    /// promoting it back to [`DiskState::Online`] if all extents are verified clean.
    pub fn resilver_disk(&mut self, disk_id: u32) -> Result<ScrubReport, MirrorError> {
        let target_idx = self
            .disks
            .iter()
            .position(|d| d.id == disk_id)
            .ok_or(MirrorError::DiskNotFound(disk_id))?;

        if self.disks[target_idx].state == DiskState::Faulted {
            self.disks[target_idx].state = DiskState::Degraded;
        }

        let report = self.scrub();
        if report.unrecoverable_extents == 0 {
            self.disks[target_idx].state = DiskState::Online;
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn sha256_nist_fips_180_4_vectors() {
        // SHA-256("")
        let empty_expected: [u8; 32] = [
            0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14,
            0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9, 0x24,
            0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c,
            0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55,
        ];
        assert_eq!(sha256(b""), empty_expected);

        // SHA-256("abc")
        let abc_expected: [u8; 32] = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea,
            0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
            0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c,
            0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(sha256(b"abc"), abc_expected);
    }

    #[test]
    fn pool_requires_at_least_two_unique_disks() {
        assert_eq!(
            MirrorPool::new(&[0]).unwrap_err(),
            MirrorError::InsufficientDisks {
                provided: 1,
                minimum: 2
            }
        );
        assert_eq!(
            MirrorPool::new(&[1, 1]).unwrap_err(),
            MirrorError::DuplicateDiskId(1)
        );
    }

    #[test]
    fn read_path_detects_silent_bit_rot_serves_clean_and_heals_disk_a() {
        let mut pool = MirrorPool::new(&[0, 1]).expect("create 2-way mirror");
        let payload = vec![0x5Au8; 4096];
        assert_eq!(pool.write_extent(42, &payload), Ok(2));

        // Corrupt Disk A (id 0) silently without touching Disk B (id 1).
        pool.inject_bit_rot(0, 42, 1337, 0xFF).expect("inject rot");
        assert_ne!(pool.disk(0).unwrap().raw_extent(42).unwrap(), payload.as_slice());

        // Read must transparently fail over to Disk B, return clean bytes, and heal Disk A.
        let res = pool.read_extent(42).expect("self-healing read");
        assert_eq!(res.data, payload);
        assert_eq!(res.served_from_disk, 1);
        assert_eq!(res.healed_disks, vec![0]);
        assert_eq!(pool.total_healed_extents(), 1);

        // Disk A is now bit-exact clean again and telemetry recorded the error & heal.
        let disk_a = pool.disk(0).unwrap();
        assert_eq!(disk_a.raw_extent(42).unwrap(), payload.as_slice());
        assert_eq!(disk_a.checksum_errors, 1);
        assert_eq!(disk_a.healed_writes, 1);

        // Subsequent read is served directly from Disk A with zero further heals.
        let res2 = pool.read_extent(42).expect("clean read from healed disk A");
        assert_eq!(res2.served_from_disk, 0);
        assert!(res2.healed_disks.is_empty());
        assert_eq!(pool.total_healed_extents(), 1);
    }

    #[test]
    fn background_scrub_detects_and_heals_silent_bit_rot_across_3way_mirror() {
        let mut pool = MirrorPool::new(&[10, 20, 30]).expect("create 3-way mirror");
        let ext1 = b"SexFiles-Mirror-Extent-One-Payload-Data".to_vec();
        let ext2 = b"SexFiles-Mirror-Extent-Two-Payload-Data".to_vec();
        let ext3 = b"SexFiles-Mirror-Extent-Three-Payload-Data".to_vec();

        pool.write_extent(1, &ext1).unwrap();
        pool.write_extent(2, &ext2).unwrap();
        pool.write_extent(3, &ext3).unwrap();

        // Corrupt extent 1 on disk 10, and extent 2 on BOTH disk 10 and disk 20 (disk 30 still clean).
        pool.inject_bit_rot(10, 1, 0, 0x01).unwrap();
        pool.inject_bit_rot(10, 2, 5, 0x80).unwrap();
        pool.inject_bit_rot(20, 2, 10, 0x40).unwrap();

        let report = pool.scrub();
        assert_eq!(report.scanned_extents, 3);
        assert_eq!(report.corrupt_replicas, 3);
        assert_eq!(report.healed_extents, 3);
        assert_eq!(report.verified_replicas, 6);
        assert_eq!(report.unrecoverable_extents, 0);
        assert_eq!(pool.total_healed_extents(), 3);

        // Second scrub should find 0 corrupt replicas and 9/9 verified replicas.
        let clean_report = pool.scrub();
        assert_eq!(clean_report.corrupt_replicas, 0);
        assert_eq!(clean_report.healed_extents, 0);
        assert_eq!(clean_report.verified_replicas, 9);
    }

    #[test]
    fn degraded_disk_resilience_and_online_resilvering() {
        let mut pool = MirrorPool::new(&[0, 1]).expect("create mirror");
        assert_eq!(pool.pool_health(), PoolHealth::Online);

        let before = b"written-while-both-disks-online".to_vec();
        pool.write_extent(100, &before).unwrap();

        // Fault Disk A (0): pool becomes Degraded, but reads and new writes keep working on Disk B.
        pool.set_disk_state(0, DiskState::Faulted).unwrap();
        assert_eq!(pool.pool_health(), PoolHealth::Degraded);

        let during = b"written-while-disk-0-faulted".to_vec();
        assert_eq!(pool.write_extent(101, &during), Ok(1));

        let r100 = pool.read_extent(100).unwrap();
        assert_eq!(r100.data, before);
        assert_eq!(r100.served_from_disk, 1);

        let r101 = pool.read_extent(101).unwrap();
        assert_eq!(r101.data, during);
        assert_eq!(r101.served_from_disk, 1);

        // Disk 0 does not have extent 101 yet.
        assert!(pool.disk(0).unwrap().raw_extent(101).is_none());

        // Resilver Disk 0 -> rebuilds missing extent 101 and restores PoolHealth::Online!
        let report = pool.resilver_disk(0).expect("resilver");
        assert_eq!(report.missing_replicas_rebuilt, 1);
        assert_eq!(report.healed_extents, 1);
        assert_eq!(report.unrecoverable_extents, 0);
        assert_eq!(pool.pool_health(), PoolHealth::Online);
        assert_eq!(pool.disk(0).unwrap().state, DiskState::Online);
        assert_eq!(pool.disk(0).unwrap().raw_extent(101).unwrap(), during.as_slice());
    }

    #[test]
    fn dual_corruption_reports_unrecoverable_error() {
        let mut pool = MirrorPool::new(&[0, 1]).expect("create mirror");
        pool.write_extent(7, b"double-fault-test-extent").unwrap();

        pool.inject_bit_rot(0, 7, 0, 0x01).unwrap();
        pool.inject_bit_rot(1, 7, 1, 0x02).unwrap();

        assert_eq!(pool.read_extent(7), Err(MirrorError::NoHealthyReplica(7)));

        let report = pool.scrub();
        assert_eq!(report.scanned_extents, 1);
        assert_eq!(report.corrupt_replicas, 2);
        assert_eq!(report.healed_extents, 0);
        assert_eq!(report.unrecoverable_extents, 1);
    }
}
