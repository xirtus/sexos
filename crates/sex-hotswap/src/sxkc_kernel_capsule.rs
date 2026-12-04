// SPDX-License-Identifier: GPL-3.0-only
//! Zero-Reboot Live Microkernel State Capsule (`SXKC` v1).
//!
//! Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency,
//! integer-only (`+soft-float` safe) binary state capsule for SexOS's in-RAM
//! microkernel `hotswap` (`< 50 ms`, zero PCIe/GPU reset, zero closed user windows).
//!
//! Preserves across a live microkernel replacement without a `Reboot`:
//! - Target architecture (`X86_64` | `Aarch64`), ABI version, and strictly
//!   monotonic anti-rollback kernel build epochs (`new_kernel_epoch > old_kernel_epoch`).
//! - Monotonic clock anchor (`monotonic_ns`, `tsc_or_cntpct`, `freq_hz`).
//! - All live Protection Domains (`pd_id`, 4 KiB-aligned `root_pt_pa` CR3/TTBR0,
//!   `pku_or_asid`, `parent_pd`).
//! - All runnable/blocked Tasks (`task_id`, `pd_id`, `ip`, `sp`, `priority`,
//!   `cpu_affinity_mask`), verified non-orphan against the live PD table.
//! - Complete Capability Table (`cap_id`, `owner_pd`, `target_pd`, `rights_mask`)
//!   sealed by a canonical order-independent `capability_table_sha256` digest
//!   proving zero capability inflation across kernel `hotswap`.
//! - Reserved physical RAM ranges (`base_pa`, `len_bytes`, `kind`:
//!   `UserPd` | `DmaBuffer` | `Framebuffer` | `SxkcCapsule`), verified 4 KiB-aligned,
//!   overflow-free, and pairwise non-overlapping.
//! - Constant-time FIPS 180-4 SHA-256 integrity seal over the entire capsule.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

/// Four-byte magic prefix for SexOS live microkernel state capsules.
pub const SXKC_MAGIC: [u8; 4] = *b"SXKC";

/// Wire format version 1 of the `SXKC` microkernel capsule protocol.
pub const SXKC_VERSION_V1: u16 = 1;

/// Hardware page alignment requirement (4 KiB) for page-table roots and RAM ranges.
pub const PAGE_SIZE: u64 = 4096;

/// Fixed byte length of the serialized `SxkcHeader` on the wire.
///
/// Layout (all little-endian):
/// - `[0..4]`   `magic: [u8; 4]` (`*b"SXKC"`)
/// - `[4..6]`   `version: u16` (`1`)
/// - `[6..8]`   `arch: u16` (`1` = X86_64, `2` = Aarch64)
/// - `[8..10]`  `abi_version: u16`
/// - `[10..12]` `reserved: u16` (`0`)
/// - `[12..20]` `old_kernel_epoch: u64`
/// - `[20..28]` `new_kernel_epoch: u64`
/// - `[28..36]` `monotonic_ns: u64`
/// - `[36..44]` `tsc_or_cntpct: u64`
/// - `[44..52]` `freq_hz: u64`
/// - `[52..84]` `capability_table_sha256: [u8; 32]`
/// - `[84..88]` `pd_count: u32`
/// - `[88..92]` `task_count: u32`
/// - `[92..96]` `cap_count: u32`
/// - `[96..100]` `phys_range_count: u32`
pub const SXKC_HEADER_LEN: usize = 100;

/// Serialized byte length of a single `PreservedPd` entry.
pub const PRESERVED_PD_WIRE_LEN: usize = 28;

/// Serialized byte length of a single `PreservedTask` entry.
pub const PRESERVED_TASK_WIRE_LEN: usize = 41;

/// Serialized byte length of a single `PreservedCapEntry` entry.
pub const PRESERVED_CAP_WIRE_LEN: usize = 32;

/// Serialized byte length of a single `ReservedPhysRange` entry.
pub const RESERVED_PHYS_RANGE_WIRE_LEN: usize = 17;

/// Byte length of a FIPS 180-4 SHA-256 digest.
pub const SHA256_DIGEST_LEN: usize = 32;

/// Maximum permitted wire size of a complete `SXKC` capsule (16 MiB).
pub const MAX_CAPSULE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum permitted number of preserved Protection Domains per capsule.
pub const MAX_PDS: usize = 4_096;

/// Maximum permitted number of preserved Tasks per capsule.
pub const MAX_TASKS: usize = 16_384;

/// Maximum permitted number of preserved Capability entries per capsule.
pub const MAX_CAPS: usize = 65_536;

/// Maximum permitted number of reserved physical RAM ranges per capsule.
pub const MAX_PHYS_RANGES: usize = 4_096;

/// Domain separation prefix for canonical capability-table hashing.
const CAP_TABLE_HASH_DOMAIN: &[u8] = b"SXKC-CAP-TABLE-V1\0";

// ============================================================================
// Pure-Rust FIPS 180-4 SHA-256 (integer-only, +soft-float safe, no_std)
// ============================================================================

const SHA256_H0: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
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

/// Incremental FIPS 180-4 SHA-256 hasher.
#[derive(Clone, Debug)]
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_len: u64,
}

impl Sha256 {
    /// Creates a new SHA-256 hasher initialized to FIPS 180-4 IVs.
    pub const fn new() -> Self {
        Self {
            state: SHA256_H0,
            buffer: [0u8; 64],
            buffer_len: 0,
            total_len: 0,
        }
    }

    /// Absorbs `data` into the SHA-256 state.
    pub fn update(&mut self, data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        let mut offset = 0usize;

        if self.buffer_len > 0 {
            let take = (64 - self.buffer_len).min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take]
                .copy_from_slice(&data[..take]);
            self.buffer_len += take;
            offset += take;
            if self.buffer_len == 64 {
                let block = self.buffer;
                Self::compress(&mut self.state, &block);
                self.buffer_len = 0;
            }
        }

        while offset + 64 <= data.len() {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[offset..offset + 64]);
            Self::compress(&mut self.state, &block);
            offset += 64;
        }

        let rem = data.len() - offset;
        if rem > 0 {
            self.buffer[..rem].copy_from_slice(&data[offset..]);
            self.buffer_len = rem;
        }
    }

    /// Finalizes the hash and returns the 32-byte FIPS 180-4 digest.
    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);

        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;

        if self.buffer_len > 56 {
            for b in &mut self.buffer[self.buffer_len..64] {
                *b = 0;
            }
            let block = self.buffer;
            Self::compress(&mut self.state, &block);
            self.buffer = [0u8; 64];
            self.buffer_len = 0;
        } else {
            for b in &mut self.buffer[self.buffer_len..56] {
                *b = 0;
            }
        }

        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buffer;
        Self::compress(&mut self.state, &block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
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
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

/// Computes the FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

/// Constant-time equality comparison for 32-byte digests.
pub fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff: u8 = 0;
    let mut i = 0usize;
    while i < 32 {
        diff |= a[i] ^ b[i];
        i += 1;
    }
    diff == 0
}

// ============================================================================
// Core SXKC v1 Domain Types
// ============================================================================

/// Target CPU architecture of the live-hotswapped SexOS microkernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum KernelArch {
    /// 64-bit x86 (`CR3` + PKU/PCID + TSC).
    X86_64 = 1,
    /// 64-bit ARM (`TTBR0_EL1` + ASID + `CNTPCT_EL0`).
    Aarch64 = 2,
}

impl KernelArch {
    /// Encodes the architecture as its wire `u16` tag.
    pub const fn to_u16(self) -> u16 {
        self as u16
    }

    /// Decodes a wire `u16` tag into a `KernelArch`.
    pub const fn from_u16(raw: u16) -> Result<Self, SxkcError> {
        match raw {
            1 => Ok(Self::X86_64),
            2 => Ok(Self::Aarch64),
            _ => Err(SxkcError::InvalidArch(raw)),
        }
    }
}

/// Classification of a physical RAM reservation preserved across microkernel `hotswap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PhysRangeKind {
    /// Physical pages backing live user-space Protection Domains.
    UserPd = 1,
    /// Active PCIe / GPU / NIC DMA ring or bounce buffer (no bus reset).
    DmaBuffer = 2,
    /// Live hardware scanout framebuffer (zero black-screen flicker).
    Framebuffer = 3,
    /// Physical memory holding the `SXKC` capsule itself during handoff.
    SxkcCapsule = 4,
}

impl PhysRangeKind {
    /// Encodes the range kind as its wire `u8` tag.
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a wire `u8` tag into a `PhysRangeKind`.
    pub const fn from_u8(raw: u8) -> Result<Self, SxkcError> {
        match raw {
            1 => Ok(Self::UserPd),
            2 => Ok(Self::DmaBuffer),
            3 => Ok(Self::Framebuffer),
            4 => Ok(Self::SxkcCapsule),
            _ => Err(SxkcError::InvalidPhysRangeKind(raw)),
        }
    }
}

/// Metadata header for a SexOS `SXKC` v1 microkernel state capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SxkcHeader {
    /// Target CPU architecture (`X86_64` or `Aarch64`).
    pub arch: KernelArch,
    /// Kernel-to-kernel handoff ABI version (must be non-zero).
    pub abi_version: u16,
    /// Outgoing microkernel build epoch.
    pub old_kernel_epoch: u64,
    /// Incoming microkernel build epoch (must satisfy `new_kernel_epoch > old_kernel_epoch`).
    pub new_kernel_epoch: u64,
    /// Monotonic kernel clock reading in nanoseconds at quiesce freeze.
    pub monotonic_ns: u64,
    /// Raw hardware counter reading (`TSC` on `X86_64`, `CNTPCT_EL0` on `Aarch64`).
    pub tsc_or_cntpct: u64,
    /// Hardware counter tick frequency in Hz (must be non-zero).
    pub freq_hz: u64,
    /// Canonical SHA-256 digest of the complete capability table proving zero inflation.
    pub capability_table_sha256: [u8; 32],
}

/// Live user-space Protection Domain preserved across microkernel `hotswap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedPd {
    /// Unique non-zero Protection Domain identifier.
    pub pd_id: u64,
    /// 4 KiB-aligned non-zero physical address of root page table (`CR3` / `TTBR0_EL1`).
    pub root_pt_pa: u64,
    /// Hardware protection key (`PKU`) on `X86_64` or `ASID` on `Aarch64`.
    pub pku_or_asid: u32,
    /// Parent PD identifier (`0` for root Protection Domains).
    pub parent_pd: u64,
}

/// Runnable or blocked kernel-scheduled Task preserved across microkernel `hotswap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedTask {
    /// Unique non-zero task identifier.
    pub task_id: u64,
    /// Owning Protection Domain identifier (must exist in `SxkcCapsule::pds`).
    pub pd_id: u64,
    /// Saved instruction pointer (`RIP` / `ELR_EL1`).
    pub ip: u64,
    /// Saved stack pointer (`RSP` / `SP_EL0`).
    pub sp: u64,
    /// Static/base scheduler priority.
    pub priority: u8,
    /// Non-zero bitmask of permitted CPUs.
    pub cpu_affinity_mask: u64,
}

/// Single capability table entry preserved across microkernel `hotswap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedCapEntry {
    /// Unique non-zero capability slot identifier.
    pub cap_id: u64,
    /// Owning Protection Domain (must exist in `SxkcCapsule::pds`).
    pub owner_pd: u64,
    /// Target Protection Domain (`0` for kernel/global object, otherwise must exist in `pds`).
    pub target_pd: u64,
    /// Non-zero capability rights bitmask.
    pub rights_mask: u64,
}

/// Reserved physical memory region preserved untouched across microkernel `hotswap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReservedPhysRange {
    /// 4 KiB-aligned starting physical address.
    pub base_pa: u64,
    /// Non-zero 4 KiB-aligned byte length (`base_pa + len_bytes` must not overflow `u64`).
    pub len_bytes: u64,
    /// Purpose of the preserved physical memory region.
    pub kind: PhysRangeKind,
}

/// Complete SexOS `SXKC` v1 Zero-Reboot Live Microkernel State Capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SxkcCapsule {
    /// Fixed capsule header, monotonic clock anchor, epoch, and capability digest.
    pub header: SxkcHeader,
    /// All live Protection Domains.
    pub pds: Vec<PreservedPd>,
    /// All runnable/blocked Tasks.
    pub tasks: Vec<PreservedTask>,
    /// Complete Capability Table.
    pub caps: Vec<PreservedCapEntry>,
    /// Pairwise non-overlapping 4 KiB-aligned reserved physical RAM ranges.
    pub phys_ranges: Vec<ReservedPhysRange>,
}

/// Errors returned when validating, encoding, or decoding an `SXKC` v1 capsule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SxkcError {
    /// Capsule byte slice is shorter than `SXKC_HEADER_LEN + SHA256_DIGEST_LEN`.
    Truncated,
    /// Capsule exceeds `MAX_CAPSULE_BYTES`.
    CapsuleTooLarge,
    /// Leading 4 bytes do not match `SXKC_MAGIC`.
    InvalidMagic,
    /// Unsupported wire format version (expected `SXKC_VERSION_V1`).
    UnsupportedVersion(u16),
    /// Unknown `KernelArch` wire tag.
    InvalidArch(u16),
    /// Header `abi_version` is zero.
    InvalidAbiVersion,
    /// Non-zero reserved header field.
    NonZeroReserved,
    /// Unknown `PhysRangeKind` wire tag.
    InvalidPhysRangeKind(u8),
    /// Incoming kernel epoch is not strictly greater than outgoing kernel epoch.
    RollbackEpoch { old_epoch: u64, new_epoch: u64 },
    /// Capsule old epoch is older than the verifier's minimum accepted epoch.
    StaleEpoch { found_old_epoch: u64, min_old_epoch: u64 },
    /// Capsule architecture does not match the incoming kernel's architecture.
    ArchMismatch { expected: KernelArch, found: KernelArch },
    /// Monotonic clock anchor has `freq_hz == 0`.
    InvalidClockFrequency,
    /// Collection count exceeds protocol hard cap.
    CountExceedsLimit,
    /// Wire byte length does not match header counts (truncated or trailing garbage).
    LengthMismatch { expected: usize, actual: usize },
    /// FIPS 180-4 SHA-256 integrity trailer verification failed (tamper detected).
    IntegrityMismatch,
    /// Capability table digest does not match `header.capability_table_sha256`
    /// (capability inflation or tampering detected).
    CapabilityTableDigestMismatch,
    /// `PreservedPd::pd_id` is zero.
    InvalidPdId,
    /// Duplicate `PreservedPd::pd_id`.
    DuplicatePdId(u64),
    /// `PreservedPd::root_pt_pa` is zero or not 4 KiB-aligned.
    UnalignedPageTableRoot { pd_id: u64, root_pt_pa: u64 },
    /// `PreservedPd::parent_pd` is self-referential or does not exist in `pds`.
    InvalidParentPd { pd_id: u64, parent_pd: u64 },
    /// `PreservedTask::task_id` is zero.
    InvalidTaskId,
    /// Duplicate `PreservedTask::task_id`.
    DuplicateTaskId(u64),
    /// Task references a `pd_id` not present in `pds`.
    OrphanTask { task_id: u64, pd_id: u64 },
    /// Task has `cpu_affinity_mask == 0`.
    ZeroCpuAffinity { task_id: u64 },
    /// `PreservedCapEntry::cap_id` is zero.
    InvalidCapId,
    /// Duplicate `PreservedCapEntry::cap_id`.
    DuplicateCapId(u64),
    /// Capability references an unknown `owner_pd`.
    OrphanCapOwner { cap_id: u64, owner_pd: u64 },
    /// Capability references an unknown non-zero `target_pd`.
    OrphanCapTarget { cap_id: u64, target_pd: u64 },
    /// Capability has `rights_mask == 0`.
    EmptyCapRights { cap_id: u64 },
    /// Physical RAM range has zero length.
    ZeroLengthPhysRange { base_pa: u64 },
    /// Physical RAM range `base_pa` or `len_bytes` is not 4 KiB-aligned.
    UnalignedPhysRange { base_pa: u64, len_bytes: u64 },
    /// Physical RAM range `base_pa + len_bytes` overflows `u64`.
    PhysRangeOverflow { base_pa: u64, len_bytes: u64 },
    /// Two reserved physical RAM ranges overlap.
    OverlappingPhysRanges { first_end_pa: u64, second_base_pa: u64 },
}

// ============================================================================
// Canonical Capability Table Digest (Zero Capability Inflation Proof)
// ============================================================================

/// Computes the canonical, order-independent FIPS 180-4 SHA-256 digest of a
/// capability table.
///
/// Entries are canonically sorted by `(cap_id, owner_pd, target_pd, rights_mask)`
/// prior to hashing with the domain separator `SXKC-CAP-TABLE-V1\0`. Any added,
/// removed, or right-inflated capability changes the digest.
pub fn compute_capability_table_sha256(caps: &[PreservedCapEntry]) -> [u8; 32] {
    let mut sorted: Vec<(u64, u64, u64, u64)> = Vec::with_capacity(caps.len());
    for cap in caps {
        sorted.push((cap.cap_id, cap.owner_pd, cap.target_pd, cap.rights_mask));
    }
    sorted.sort_unstable();

    let mut hasher = Sha256::new();
    hasher.update(CAP_TABLE_HASH_DOMAIN);
    hasher.update(&(sorted.len() as u64).to_le_bytes());
    for (cap_id, owner_pd, target_pd, rights_mask) in sorted {
        hasher.update(&cap_id.to_le_bytes());
        hasher.update(&owner_pd.to_le_bytes());
        hasher.update(&target_pd.to_le_bytes());
        hasher.update(&rights_mask.to_le_bytes());
    }
    hasher.finalize()
}

// ============================================================================
// Capsule Validation
// ============================================================================

impl SxkcCapsule {
    /// Validates all `SXKC` v1 structural, alignment, anti-rollback, referential,
    /// non-overlap, and zero-capability-inflation invariants.
    pub fn validate(&self) -> Result<(), SxkcError> {
        if self.header.abi_version == 0 {
            return Err(SxkcError::InvalidAbiVersion);
        }
        if self.header.new_kernel_epoch <= self.header.old_kernel_epoch {
            return Err(SxkcError::RollbackEpoch {
                old_epoch: self.header.old_kernel_epoch,
                new_epoch: self.header.new_kernel_epoch,
            });
        }
        if self.header.freq_hz == 0 {
            return Err(SxkcError::InvalidClockFrequency);
        }

        if self.pds.len() > MAX_PDS
            || self.tasks.len() > MAX_TASKS
            || self.caps.len() > MAX_CAPS
            || self.phys_ranges.len() > MAX_PHYS_RANGES
        {
            return Err(SxkcError::CountExceedsLimit);
        }

        // 1. Validate Protection Domains and build sorted PD ID index.
        let mut pd_ids: Vec<u64> = Vec::with_capacity(self.pds.len());
        for pd in &self.pds {
            if pd.pd_id == 0 {
                return Err(SxkcError::InvalidPdId);
            }
            if pd.root_pt_pa == 0 || (pd.root_pt_pa & (PAGE_SIZE - 1)) != 0 {
                return Err(SxkcError::UnalignedPageTableRoot {
                    pd_id: pd.pd_id,
                    root_pt_pa: pd.root_pt_pa,
                });
            }
            pd_ids.push(pd.pd_id);
        }
        pd_ids.sort_unstable();
        for pair in pd_ids.windows(2) {
            if pair[0] == pair[1] {
                return Err(SxkcError::DuplicatePdId(pair[0]));
            }
        }
        for pd in &self.pds {
            if pd.parent_pd != 0
                && (pd.parent_pd == pd.pd_id || pd_ids.binary_search(&pd.parent_pd).is_err())
            {
                return Err(SxkcError::InvalidParentPd {
                    pd_id: pd.pd_id,
                    parent_pd: pd.parent_pd,
                });
            }
        }

        // 2. Validate Tasks (unique non-zero IDs, non-orphan pd_id, non-zero affinity).
        let mut task_ids: Vec<u64> = Vec::with_capacity(self.tasks.len());
        for task in &self.tasks {
            if task.task_id == 0 {
                return Err(SxkcError::InvalidTaskId);
            }
            if pd_ids.binary_search(&task.pd_id).is_err() {
                return Err(SxkcError::OrphanTask {
                    task_id: task.task_id,
                    pd_id: task.pd_id,
                });
            }
            if task.cpu_affinity_mask == 0 {
                return Err(SxkcError::ZeroCpuAffinity {
                    task_id: task.task_id,
                });
            }
            task_ids.push(task.task_id);
        }
        task_ids.sort_unstable();
        for pair in task_ids.windows(2) {
            if pair[0] == pair[1] {
                return Err(SxkcError::DuplicateTaskId(pair[0]));
            }
        }

        // 3. Validate Capability Table & canonical zero-inflation digest.
        let mut cap_ids: Vec<u64> = Vec::with_capacity(self.caps.len());
        for cap in &self.caps {
            if cap.cap_id == 0 {
                return Err(SxkcError::InvalidCapId);
            }
            if pd_ids.binary_search(&cap.owner_pd).is_err() {
                return Err(SxkcError::OrphanCapOwner {
                    cap_id: cap.cap_id,
                    owner_pd: cap.owner_pd,
                });
            }
            if cap.target_pd != 0 && pd_ids.binary_search(&cap.target_pd).is_err() {
                return Err(SxkcError::OrphanCapTarget {
                    cap_id: cap.cap_id,
                    target_pd: cap.target_pd,
                });
            }
            if cap.rights_mask == 0 {
                return Err(SxkcError::EmptyCapRights { cap_id: cap.cap_id });
            }
            cap_ids.push(cap.cap_id);
        }
        cap_ids.sort_unstable();
        for pair in cap_ids.windows(2) {
            if pair[0] == pair[1] {
                return Err(SxkcError::DuplicateCapId(pair[0]));
            }
        }

        let computed_cap_digest = compute_capability_table_sha256(&self.caps);
        if !ct_eq_32(&self.header.capability_table_sha256, &computed_cap_digest) {
            return Err(SxkcError::CapabilityTableDigestMismatch);
        }

        // 4. Validate Reserved Physical RAM Ranges (4 KiB-aligned, no overflow, pairwise disjoint).
        let mut intervals: Vec<(u64, u64)> = Vec::with_capacity(self.phys_ranges.len());
        for r in &self.phys_ranges {
            if r.len_bytes == 0 {
                return Err(SxkcError::ZeroLengthPhysRange { base_pa: r.base_pa });
            }
            if (r.base_pa & (PAGE_SIZE - 1)) != 0 || (r.len_bytes & (PAGE_SIZE - 1)) != 0 {
                return Err(SxkcError::UnalignedPhysRange {
                    base_pa: r.base_pa,
                    len_bytes: r.len_bytes,
                });
            }
            let end_pa = r
                .base_pa
                .checked_add(r.len_bytes)
                .ok_or(SxkcError::PhysRangeOverflow {
                    base_pa: r.base_pa,
                    len_bytes: r.len_bytes,
                })?;
            intervals.push((r.base_pa, end_pa));
        }
        intervals.sort_unstable();
        for pair in intervals.windows(2) {
            let first_end_pa = pair[0].1;
            let second_base_pa = pair[1].0;
            if first_end_pa > second_base_pa {
                return Err(SxkcError::OverlappingPhysRanges {
                    first_end_pa,
                    second_base_pa,
                });
            }
        }

        Ok(())
    }
}

// ============================================================================
// Wire Encoder & Decoder
// ============================================================================

fn expected_wire_len(
    pd_count: usize,
    task_count: usize,
    cap_count: usize,
    phys_range_count: usize,
) -> Result<usize, SxkcError> {
    let pds_bytes = pd_count
        .checked_mul(PRESERVED_PD_WIRE_LEN)
        .ok_or(SxkcError::CapsuleTooLarge)?;
    let tasks_bytes = task_count
        .checked_mul(PRESERVED_TASK_WIRE_LEN)
        .ok_or(SxkcError::CapsuleTooLarge)?;
    let caps_bytes = cap_count
        .checked_mul(PRESERVED_CAP_WIRE_LEN)
        .ok_or(SxkcError::CapsuleTooLarge)?;
    let ranges_bytes = phys_range_count
        .checked_mul(RESERVED_PHYS_RANGE_WIRE_LEN)
        .ok_or(SxkcError::CapsuleTooLarge)?;

    let total = SXKC_HEADER_LEN
        .checked_add(pds_bytes)
        .and_then(|n| n.checked_add(tasks_bytes))
        .and_then(|n| n.checked_add(caps_bytes))
        .and_then(|n| n.checked_add(ranges_bytes))
        .and_then(|n| n.checked_add(SHA256_DIGEST_LEN))
        .ok_or(SxkcError::CapsuleTooLarge)?;

    if total > MAX_CAPSULE_BYTES {
        return Err(SxkcError::CapsuleTooLarge);
    }
    Ok(total)
}

/// Validates and serializes an `SxkcCapsule` into its sealed `SXKC` v1 binary
/// wire representation with a trailing FIPS 180-4 SHA-256 integrity digest.
pub fn encode_kernel_capsule(capsule: &SxkcCapsule) -> Result<Vec<u8>, SxkcError> {
    capsule.validate()?;

    let total_len = expected_wire_len(
        capsule.pds.len(),
        capsule.tasks.len(),
        capsule.caps.len(),
        capsule.phys_ranges.len(),
    )?;

    let mut out = Vec::with_capacity(total_len);

    // Fixed 100-byte header (little-endian).
    out.extend_from_slice(&SXKC_MAGIC);
    out.extend_from_slice(&SXKC_VERSION_V1.to_le_bytes());
    out.extend_from_slice(&capsule.header.arch.to_u16().to_le_bytes());
    out.extend_from_slice(&capsule.header.abi_version.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&capsule.header.old_kernel_epoch.to_le_bytes());
    out.extend_from_slice(&capsule.header.new_kernel_epoch.to_le_bytes());
    out.extend_from_slice(&capsule.header.monotonic_ns.to_le_bytes());
    out.extend_from_slice(&capsule.header.tsc_or_cntpct.to_le_bytes());
    out.extend_from_slice(&capsule.header.freq_hz.to_le_bytes());
    out.extend_from_slice(&capsule.header.capability_table_sha256);
    out.extend_from_slice(&(capsule.pds.len() as u32).to_le_bytes());
    out.extend_from_slice(&(capsule.tasks.len() as u32).to_le_bytes());
    out.extend_from_slice(&(capsule.caps.len() as u32).to_le_bytes());
    out.extend_from_slice(&(capsule.phys_ranges.len() as u32).to_le_bytes());

    // Protection Domains.
    for pd in &capsule.pds {
        out.extend_from_slice(&pd.pd_id.to_le_bytes());
        out.extend_from_slice(&pd.root_pt_pa.to_le_bytes());
        out.extend_from_slice(&pd.pku_or_asid.to_le_bytes());
        out.extend_from_slice(&pd.parent_pd.to_le_bytes());
    }

    // Runnable/Blocked Tasks.
    for task in &capsule.tasks {
        out.extend_from_slice(&task.task_id.to_le_bytes());
        out.extend_from_slice(&task.pd_id.to_le_bytes());
        out.extend_from_slice(&task.ip.to_le_bytes());
        out.extend_from_slice(&task.sp.to_le_bytes());
        out.push(task.priority);
        out.extend_from_slice(&task.cpu_affinity_mask.to_le_bytes());
    }

    // Complete Capability Table.
    for cap in &capsule.caps {
        out.extend_from_slice(&cap.cap_id.to_le_bytes());
        out.extend_from_slice(&cap.owner_pd.to_le_bytes());
        out.extend_from_slice(&cap.target_pd.to_le_bytes());
        out.extend_from_slice(&cap.rights_mask.to_le_bytes());
    }

    // Reserved Physical RAM Ranges.
    for r in &capsule.phys_ranges {
        out.extend_from_slice(&r.base_pa.to_le_bytes());
        out.extend_from_slice(&r.len_bytes.to_le_bytes());
        out.push(r.kind.to_u8());
    }

    // FIPS 180-4 SHA-256 integrity seal over the entire serialized capsule body.
    let digest = sha256(&out);
    out.extend_from_slice(&digest);

    Ok(out)
}

#[inline]
fn read_u16_le(buf: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
}

#[inline]
fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

#[inline]
fn read_u64_le(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
        buf[offset + 4],
        buf[offset + 5],
        buf[offset + 6],
        buf[offset + 7],
    ])
}

/// Decodes and fully verifies an `SXKC` v1 binary microkernel state capsule.
///
/// Verification order:
/// 1. Bounds check (`SXKC_HEADER_LEN + SHA256_DIGEST_LEN ..= MAX_CAPSULE_BYTES`).
/// 2. Constant-time FIPS 180-4 SHA-256 integrity seal verification over the
///    entire payload prior to allocating any collections.
/// 3. Magic, version, architecture, reserved field, count bounds, and exact
///    byte-length verification (rejects truncated or trailing bytes).
/// 4. Full semantic validation (`SxkcCapsule::validate`), including monotonic
///    anti-rollback epoch, 4 KiB page-table & physical range alignment,
///    pairwise non-overlapping physical RAM reservations, non-orphan tasks and
///    capabilities, and constant-time `capability_table_sha256` verification.
pub fn decode_kernel_capsule(bytes: &[u8]) -> Result<SxkcCapsule, SxkcError> {
    if bytes.len() < SXKC_HEADER_LEN + SHA256_DIGEST_LEN {
        return Err(SxkcError::Truncated);
    }
    if bytes.len() > MAX_CAPSULE_BYTES {
        return Err(SxkcError::CapsuleTooLarge);
    }

    // Verify SHA-256 integrity seal before trusting any untrusted fields.
    let body_len = bytes.len() - SHA256_DIGEST_LEN;
    let body = &bytes[..body_len];
    let mut stored_digest = [0u8; SHA256_DIGEST_LEN];
    stored_digest.copy_from_slice(&bytes[body_len..]);
    let computed_digest = sha256(body);
    if !ct_eq_32(&stored_digest, &computed_digest) {
        return Err(SxkcError::IntegrityMismatch);
    }

    if body[0..4] != SXKC_MAGIC {
        return Err(SxkcError::InvalidMagic);
    }
    let version = read_u16_le(body, 4);
    if version != SXKC_VERSION_V1 {
        return Err(SxkcError::UnsupportedVersion(version));
    }
    let arch = KernelArch::from_u16(read_u16_le(body, 6))?;
    let abi_version = read_u16_le(body, 8);
    let reserved = read_u16_le(body, 10);
    if reserved != 0 {
        return Err(SxkcError::NonZeroReserved);
    }

    let old_kernel_epoch = read_u64_le(body, 12);
    let new_kernel_epoch = read_u64_le(body, 20);
    let monotonic_ns = read_u64_le(body, 28);
    let tsc_or_cntpct = read_u64_le(body, 36);
    let freq_hz = read_u64_le(body, 44);

    let mut capability_table_sha256 = [0u8; 32];
    capability_table_sha256.copy_from_slice(&body[52..84]);

    let pd_count = read_u32_le(body, 84) as usize;
    let task_count = read_u32_le(body, 88) as usize;
    let cap_count = read_u32_le(body, 92) as usize;
    let phys_range_count = read_u32_le(body, 96) as usize;

    if pd_count > MAX_PDS
        || task_count > MAX_TASKS
        || cap_count > MAX_CAPS
        || phys_range_count > MAX_PHYS_RANGES
    {
        return Err(SxkcError::CountExceedsLimit);
    }

    let expected = expected_wire_len(pd_count, task_count, cap_count, phys_range_count)?;
    if bytes.len() != expected {
        return Err(SxkcError::LengthMismatch {
            expected,
            actual: bytes.len(),
        });
    }

    let mut cursor = SXKC_HEADER_LEN;

    let mut pds = Vec::with_capacity(pd_count);
    for _ in 0..pd_count {
        let pd_id = read_u64_le(body, cursor);
        let root_pt_pa = read_u64_le(body, cursor + 8);
        let pku_or_asid = read_u32_le(body, cursor + 16);
        let parent_pd = read_u64_le(body, cursor + 20);
        pds.push(PreservedPd {
            pd_id,
            root_pt_pa,
            pku_or_asid,
            parent_pd,
        });
        cursor += PRESERVED_PD_WIRE_LEN;
    }

    let mut tasks = Vec::with_capacity(task_count);
    for _ in 0..task_count {
        let task_id = read_u64_le(body, cursor);
        let pd_id = read_u64_le(body, cursor + 8);
        let ip = read_u64_le(body, cursor + 16);
        let sp = read_u64_le(body, cursor + 24);
        let priority = body[cursor + 32];
        let cpu_affinity_mask = read_u64_le(body, cursor + 33);
        tasks.push(PreservedTask {
            task_id,
            pd_id,
            ip,
            sp,
            priority,
            cpu_affinity_mask,
        });
        cursor += PRESERVED_TASK_WIRE_LEN;
    }

    let mut caps = Vec::with_capacity(cap_count);
    for _ in 0..cap_count {
        let cap_id = read_u64_le(body, cursor);
        let owner_pd = read_u64_le(body, cursor + 8);
        let target_pd = read_u64_le(body, cursor + 16);
        let rights_mask = read_u64_le(body, cursor + 24);
        caps.push(PreservedCapEntry {
            cap_id,
            owner_pd,
            target_pd,
            rights_mask,
        });
        cursor += PRESERVED_CAP_WIRE_LEN;
    }

    let mut phys_ranges = Vec::with_capacity(phys_range_count);
    for _ in 0..phys_range_count {
        let base_pa = read_u64_le(body, cursor);
        let len_bytes = read_u64_le(body, cursor + 8);
        let kind = PhysRangeKind::from_u8(body[cursor + 16])?;
        phys_ranges.push(ReservedPhysRange {
            base_pa,
            len_bytes,
            kind,
        });
        cursor += RESERVED_PHYS_RANGE_WIRE_LEN;
    }

    let capsule = SxkcCapsule {
        header: SxkcHeader {
            arch,
            abi_version,
            old_kernel_epoch,
            new_kernel_epoch,
            monotonic_ns,
            tsc_or_cntpct,
            freq_hz,
            capability_table_sha256,
        },
        pds,
        tasks,
        caps,
        phys_ranges,
    };

    capsule.validate()?;
    Ok(capsule)
}

/// Decodes an `SXKC` v1 capsule and additionally enforces the incoming kernel's
/// expected architecture, minimum outgoing epoch (anti-rollback against a
/// caller-trusted anchor), and pre-swap frozen capability table SHA-256 digest.
pub fn decode_kernel_capsule_verified(
    bytes: &[u8],
    expected_arch: KernelArch,
    min_old_epoch: u64,
    expected_cap_sha256: &[u8; 32],
) -> Result<SxkcCapsule, SxkcError> {
    let capsule = decode_kernel_capsule(bytes)?;
    if capsule.header.arch != expected_arch {
        return Err(SxkcError::ArchMismatch {
            expected: expected_arch,
            found: capsule.header.arch,
        });
    }
    if capsule.header.old_kernel_epoch < min_old_epoch {
        return Err(SxkcError::StaleEpoch {
            found_old_epoch: capsule.header.old_kernel_epoch,
            min_old_epoch,
        });
    }
    if !ct_eq_32(&capsule.header.capability_table_sha256, expected_cap_sha256) {
        return Err(SxkcError::CapabilityTableDigestMismatch);
    }
    Ok(capsule)
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_capsule(arch: KernelArch) -> SxkcCapsule {
        let pds = vec![
            PreservedPd {
                pd_id: 1,
                root_pt_pa: 0x0010_0000,
                pku_or_asid: if arch == KernelArch::X86_64 { 0x0001 } else { 0x0101 },
                parent_pd: 0,
            },
            PreservedPd {
                pd_id: 2,
                root_pt_pa: 0x0020_0000,
                pku_or_asid: if arch == KernelArch::X86_64 { 0x0002 } else { 0x0102 },
                parent_pd: 1,
            },
            PreservedPd {
                pd_id: 3,
                root_pt_pa: 0x0030_0000,
                pku_or_asid: if arch == KernelArch::X86_64 { 0x0003 } else { 0x0103 },
                parent_pd: 1,
            },
        ];

        let tasks = vec![
            PreservedTask {
                task_id: 10,
                pd_id: 1,
                ip: 0x0000_7fff_0001_2340,
                sp: 0x0000_7fff_f000_8000,
                priority: 120,
                cpu_affinity_mask: 0x0000_0000_0000_000f,
            },
            PreservedTask {
                task_id: 20,
                pd_id: 2,
                ip: 0x0000_7fff_0002_5678,
                sp: 0x0000_7fff_e000_4000,
                priority: 200,
                cpu_affinity_mask: 0x0000_0000_0000_00ff,
            },
            PreservedTask {
                task_id: 30,
                pd_id: 3,
                ip: 0x0000_7fff_0003_9abc,
                sp: 0x0000_7fff_d000_2000,
                priority: 64,
                cpu_affinity_mask: 0x0000_0000_0000_0001,
            },
        ];

        let caps = vec![
            PreservedCapEntry {
                cap_id: 100,
                owner_pd: 1,
                target_pd: 0,
                rights_mask: 0x0000_0000_0000_000f,
            },
            PreservedCapEntry {
                cap_id: 101,
                owner_pd: 2,
                target_pd: 1,
                rights_mask: 0x0000_0000_0000_0003,
            },
            PreservedCapEntry {
                cap_id: 102,
                owner_pd: 3,
                target_pd: 2,
                rights_mask: 0x0000_0000_0000_0005,
            },
        ];

        let phys_ranges = vec![
            ReservedPhysRange {
                base_pa: 0x0100_0000,
                len_bytes: 0x0040_0000,
                kind: PhysRangeKind::UserPd,
            },
            ReservedPhysRange {
                base_pa: 0x0200_0000,
                len_bytes: 0x0020_0000,
                kind: PhysRangeKind::DmaBuffer,
            },
            ReservedPhysRange {
                base_pa: 0x0400_0000,
                len_bytes: 0x0100_0000,
                kind: PhysRangeKind::Framebuffer,
            },
            ReservedPhysRange {
                base_pa: 0x0800_0000,
                len_bytes: 0x0001_0000,
                kind: PhysRangeKind::SxkcCapsule,
            },
        ];

        let capability_table_sha256 = compute_capability_table_sha256(&caps);

        SxkcCapsule {
            header: SxkcHeader {
                arch,
                abi_version: 1,
                old_kernel_epoch: 40,
                new_kernel_epoch: 41,
                monotonic_ns: 987_654_321_000,
                tsc_or_cntpct: if arch == KernelArch::X86_64 {
                    3_141_592_653_589
                } else {
                    24_000_000_123
                },
                freq_hz: if arch == KernelArch::X86_64 {
                    3_200_000_000
                } else {
                    24_000_000
                },
                capability_table_sha256,
            },
            pds,
            tasks,
            caps,
            phys_ranges,
        }
    }

    #[test]
    fn roundtrip_x86_64_full_capsule() {
        let capsule = sample_capsule(KernelArch::X86_64);
        let wire = encode_kernel_capsule(&capsule).expect("x86_64 encode must succeed");
        assert_eq!(&wire[0..4], &SXKC_MAGIC);
        let decoded = decode_kernel_capsule(&wire).expect("x86_64 decode must succeed");
        assert_eq!(decoded, capsule);
    }

    #[test]
    fn roundtrip_aarch64_full_capsule() {
        let capsule = sample_capsule(KernelArch::Aarch64);
        let wire = encode_kernel_capsule(&capsule).expect("aarch64 encode must succeed");
        assert_eq!(&wire[0..4], &SXKC_MAGIC);
        let decoded = decode_kernel_capsule(&wire).expect("aarch64 decode must succeed");
        assert_eq!(decoded, capsule);
    }

    #[test]
    fn reject_unaligned_page_table_root() {
        let mut capsule = sample_capsule(KernelArch::X86_64);
        capsule.pds[1].root_pt_pa = 0x0020_0001; // not 4 KiB-aligned
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::UnalignedPageTableRoot {
                pd_id: 2,
                root_pt_pa: 0x0020_0001,
            })
        );

        capsule.pds[1].root_pt_pa = 0; // null CR3/TTBR0 forbidden
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::UnalignedPageTableRoot {
                pd_id: 2,
                root_pt_pa: 0,
            })
        );
    }

    #[test]
    fn reject_overlapping_phys_ranges() {
        let mut capsule = sample_capsule(KernelArch::X86_64);
        // Adjacent non-overlapping ranges must be accepted.
        capsule.phys_ranges.push(ReservedPhysRange {
            base_pa: 0x0140_0000, // touches end of [0x0100_0000..0x0140_0000)
            len_bytes: 0x0001_0000,
            kind: PhysRangeKind::UserPd,
        });
        assert!(encode_kernel_capsule(&capsule).is_ok());

        // Partial overlap with [0x0100_0000..0x0140_0000) must be rejected.
        capsule.phys_ranges.push(ReservedPhysRange {
            base_pa: 0x013f_f000,
            len_bytes: 0x0002_0000,
            kind: PhysRangeKind::DmaBuffer,
        });
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::OverlappingPhysRanges {
                first_end_pa: 0x0140_0000,
                second_base_pa: 0x013f_f000,
            })
        );
    }

    #[test]
    fn reject_unaligned_zero_and_overflow_phys_range() {
        let mut capsule = sample_capsule(KernelArch::Aarch64);

        capsule.phys_ranges[0].base_pa = 0x0100_0800;
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::UnalignedPhysRange {
                base_pa: 0x0100_0800,
                len_bytes: 0x0040_0000,
            })
        );

        capsule.phys_ranges[0].base_pa = 0x0100_0000;
        capsule.phys_ranges[0].len_bytes = 0;
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::ZeroLengthPhysRange {
                base_pa: 0x0100_0000,
            })
        );

        capsule.phys_ranges[0].base_pa = u64::MAX - PAGE_SIZE + 1;
        capsule.phys_ranges[0].len_bytes = PAGE_SIZE * 2;
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::PhysRangeOverflow {
                base_pa: u64::MAX - PAGE_SIZE + 1,
                len_bytes: PAGE_SIZE * 2,
            })
        );
    }

    #[test]
    fn reject_anti_rollback_kernel_epoch() {
        let mut capsule = sample_capsule(KernelArch::X86_64);
        // Same-epoch replay must be refused.
        capsule.header.new_kernel_epoch = capsule.header.old_kernel_epoch;
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::RollbackEpoch {
                old_epoch: 40,
                new_epoch: 40,
            })
        );

        // Downgrade epoch must be refused.
        capsule.header.new_kernel_epoch = 39;
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::RollbackEpoch {
                old_epoch: 40,
                new_epoch: 39,
            })
        );
    }

    #[test]
    fn reject_capability_inflation_digest_mismatch() {
        let mut capsule = sample_capsule(KernelArch::X86_64);
        let original_digest = capsule.header.capability_table_sha256;

        // Reordering capability entries produces the exact same canonical digest.
        capsule.caps.reverse();
        assert_eq!(
            compute_capability_table_sha256(&capsule.caps),
            original_digest
        );
        assert!(encode_kernel_capsule(&capsule).is_ok());

        // Inflating a capability's rights_mask without updating the sealed digest must fail.
        capsule.caps[0].rights_mask |= 0x8000_0000_0000_0000;
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::CapabilityTableDigestMismatch)
        );

        // Restoring rights_mask and injecting an extra capability must also fail.
        capsule = sample_capsule(KernelArch::X86_64);
        capsule.caps.push(PreservedCapEntry {
            cap_id: 999,
            owner_pd: 2,
            target_pd: 0,
            rights_mask: 0xffff,
        });
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::CapabilityTableDigestMismatch)
        );
    }

    #[test]
    fn reject_orphan_task_unknown_pd() {
        let mut capsule = sample_capsule(KernelArch::Aarch64);
        capsule.tasks.push(PreservedTask {
            task_id: 99,
            pd_id: 777, // does not exist in capsule.pds
            ip: 0x4000,
            sp: 0x8000,
            priority: 10,
            cpu_affinity_mask: 0x1,
        });
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::OrphanTask {
                task_id: 99,
                pd_id: 777,
            })
        );
    }

    #[test]
    fn reject_orphan_capability_owner_and_target() {
        let mut capsule = sample_capsule(KernelArch::X86_64);
        capsule.caps[0].owner_pd = 404;
        capsule.header.capability_table_sha256 = compute_capability_table_sha256(&capsule.caps);
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::OrphanCapOwner {
                cap_id: 100,
                owner_pd: 404,
            })
        );

        let mut capsule = sample_capsule(KernelArch::X86_64);
        capsule.caps[1].target_pd = 505;
        capsule.header.capability_table_sha256 = compute_capability_table_sha256(&capsule.caps);
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::OrphanCapTarget {
                cap_id: 101,
                target_pd: 505,
            })
        );
    }

    #[test]
    fn reject_single_bit_sha256_tamper() {
        let capsule = sample_capsule(KernelArch::X86_64);
        let wire = encode_kernel_capsule(&capsule).expect("encode must succeed");

        // Flip 1 bit in header (epoch byte).
        let mut tampered_header = wire.clone();
        tampered_header[20] ^= 0x01;
        assert_eq!(
            decode_kernel_capsule(&tampered_header),
            Err(SxkcError::IntegrityMismatch)
        );

        // Flip 1 bit in serialized body (task/cap region).
        let mut tampered_body = wire.clone();
        let mid = wire.len() / 2;
        tampered_body[mid] ^= 0x80;
        assert_eq!(
            decode_kernel_capsule(&tampered_body),
            Err(SxkcError::IntegrityMismatch)
        );

        // Flip 1 bit in SHA-256 trailer itself.
        let mut tampered_trailer = wire.clone();
        let last = tampered_trailer.len() - 1;
        tampered_trailer[last] ^= 0x04;
        assert_eq!(
            decode_kernel_capsule(&tampered_trailer),
            Err(SxkcError::IntegrityMismatch)
        );
    }

    #[test]
    fn reject_bad_magic_version_and_trailing_bytes() {
        let capsule = sample_capsule(KernelArch::X86_64);
        let wire = encode_kernel_capsule(&capsule).expect("encode must succeed");

        // Re-sign a buffer with bad magic to verify header magic check after seal.
        let mut bad_magic = wire[..wire.len() - SHA256_DIGEST_LEN].to_vec();
        bad_magic[0] = b'X';
        let sig = sha256(&bad_magic);
        bad_magic.extend_from_slice(&sig);
        assert_eq!(
            decode_kernel_capsule(&bad_magic),
            Err(SxkcError::InvalidMagic)
        );

        // Re-sign a buffer with unsupported version 2.
        let mut bad_ver = wire[..wire.len() - SHA256_DIGEST_LEN].to_vec();
        bad_ver[4..6].copy_from_slice(&2u16.to_le_bytes());
        let sig = sha256(&bad_ver);
        bad_ver.extend_from_slice(&sig);
        assert_eq!(
            decode_kernel_capsule(&bad_ver),
            Err(SxkcError::UnsupportedVersion(2))
        );

        // Re-sign a buffer with 1 trailing garbage byte.
        let mut trailing = wire[..wire.len() - SHA256_DIGEST_LEN].to_vec();
        trailing.push(0xaa);
        let sig = sha256(&trailing);
        trailing.extend_from_slice(&sig);
        assert_eq!(
            decode_kernel_capsule(&trailing),
            Err(SxkcError::LengthMismatch {
                expected: wire.len(),
                actual: wire.len() + 1,
            })
        );
    }

    #[test]
    fn reject_duplicate_ids_and_invalid_clock_anchor() {
        let mut capsule = sample_capsule(KernelArch::X86_64);
        capsule.header.freq_hz = 0;
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::InvalidClockFrequency)
        );

        let mut capsule = sample_capsule(KernelArch::X86_64);
        capsule.pds[2].pd_id = capsule.pds[0].pd_id;
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::DuplicatePdId(1))
        );

        let mut capsule = sample_capsule(KernelArch::X86_64);
        capsule.tasks[1].task_id = capsule.tasks[0].task_id;
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::DuplicateTaskId(10))
        );

        let mut capsule = sample_capsule(KernelArch::X86_64);
        capsule.tasks[0].cpu_affinity_mask = 0;
        assert_eq!(
            encode_kernel_capsule(&capsule),
            Err(SxkcError::ZeroCpuAffinity { task_id: 10 })
        );
    }

    #[test]
    fn verified_handoff_enforces_arch_epoch_and_cap_digest() {
        let capsule = sample_capsule(KernelArch::Aarch64);
        let expected_cap = capsule.header.capability_table_sha256;
        let wire = encode_kernel_capsule(&capsule).expect("encode must succeed");

        // Matching handoff parameters succeed.
        let decoded =
            decode_kernel_capsule_verified(&wire, KernelArch::Aarch64, 40, &expected_cap)
                .expect("verified handoff must succeed");
        assert_eq!(decoded, capsule);

        // Wrong architecture refused.
        assert_eq!(
            decode_kernel_capsule_verified(&wire, KernelArch::X86_64, 40, &expected_cap),
            Err(SxkcError::ArchMismatch {
                expected: KernelArch::X86_64,
                found: KernelArch::Aarch64,
            })
        );

        // Stale epoch refused.
        assert_eq!(
            decode_kernel_capsule_verified(&wire, KernelArch::Aarch64, 41, &expected_cap),
            Err(SxkcError::StaleEpoch {
                found_old_epoch: 40,
                min_old_epoch: 41,
            })
        );

        // Capability inflation vs pre-swap frozen digest refused.
        let mut wrong_cap = expected_cap;
        wrong_cap[0] ^= 0xff;
        assert_eq!(
            decode_kernel_capsule_verified(&wire, KernelArch::Aarch64, 40, &wrong_cap),
            Err(SxkcError::CapabilityTableDigestMismatch)
        );
    }

    #[test]
    fn fips_180_4_sha256_known_vectors() {
        // SHA-256("")
        assert_eq!(
            sha256(b""),
            [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99,
                0x6f, 0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95,
                0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55,
            ]
        );
        // SHA-256("abc")
        assert_eq!(
            sha256(b"abc"),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d,
                0xae, 0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10,
                0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
            ]
        );
        // SHA-256("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")
        assert_eq!(
            sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            [
                0x24, 0x8d, 0x6a, 0x61, 0xd2, 0x06, 0x38, 0xb8, 0xe5, 0xc0, 0x26, 0x93, 0x0c,
                0x3e, 0x60, 0x39, 0xa3, 0x3c, 0xe4, 0x59, 0x64, 0xff, 0x21, 0x67, 0xf6, 0xec,
                0xed, 0xd4, 0x19, 0xdb, 0x06, 0xc1,
            ]
        );
    }
}
