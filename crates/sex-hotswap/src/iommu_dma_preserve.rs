// SPDX-License-Identifier: GPL-3.0-only
//! IOMMU DMAR & PCIe Device Lease Preservation across Live Kernel Hotswap.
//!
//! Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency,
//! integer-only (`+soft-float` safe) implementation of SexOS's hardware DMA and
//! PCIe device-lease state preservation table across an in-RAM `SXKC` live
//! kernel hotswap:
//!
//! - **Multi-Architecture IOMMU Root Preservation (`IommuDomainEntry`):**
//!   - Preserves active Intel VT-d (`IntelVtd`), AMD-Vi (`AmdVi`), and ARM
//!     SMMUv3 (`ArmSmmuV3`) domain root tables (`domain_id`, 4 KiB-aligned
//!     `iova_root_pa`, `owner_pd`, page-table depth, address width, and pinned
//!     `DmaMapping` IOVA->PA ranges with explicit R/W permissions).
//! - **PCIe Device Lease & MSI-X Preservation (`PreservedDeviceLease`, `MsiXVectorEntry`):**
//!   - Preserves active PCIe BDF (`segment:bus:device.function`), owning PD,
//!     IOMMU domain binding, BAR physical bases, bus-master state, and complete
//!     MSI-X interrupt vector routing tables (`vector_index`, `msg_addr`,
//!     `msg_data`, `target_cpu`, `target_irq`, `masked`).
//! - **Zero Cross-PD DMA Overlap & Kernel/SXKC Protection:**
//!   - Rejects any two distinct `owner_pd`s mapping overlapping physical DMA
//!     pages unless **both** mappings are explicitly marked
//!     `DmaPermissions::SharedReadOnly`.
//!   - Rejects any DMA mapping or IOMMU root page overlapping kernel-reserved
//!     or `SXKC` capsule physical memory ranges.
//!   - Rejects unaligned `iova_root_pa`, unaligned/unpinned DMA mappings,
//!     overflowing ranges, duplicate domains/BDFs/MSI-X vectors, and cross-PD
//!     device-lease ownership mismatches.
//! - **Deterministic Binary Codec + FIPS 180-4 SHA-256:**
//!   - Canonical little-endian wire format (`SXDM` v1) with trailing 32-byte
//!     FIPS 180-4 SHA-256 integrity digest verified in constant time.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

/// Four-byte magic prefix for SexOS IOMMU/DMA preservation tables.
pub const DMA_TABLE_MAGIC: [u8; 4] = *b"SXDM";

/// Wire format version 1 of the `SXDM` DMA preservation table.
pub const DMA_TABLE_VERSION_V1: u16 = 1;

/// Architectural page size (4 KiB) required for IOMMU root and DMA alignment.
pub const PAGE_SIZE_4K: u64 = 4096;

/// Mask for checking 4 KiB alignment (`addr & PAGE_ALIGN_MASK_4K == 0`).
pub const PAGE_ALIGN_MASK_4K: u64 = PAGE_SIZE_4K - 1;

/// Byte length of a FIPS 180-4 SHA-256 digest.
pub const SHA256_DIGEST_LEN: usize = 32;

/// Fixed byte length of the serialized `SXDM` header.
///
/// Layout (little-endian):
/// - `magic`: `[u8; 4]` (4)
/// - `version`: `u16` (2)
/// - `iommu_backend`: `u8` (1)
/// - `reserved_pad`: `u8` (1)
/// - `generation_epoch`: `u64` (8)
/// - `kernel_generation_from`: `u64` (8)
/// - `kernel_generation_to`: `u64` (8)
/// - `reserved_range_count`: `u32` (4)
/// - `domain_count`: `u32` (4)
/// - `device_lease_count`: `u32` (4)
/// - `header_flags`: `u32` (4)
/// Total = 48 bytes.
pub const DMA_TABLE_HEADER_LEN: usize = 48;

/// Maximum permitted wire size of a serialized `DmaPreservationTable` (8 MiB).
pub const MAX_DMA_TABLE_BYTES: usize = 8 * 1024 * 1024;

/// Maximum number of kernel/SXKC reserved physical ranges in a table.
pub const MAX_RESERVED_RANGES: usize = 256;

/// Maximum number of IOMMU domains in a table.
pub const MAX_IOMMU_DOMAINS: usize = 1024;

/// Maximum number of pinned DMA mappings per IOMMU domain.
pub const MAX_MAPPINGS_PER_DOMAIN: usize = 4096;

/// Maximum number of preserved PCIe device leases in a table.
pub const MAX_DEVICE_LEASES: usize = 1024;

/// Maximum number of MSI-X vectors per PCIe device (PCIe spec cap is 2048).
pub const MAX_MSIX_VECTORS_PER_DEVICE: usize = 2048;

/// Number of PCIe Base Address Registers per function.
pub const PCIE_BAR_COUNT: usize = 6;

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
            let take = core::cmp::min(64 - self.buffer_len, data.len());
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

        if offset < data.len() {
            let rem = data.len() - offset;
            self.buffer[..rem].copy_from_slice(&data[offset..]);
            self.buffer_len = rem;
        }
    }

    /// Finalizes the hash and returns the 32-byte digest.
    pub fn finalize(mut self) -> [u8; SHA256_DIGEST_LEN] {
        let total_bits = self.total_len.wrapping_mul(8);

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

        self.buffer[56..64].copy_from_slice(&total_bits.to_be_bytes());
        let block = self.buffer;
        Self::compress(&mut self.state, &block);

        let mut out = [0u8; SHA256_DIGEST_LEN];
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
pub fn sha256(data: &[u8]) -> [u8; SHA256_DIGEST_LEN] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

/// Constant-time 32-byte digest comparison.
fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

// ============================================================================
// Core Domain Types
// ============================================================================

/// Hardware IOMMU architecture whose DMAR/translation root tables are preserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum IommuBackend {
    /// Intel VT-d (DMAR root / context / second-level page tables).
    IntelVtd = 1,
    /// AMD-Vi (IOMMUv2 Device Table Entry + I/O page tables).
    AmdVi = 2,
    /// ARM SMMUv3 (Stream Table Entry + Stage-1/Stage-2 translation tables).
    ArmSmmuV3 = 3,
}

impl IommuBackend {
    /// Converts a wire byte into an [`IommuBackend`].
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::IntelVtd),
            2 => Some(Self::AmdVi),
            3 => Some(Self::ArmSmmuV3),
            _ => None,
        }
    }
}

/// DMA access permissions for a pinned IOVA -> PA mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DmaPermissions {
    /// Private read-only DMA mapping (not sharable across PDs).
    ReadOnly = 1,
    /// Private write-only DMA mapping.
    WriteOnly = 2,
    /// Private read-write DMA mapping.
    ReadWrite = 3,
    /// Explicitly shared read-only DMA mapping; the ONLY permission mode
    /// permitted to overlap physical pages across two different `owner_pd`s.
    SharedReadOnly = 4,
}

impl DmaPermissions {
    /// Converts a wire byte into [`DmaPermissions`].
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::ReadOnly),
            2 => Some(Self::WriteOnly),
            3 => Some(Self::ReadWrite),
            4 => Some(Self::SharedReadOnly),
            _ => None,
        }
    }

    /// Returns `true` if this mapping explicitly allows cross-PD read-only sharing.
    pub const fn is_shared_read_only(self) -> bool {
        matches!(self, Self::SharedReadOnly)
    }
}

/// Classification of physical memory ranges strictly off-limits to device DMA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ReservedRangeKind {
    /// Active kernel `.text`/`.rodata`/`.data`/`.bss` physical image.
    KernelImage = 1,
    /// Kernel heap / slab / page-table allocator memory.
    KernelHeap = 2,
    /// In-RAM `SXKC` live-hotswap kernel capsule staging buffer.
    SxkcCapsule = 3,
    /// Kernel handoff trampoline & boot stub physical pages.
    BootTrampoline = 4,
    /// ACPI / firmware reserved physical memory.
    AcpiFirmware = 5,
}

impl ReservedRangeKind {
    /// Converts a wire byte into a [`ReservedRangeKind`].
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::KernelImage),
            2 => Some(Self::KernelHeap),
            3 => Some(Self::SxkcCapsule),
            4 => Some(Self::BootTrampoline),
            5 => Some(Self::AcpiFirmware),
            _ => None,
        }
    }
}

/// A 4 KiB-aligned physical memory region forbidden as a DMA target or IOMMU root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReservedPhysRange {
    /// 4 KiB-aligned start physical address.
    pub start_pa: u64,
    /// Nonzero, 4 KiB-aligned byte length.
    pub size_bytes: u64,
    /// Classification of the protected region.
    pub kind: ReservedRangeKind,
}

impl ReservedPhysRange {
    /// Creates a new reserved physical memory range.
    pub const fn new(start_pa: u64, size_bytes: u64, kind: ReservedRangeKind) -> Self {
        Self {
            start_pa,
            size_bytes,
            kind,
        }
    }

    /// Exclusive end physical address, if addition does not overflow.
    pub const fn end_pa(&self) -> Option<u64> {
        self.start_pa.checked_add(self.size_bytes)
    }
}

/// PCIe Segment / Bus / Device / Function address (`SSSS:BB:DD.F`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PcieBdf {
    /// PCIe segment group (0..=65535).
    pub segment: u16,
    /// PCIe bus number (0..=255).
    pub bus: u8,
    /// PCIe device number (0..=31).
    pub device: u8,
    /// PCIe function number (0..=7).
    pub function: u8,
}

impl PcieBdf {
    /// Constructs a `PcieBdf`.
    pub const fn new(segment: u16, bus: u8, device: u8, function: u8) -> Self {
        Self {
            segment,
            bus,
            device,
            function,
        }
    }

    /// Returns `true` if `device < 32` and `function < 8`.
    pub const fn is_valid(&self) -> bool {
        self.device < 32 && self.function < 8
    }

    /// Encodes `bus:device.function` into the standard 16-bit PCIe Requester ID.
    pub const fn requester_id(&self) -> u16 {
        ((self.bus as u16) << 8) | (((self.device & 0x1F) as u16) << 3) | ((self.function & 0x07) as u16)
    }
}

/// A single pinned IOVA -> PA DMA mapping within an IOMMU domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaMapping {
    /// 4 KiB-aligned I/O virtual address seen by the PCIe device.
    pub iova: u64,
    /// 4 KiB-aligned host physical address backing the DMA buffer.
    pub phys_addr: u64,
    /// Nonzero, 4 KiB-aligned byte length of the mapping.
    pub size_bytes: u64,
    /// Access permissions (`SharedReadOnly` required for cross-PD overlap).
    pub permissions: DmaPermissions,
    /// Whether the underlying physical frames are pinned against eviction/reclaim.
    /// Must be `true` to survive live kernel hotswap.
    pub pinned: bool,
}

impl DmaMapping {
    /// Exclusive end IOVA, if addition does not overflow.
    pub const fn iova_end(&self) -> Option<u64> {
        self.iova.checked_add(self.size_bytes)
    }

    /// Exclusive end physical address, if addition does not overflow.
    pub const fn phys_end(&self) -> Option<u64> {
        self.phys_addr.checked_add(self.size_bytes)
    }
}

/// Preserved IOMMU domain root table and its active pinned DMA mappings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IommuDomainEntry {
    /// Unique nonzero hardware IOMMU domain identifier.
    pub domain_id: u32,
    /// Hardware IOMMU backend managing this domain.
    pub backend: IommuBackend,
    /// Nonzero Protection Domain (PD) ID that owns this IOMMU domain.
    pub owner_pd: u64,
    /// 4 KiB-aligned physical address of the active IOVA root page table.
    pub iova_root_pa: u64,
    /// Number of I/O page-table levels (3, 4, or 5).
    pub page_table_levels: u8,
    /// Guest/IOVA address width in bits (e.g. 39, 48, 57; valid range 36..=57).
    pub address_width_bits: u8,
    /// Pinned IOVA -> PA DMA mappings active inside this domain.
    pub mappings: Vec<DmaMapping>,
}

/// Preserved PCIe MSI-X interrupt vector routing entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MsiXVectorEntry {
    /// Zero-based MSI-X table entry index (unique per device lease).
    pub vector_index: u16,
    /// 4-byte-aligned nonzero MSI-X message address (e.g. LAPIC / GIC ITS address).
    pub msg_addr: u64,
    /// 32-bit MSI-X message payload data.
    pub msg_data: u32,
    /// Logical target CPU ID for interrupt affinity preservation.
    pub target_cpu: u32,
    /// Kernel IRQ / vector number routed to the owning driver PD.
    pub target_irq: u32,
    /// Whether this MSI-X vector is currently masked in hardware.
    pub masked: bool,
}

/// Preserved PCIe device lease bound to an IOMMU domain and owning PD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedDeviceLease {
    /// PCIe Segment/Bus/Device/Function address (unique per table).
    pub bdf: PcieBdf,
    /// IOMMU `domain_id` to which this device is attached.
    pub domain_id: u32,
    /// Owning Protection Domain ID (must match the referenced `IommuDomainEntry::owner_pd`).
    pub owner_pd: u64,
    /// PCI Vendor ID.
    pub vendor_id: u16,
    /// PCI Device ID.
    pub device_id: u16,
    /// 24-bit PCI Class / Subclass / Prog-IF code (e.g., `0x010802` for NVMe).
    pub class_code: u32,
    /// Preserved physical BAR base addresses (`0` for unused BARs).
    pub bar_phys_bases: [u64; PCIE_BAR_COUNT],
    /// Whether PCIe Bus Master Enable (BME) is active across the hotswap.
    pub bus_master_enabled: bool,
    /// Whether MSI-X interrupt delivery is enabled for this device.
    pub msix_enabled: bool,
    /// Active MSI-X vector routing entries for this device.
    pub msix_vectors: Vec<MsiXVectorEntry>,
}

/// Complete IOMMU DMAR & PCIe Device Lease Preservation Table handed across
/// an in-RAM `SXKC` live kernel hotswap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmaPreservationTable {
    /// Wire format version (must equal [`DMA_TABLE_VERSION_V1`]).
    pub version: u16,
    /// Monotonic hotswap generation epoch.
    pub generation_epoch: u64,
    /// Outgoing kernel generation identifier.
    pub kernel_generation_from: u64,
    /// Incoming `SXKC` kernel generation identifier.
    pub kernel_generation_to: u64,
    /// Platform IOMMU backend architecture.
    pub iommu_backend: IommuBackend,
    /// Kernel-reserved and `SXKC` capsule physical memory ranges off-limits to DMA.
    pub reserved_ranges: Vec<ReservedPhysRange>,
    /// Active IOMMU domains and their pinned IOVA -> PA mappings.
    pub domains: Vec<IommuDomainEntry>,
    /// Active PCIe device leases and their MSI-X vector tables.
    pub device_leases: Vec<PreservedDeviceLease>,
}

impl DmaPreservationTable {
    /// Creates an empty preservation table for a kernel hotswap transition.
    pub fn new(
        generation_epoch: u64,
        kernel_generation_from: u64,
        kernel_generation_to: u64,
        iommu_backend: IommuBackend,
    ) -> Self {
        Self {
            version: DMA_TABLE_VERSION_V1,
            generation_epoch,
            kernel_generation_from,
            kernel_generation_to,
            iommu_backend,
            reserved_ranges: Vec::new(),
            domains: Vec::new(),
            device_leases: Vec::new(),
        }
    }

    /// Validates all security, alignment, and structural invariants on this table.
    pub fn validate(&self) -> Result<(), DmaPreserveError> {
        validate_dma_table(self)
    }

    /// Looks up a preserved IOMMU domain by `domain_id`.
    pub fn find_domain(&self, domain_id: u32) -> Option<&IommuDomainEntry> {
        self.domains.iter().find(|d| d.domain_id == domain_id)
    }

    /// Looks up a preserved PCIe device lease by `PcieBdf`.
    pub fn find_device(&self, bdf: PcieBdf) -> Option<&PreservedDeviceLease> {
        self.device_leases.iter().find(|l| l.bdf == bdf)
    }

    /// Returns the saturating sum of all pinned DMA bytes across all domains.
    pub fn total_pinned_dma_bytes(&self) -> u64 {
        let mut total = 0u64;
        for domain in &self.domains {
            for mapping in &domain.mappings {
                total = total.saturating_add(mapping.size_bytes);
            }
        }
        total
    }

    /// Returns the total number of preserved MSI-X vectors across all device leases.
    pub fn total_msix_vectors(&self) -> usize {
        self.device_leases.iter().map(|l| l.msix_vectors.len()).sum()
    }
}

// ============================================================================
// Errors
// ============================================================================

/// Error returned when validating, encoding, or decoding a [`DmaPreservationTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmaPreserveError {
    /// Wire buffer magic does not match `SXDM`.
    InvalidMagic,
    /// Unsupported wire format version.
    UnsupportedVersion(u16),
    /// Wire buffer is shorter than header + SHA-256 trailer or truncated mid-record.
    TruncatedBuffer,
    /// Wire buffer exceeds [`MAX_DMA_TABLE_BYTES`].
    TableTooLarge,
    /// Unexpected trailing bytes after the decoded body and digest.
    TrailingBytes,
    /// SHA-256 integrity digest does not match serialized bytes.
    IntegrityMismatch,
    /// Invalid wire enum discriminant (IOMMU backend, DMA permissions, reserved kind, bool).
    InvalidEnumTag,
    /// Collection exceeds a hard upper bound.
    LimitExceeded,
    /// `domain_id` is zero.
    InvalidDomainId,
    /// Duplicate `domain_id` in `domains`.
    DuplicateDomainId(u32),
    /// `owner_pd` is zero.
    InvalidOwnerPd,
    /// Domain backend does not match table's platform `iommu_backend`.
    BackendMismatch { domain_id: u32 },
    /// `iova_root_pa` is zero or not 4 KiB-aligned.
    UnalignedIovaRootPa { domain_id: u32, iova_root_pa: u64 },
    /// `page_table_levels` (must be 3..=5) or `address_width_bits` (must be 36..=57) invalid.
    InvalidPageTableGeometry { domain_id: u32 },
    /// Reserved physical range is unaligned, zero-length, or overflows `u64`.
    InvalidReservedRange { start_pa: u64, size_bytes: u64 },
    /// DMA mapping is unaligned, zero-length, or overflows `u64`.
    InvalidDmaMapping { domain_id: u32, iova: u64, phys_addr: u64 },
    /// DMA mapping is not pinned and cannot safely survive live kernel hotswap.
    UnpinnedDmaMapping { domain_id: u32, iova: u64 },
    /// Two DMA mappings within the same IOMMU domain overlap in IOVA space.
    OverlappingIova { domain_id: u32, iova: u64 },
    /// Two different `owner_pd`s map overlapping physical DMA pages without both
    /// being explicitly marked [`DmaPermissions::SharedReadOnly`].
    CrossPdDmaOverlap { pd_a: u64, pd_b: u64, overlap_pa: u64 },
    /// A DMA mapping or IOMMU root page overlaps kernel-reserved or `SXKC` capsule memory.
    DmaIntoReservedMemory {
        domain_id: u32,
        phys_addr: u64,
        range_kind: ReservedRangeKind,
    },
    /// Invalid PCIe BDF (`device >= 32` or `function >= 8`).
    InvalidPcieBdf(PcieBdf),
    /// Duplicate PCIe BDF in `device_leases`.
    DuplicatePcieBdf(PcieBdf),
    /// Device lease references an unknown `domain_id`.
    UnknownDomainForDevice { bdf: PcieBdf, domain_id: u32 },
    /// Device lease `owner_pd` does not match its attached IOMMU domain's `owner_pd`.
    DeviceOwnerPdMismatch {
        bdf: PcieBdf,
        lease_pd: u64,
        domain_pd: u64,
    },
    /// PCIe `class_code` exceeds 24 bits (`> 0x00FF_FFFF`).
    InvalidClassCode { bdf: PcieBdf, class_code: u32 },
    /// Invalid MSI-X vector entry (zero or unaligned `msg_addr`).
    InvalidMsixVector { bdf: PcieBdf, vector_index: u16 },
    /// Duplicate MSI-X `vector_index` within the same device lease.
    DuplicateMsixVector { bdf: PcieBdf, vector_index: u16 },
}

// ============================================================================
// Invariant Verification
// ============================================================================

/// Returns `Some(overlap_start)` if half-open intervals `[a_start, a_end)` and
/// `[b_start, b_end)` intersect.
const fn intervals_overlap(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> Option<u64> {
    if a_start < b_end && b_start < a_end {
        if a_start >= b_start {
            Some(a_start)
        } else {
            Some(b_start)
        }
    } else {
        None
    }
}

/// Validates all structural, alignment, zero-cross-PD-overlap, and kernel/SXKC
/// memory-protection invariants on `table`.
pub fn validate_dma_table(table: &DmaPreservationTable) -> Result<(), DmaPreserveError> {
    if table.version != DMA_TABLE_VERSION_V1 {
        return Err(DmaPreserveError::UnsupportedVersion(table.version));
    }

    if table.reserved_ranges.len() > MAX_RESERVED_RANGES
        || table.domains.len() > MAX_IOMMU_DOMAINS
        || table.device_leases.len() > MAX_DEVICE_LEASES
    {
        return Err(DmaPreserveError::LimitExceeded);
    }

    // 1. Validate reserved kernel/SXKC physical memory ranges.
    for r in &table.reserved_ranges {
        if (r.start_pa & PAGE_ALIGN_MASK_4K) != 0
            || r.size_bytes == 0
            || (r.size_bytes & PAGE_ALIGN_MASK_4K) != 0
            || r.end_pa().is_none()
        {
            return Err(DmaPreserveError::InvalidReservedRange {
                start_pa: r.start_pa,
                size_bytes: r.size_bytes,
            });
        }
    }

    // 2. Validate IOMMU domains, page-table roots, and per-domain mappings.
    // Collect flattened physical mappings for cross-PD overlap verification.
    let mut flat_phys: Vec<(u64, u64, u64, DmaPermissions)> = Vec::new();

    for (idx, domain) in table.domains.iter().enumerate() {
        if domain.domain_id == 0 {
            return Err(DmaPreserveError::InvalidDomainId);
        }
        if domain.owner_pd == 0 {
            return Err(DmaPreserveError::InvalidOwnerPd);
        }
        if domain.backend != table.iommu_backend {
            return Err(DmaPreserveError::BackendMismatch {
                domain_id: domain.domain_id,
            });
        }
        if domain.iova_root_pa == 0 || (domain.iova_root_pa & PAGE_ALIGN_MASK_4K) != 0 {
            return Err(DmaPreserveError::UnalignedIovaRootPa {
                domain_id: domain.domain_id,
                iova_root_pa: domain.iova_root_pa,
            });
        }
        let root_end = domain.iova_root_pa.checked_add(PAGE_SIZE_4K).ok_or(
            DmaPreserveError::UnalignedIovaRootPa {
                domain_id: domain.domain_id,
                iova_root_pa: domain.iova_root_pa,
            },
        )?;
        if !(3..=5).contains(&domain.page_table_levels)
            || !(36..=57).contains(&domain.address_width_bits)
        {
            return Err(DmaPreserveError::InvalidPageTableGeometry {
                domain_id: domain.domain_id,
            });
        }
        if domain.mappings.len() > MAX_MAPPINGS_PER_DOMAIN {
            return Err(DmaPreserveError::LimitExceeded);
        }

        // Reject duplicate domain IDs.
        for prev in &table.domains[..idx] {
            if prev.domain_id == domain.domain_id {
                return Err(DmaPreserveError::DuplicateDomainId(domain.domain_id));
            }
        }

        // Reject IOMMU root page overlapping kernel-reserved or SXKC memory.
        for r in &table.reserved_ranges {
            let r_end = r.start_pa + r.size_bytes;
            if let Some(overlap_pa) = intervals_overlap(domain.iova_root_pa, root_end, r.start_pa, r_end) {
                return Err(DmaPreserveError::DmaIntoReservedMemory {
                    domain_id: domain.domain_id,
                    phys_addr: overlap_pa,
                    range_kind: r.kind,
                });
            }
        }

        // Validate each pinned DMA mapping inside the domain.
        for (m_idx, m) in domain.mappings.iter().enumerate() {
            if !m.pinned {
                return Err(DmaPreserveError::UnpinnedDmaMapping {
                    domain_id: domain.domain_id,
                    iova: m.iova,
                });
            }
            if (m.iova & PAGE_ALIGN_MASK_4K) != 0
                || (m.phys_addr & PAGE_ALIGN_MASK_4K) != 0
                || m.size_bytes == 0
                || (m.size_bytes & PAGE_ALIGN_MASK_4K) != 0
            {
                return Err(DmaPreserveError::InvalidDmaMapping {
                    domain_id: domain.domain_id,
                    iova: m.iova,
                    phys_addr: m.phys_addr,
                });
            }
            let iova_end = m.iova_end().ok_or(DmaPreserveError::InvalidDmaMapping {
                domain_id: domain.domain_id,
                iova: m.iova,
                phys_addr: m.phys_addr,
            })?;
            let phys_end = m.phys_end().ok_or(DmaPreserveError::InvalidDmaMapping {
                domain_id: domain.domain_id,
                iova: m.iova,
                phys_addr: m.phys_addr,
            })?;

            // Reject overlapping IOVA ranges within the same IOMMU domain.
            for prev_m in &domain.mappings[..m_idx] {
                let prev_iova_end = prev_m.iova + prev_m.size_bytes;
                if let Some(overlap_iova) =
                    intervals_overlap(m.iova, iova_end, prev_m.iova, prev_iova_end)
                {
                    return Err(DmaPreserveError::OverlappingIova {
                        domain_id: domain.domain_id,
                        iova: overlap_iova,
                    });
                }
            }

            // Reject DMA mappings overlapping kernel-reserved or SXKC capsule memory.
            for r in &table.reserved_ranges {
                let r_end = r.start_pa + r.size_bytes;
                if let Some(overlap_pa) =
                    intervals_overlap(m.phys_addr, phys_end, r.start_pa, r_end)
                {
                    return Err(DmaPreserveError::DmaIntoReservedMemory {
                        domain_id: domain.domain_id,
                        phys_addr: overlap_pa,
                        range_kind: r.kind,
                    });
                }
            }

            flat_phys.push((m.phys_addr, phys_end, domain.owner_pd, m.permissions));
        }
    }

    // 3. Enforce Zero Cross-PD DMA Overlap.
    // Sort by physical start address so overlapping intervals are found in O(N log N + K).
    flat_phys.sort_unstable_by_key(|entry| (entry.0, entry.1));
    for i in 0..flat_phys.len() {
        let (a_start, a_end, a_pd, a_perm) = flat_phys[i];
        for &(b_start, b_end, b_pd, b_perm) in &flat_phys[i + 1..] {
            if b_start >= a_end {
                break;
            }
            if a_pd != b_pd {
                if let Some(overlap_pa) = intervals_overlap(a_start, a_end, b_start, b_end) {
                    if !(a_perm.is_shared_read_only() && b_perm.is_shared_read_only()) {
                        return Err(DmaPreserveError::CrossPdDmaOverlap {
                            pd_a: a_pd,
                            pd_b: b_pd,
                            overlap_pa,
                        });
                    }
                }
            }
        }
    }

    // 4. Validate PCIe device leases and MSI-X vector routing tables.
    for (idx, lease) in table.device_leases.iter().enumerate() {
        if !lease.bdf.is_valid() {
            return Err(DmaPreserveError::InvalidPcieBdf(lease.bdf));
        }
        if lease.owner_pd == 0 {
            return Err(DmaPreserveError::InvalidOwnerPd);
        }
        if lease.class_code > 0x00FF_FFFF {
            return Err(DmaPreserveError::InvalidClassCode {
                bdf: lease.bdf,
                class_code: lease.class_code,
            });
        }
        if lease.msix_vectors.len() > MAX_MSIX_VECTORS_PER_DEVICE {
            return Err(DmaPreserveError::LimitExceeded);
        }

        // Reject duplicate PCIe BDFs.
        for prev in &table.device_leases[..idx] {
            if prev.bdf == lease.bdf {
                return Err(DmaPreserveError::DuplicatePcieBdf(lease.bdf));
            }
        }

        // Device must bind to an existing IOMMU domain owned by the same PD.
        let domain = table
            .find_domain(lease.domain_id)
            .ok_or(DmaPreserveError::UnknownDomainForDevice {
                bdf: lease.bdf,
                domain_id: lease.domain_id,
            })?;
        if domain.owner_pd != lease.owner_pd {
            return Err(DmaPreserveError::DeviceOwnerPdMismatch {
                bdf: lease.bdf,
                lease_pd: lease.owner_pd,
                domain_pd: domain.owner_pd,
            });
        }

        // Validate MSI-X vector entries.
        for (v_idx, vec_entry) in lease.msix_vectors.iter().enumerate() {
            if vec_entry.msg_addr == 0 || (vec_entry.msg_addr & 0x3) != 0 {
                return Err(DmaPreserveError::InvalidMsixVector {
                    bdf: lease.bdf,
                    vector_index: vec_entry.vector_index,
                });
            }
            for prev_v in &lease.msix_vectors[..v_idx] {
                if prev_v.vector_index == vec_entry.vector_index {
                    return Err(DmaPreserveError::DuplicateMsixVector {
                        bdf: lease.bdf,
                        vector_index: vec_entry.vector_index,
                    });
                }
            }
        }
    }

    Ok(())
}

// ============================================================================
// Deterministic Binary Codec (`SXDM` v1 + FIPS 180-4 SHA-256 Trailer)
// ============================================================================

struct ByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn read_u8(&mut self) -> Result<u8, DmaPreserveError> {
        if self.remaining() < 1 {
            return Err(DmaPreserveError::TruncatedBuffer);
        }
        let v = self.data[self.pos];
        self.pos += 1;
        Ok(v)
    }

    fn read_bool(&mut self) -> Result<bool, DmaPreserveError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DmaPreserveError::InvalidEnumTag),
        }
    }

    fn read_u16(&mut self) -> Result<u16, DmaPreserveError> {
        if self.remaining() < 2 {
            return Err(DmaPreserveError::TruncatedBuffer);
        }
        let v = u16::from_le_bytes([self.data[self.pos], self.data[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }

    fn read_u32(&mut self) -> Result<u32, DmaPreserveError> {
        if self.remaining() < 4 {
            return Err(DmaPreserveError::TruncatedBuffer);
        }
        let v = u32::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ]);
        self.pos += 4;
        Ok(v)
    }

    fn read_u64(&mut self) -> Result<u64, DmaPreserveError> {
        if self.remaining() < 8 {
            return Err(DmaPreserveError::TruncatedBuffer);
        }
        let v = u64::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
            self.data[self.pos + 4],
            self.data[self.pos + 5],
            self.data[self.pos + 6],
            self.data[self.pos + 7],
        ]);
        self.pos += 8;
        Ok(v)
    }

    fn read_bytes_4(&mut self) -> Result<[u8; 4], DmaPreserveError> {
        if self.remaining() < 4 {
            return Err(DmaPreserveError::TruncatedBuffer);
        }
        let v = [
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ];
        self.pos += 4;
        Ok(v)
    }
}

/// Validates and deterministically encodes `table` into `SXDM` v1 binary format
/// with a trailing 32-byte FIPS 180-4 SHA-256 integrity digest.
pub fn encode_dma_table(table: &DmaPreservationTable) -> Result<Vec<u8>, DmaPreserveError> {
    validate_dma_table(table)?;

    let mut out = Vec::with_capacity(DMA_TABLE_HEADER_LEN + SHA256_DIGEST_LEN + 256);

    // Header (48 bytes)
    out.extend_from_slice(&DMA_TABLE_MAGIC);
    out.extend_from_slice(&table.version.to_le_bytes());
    out.push(table.iommu_backend as u8);
    out.push(0u8); // reserved_pad
    out.extend_from_slice(&table.generation_epoch.to_le_bytes());
    out.extend_from_slice(&table.kernel_generation_from.to_le_bytes());
    out.extend_from_slice(&table.kernel_generation_to.to_le_bytes());
    out.extend_from_slice(&(table.reserved_ranges.len() as u32).to_le_bytes());
    out.extend_from_slice(&(table.domains.len() as u32).to_le_bytes());
    out.extend_from_slice(&(table.device_leases.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // header_flags

    // Reserved physical memory ranges
    for r in &table.reserved_ranges {
        out.extend_from_slice(&r.start_pa.to_le_bytes());
        out.extend_from_slice(&r.size_bytes.to_le_bytes());
        out.push(r.kind as u8);
    }

    // IOMMU domains + pinned DMA mappings
    for domain in &table.domains {
        out.extend_from_slice(&domain.domain_id.to_le_bytes());
        out.push(domain.backend as u8);
        out.push(domain.page_table_levels);
        out.push(domain.address_width_bits);
        out.push(0u8); // pad
        out.extend_from_slice(&domain.owner_pd.to_le_bytes());
        out.extend_from_slice(&domain.iova_root_pa.to_le_bytes());
        out.extend_from_slice(&(domain.mappings.len() as u32).to_le_bytes());

        for m in &domain.mappings {
            out.extend_from_slice(&m.iova.to_le_bytes());
            out.extend_from_slice(&m.phys_addr.to_le_bytes());
            out.extend_from_slice(&m.size_bytes.to_le_bytes());
            out.push(m.permissions as u8);
            out.push(u8::from(m.pinned));
        }
    }

    // PCIe device leases + MSI-X vectors
    for lease in &table.device_leases {
        out.extend_from_slice(&lease.bdf.segment.to_le_bytes());
        out.push(lease.bdf.bus);
        out.push(lease.bdf.device);
        out.push(lease.bdf.function);
        out.push(u8::from(lease.bus_master_enabled));
        out.push(u8::from(lease.msix_enabled));
        out.push(0u8); // pad
        out.extend_from_slice(&lease.domain_id.to_le_bytes());
        out.extend_from_slice(&lease.owner_pd.to_le_bytes());
        out.extend_from_slice(&lease.vendor_id.to_le_bytes());
        out.extend_from_slice(&lease.device_id.to_le_bytes());
        out.extend_from_slice(&lease.class_code.to_le_bytes());
        for bar in &lease.bar_phys_bases {
            out.extend_from_slice(&bar.to_le_bytes());
        }
        out.extend_from_slice(&(lease.msix_vectors.len() as u32).to_le_bytes());

        for v in &lease.msix_vectors {
            out.extend_from_slice(&v.vector_index.to_le_bytes());
            out.push(u8::from(v.masked));
            out.push(0u8); // pad
            out.extend_from_slice(&v.msg_addr.to_le_bytes());
            out.extend_from_slice(&v.msg_data.to_le_bytes());
            out.extend_from_slice(&v.target_cpu.to_le_bytes());
            out.extend_from_slice(&v.target_irq.to_le_bytes());
        }
    }

    if out.len() + SHA256_DIGEST_LEN > MAX_DMA_TABLE_BYTES {
        return Err(DmaPreserveError::TableTooLarge);
    }

    let digest = sha256(&out);
    out.extend_from_slice(&digest);
    Ok(out)
}

/// Decodes an `SXDM` v1 binary preservation table, verifying its FIPS 180-4
/// SHA-256 digest in constant time and enforcing every security and alignment
/// invariant via [`validate_dma_table`].
pub fn decode_dma_table(bytes: &[u8]) -> Result<DmaPreservationTable, DmaPreserveError> {
    if bytes.len() > MAX_DMA_TABLE_BYTES {
        return Err(DmaPreserveError::TableTooLarge);
    }
    if bytes.len() < DMA_TABLE_HEADER_LEN + SHA256_DIGEST_LEN {
        return Err(DmaPreserveError::TruncatedBuffer);
    }

    let body_len = bytes.len() - SHA256_DIGEST_LEN;
    let body = &bytes[..body_len];
    let mut expected_digest = [0u8; SHA256_DIGEST_LEN];
    expected_digest.copy_from_slice(&bytes[body_len..]);

    let actual_digest = sha256(body);
    if !ct_eq_32(&actual_digest, &expected_digest) {
        return Err(DmaPreserveError::IntegrityMismatch);
    }

    let mut r = ByteReader::new(body);

    let magic = r.read_bytes_4()?;
    if magic != DMA_TABLE_MAGIC {
        return Err(DmaPreserveError::InvalidMagic);
    }
    let version = r.read_u16()?;
    if version != DMA_TABLE_VERSION_V1 {
        return Err(DmaPreserveError::UnsupportedVersion(version));
    }
    let iommu_backend =
        IommuBackend::from_u8(r.read_u8()?).ok_or(DmaPreserveError::InvalidEnumTag)?;
    let _reserved_pad = r.read_u8()?;
    let generation_epoch = r.read_u64()?;
    let kernel_generation_from = r.read_u64()?;
    let kernel_generation_to = r.read_u64()?;
    let reserved_range_count = r.read_u32()? as usize;
    let domain_count = r.read_u32()? as usize;
    let device_lease_count = r.read_u32()? as usize;
    let _header_flags = r.read_u32()?;

    if reserved_range_count > MAX_RESERVED_RANGES
        || domain_count > MAX_IOMMU_DOMAINS
        || device_lease_count > MAX_DEVICE_LEASES
    {
        return Err(DmaPreserveError::LimitExceeded);
    }

    let mut reserved_ranges = Vec::with_capacity(reserved_range_count);
    for _ in 0..reserved_range_count {
        let start_pa = r.read_u64()?;
        let size_bytes = r.read_u64()?;
        let kind =
            ReservedRangeKind::from_u8(r.read_u8()?).ok_or(DmaPreserveError::InvalidEnumTag)?;
        reserved_ranges.push(ReservedPhysRange {
            start_pa,
            size_bytes,
            kind,
        });
    }

    let mut domains = Vec::with_capacity(domain_count);
    for _ in 0..domain_count {
        let domain_id = r.read_u32()?;
        let backend =
            IommuBackend::from_u8(r.read_u8()?).ok_or(DmaPreserveError::InvalidEnumTag)?;
        let page_table_levels = r.read_u8()?;
        let address_width_bits = r.read_u8()?;
        let _pad = r.read_u8()?;
        let owner_pd = r.read_u64()?;
        let iova_root_pa = r.read_u64()?;
        let mapping_count = r.read_u32()? as usize;
        if mapping_count > MAX_MAPPINGS_PER_DOMAIN {
            return Err(DmaPreserveError::LimitExceeded);
        }

        let mut mappings = Vec::with_capacity(mapping_count);
        for _ in 0..mapping_count {
            let iova = r.read_u64()?;
            let phys_addr = r.read_u64()?;
            let size_bytes = r.read_u64()?;
            let permissions =
                DmaPermissions::from_u8(r.read_u8()?).ok_or(DmaPreserveError::InvalidEnumTag)?;
            let pinned = r.read_bool()?;
            mappings.push(DmaMapping {
                iova,
                phys_addr,
                size_bytes,
                permissions,
                pinned,
            });
        }

        domains.push(IommuDomainEntry {
            domain_id,
            backend,
            owner_pd,
            iova_root_pa,
            page_table_levels,
            address_width_bits,
            mappings,
        });
    }

    let mut device_leases = Vec::with_capacity(device_lease_count);
    for _ in 0..device_lease_count {
        let segment = r.read_u16()?;
        let bus = r.read_u8()?;
        let device = r.read_u8()?;
        let function = r.read_u8()?;
        let bus_master_enabled = r.read_bool()?;
        let msix_enabled = r.read_bool()?;
        let _pad = r.read_u8()?;
        let domain_id = r.read_u32()?;
        let owner_pd = r.read_u64()?;
        let vendor_id = r.read_u16()?;
        let device_id = r.read_u16()?;
        let class_code = r.read_u32()?;
        let mut bar_phys_bases = [0u64; PCIE_BAR_COUNT];
        for bar in &mut bar_phys_bases {
            *bar = r.read_u64()?;
        }
        let msix_count = r.read_u32()? as usize;
        if msix_count > MAX_MSIX_VECTORS_PER_DEVICE {
            return Err(DmaPreserveError::LimitExceeded);
        }

        let mut msix_vectors = Vec::with_capacity(msix_count);
        for _ in 0..msix_count {
            let vector_index = r.read_u16()?;
            let masked = r.read_bool()?;
            let _vpad = r.read_u8()?;
            let msg_addr = r.read_u64()?;
            let msg_data = r.read_u32()?;
            let target_cpu = r.read_u32()?;
            let target_irq = r.read_u32()?;
            msix_vectors.push(MsiXVectorEntry {
                vector_index,
                msg_addr,
                msg_data,
                target_cpu,
                target_irq,
                masked,
            });
        }

        device_leases.push(PreservedDeviceLease {
            bdf: PcieBdf {
                segment,
                bus,
                device,
                function,
            },
            domain_id,
            owner_pd,
            vendor_id,
            device_id,
            class_code,
            bar_phys_bases,
            bus_master_enabled,
            msix_enabled,
            msix_vectors,
        });
    }

    if r.remaining() != 0 {
        return Err(DmaPreserveError::TrailingBytes);
    }

    let table = DmaPreservationTable {
        version,
        generation_epoch,
        kernel_generation_from,
        kernel_generation_to,
        iommu_backend,
        reserved_ranges,
        domains,
        device_leases,
    };

    validate_dma_table(&table)?;
    Ok(table)
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_reserved_ranges() -> Vec<ReservedPhysRange> {
        vec![
            ReservedPhysRange::new(0x0010_0000, 0x0100_0000, ReservedRangeKind::KernelImage),
            ReservedPhysRange::new(0x0200_0000, 0x0400_0000, ReservedRangeKind::KernelHeap),
            ReservedPhysRange::new(0x1000_0000, 0x0200_0000, ReservedRangeKind::SxkcCapsule),
            ReservedPhysRange::new(0x0008_0000, 0x0001_0000, ReservedRangeKind::BootTrampoline),
        ]
    }

    fn sample_multi_device_table() -> DmaPreservationTable {
        let mut table = DmaPreservationTable::new(41, 100, 101, IommuBackend::IntelVtd);
        table.reserved_ranges = sample_reserved_ranges();

        // Domain 1: NVMe block driver (PD 10)
        table.domains.push(IommuDomainEntry {
            domain_id: 1,
            backend: IommuBackend::IntelVtd,
            owner_pd: 10,
            iova_root_pa: 0x2000_0000,
            page_table_levels: 4,
            address_width_bits: 48,
            mappings: vec![
                DmaMapping {
                    iova: 0x0000_1000_0000,
                    phys_addr: 0x3000_0000,
                    size_bytes: 0x0020_0000, // 2 MiB NVMe SQ/CQ + PRP ring
                    permissions: DmaPermissions::ReadWrite,
                    pinned: true,
                },
                DmaMapping {
                    iova: 0x0000_1040_0000,
                    phys_addr: 0x3040_0000,
                    size_bytes: 0x0010_0000, // 1 MiB data bounce buffer
                    permissions: DmaPermissions::ReadWrite,
                    pinned: true,
                },
            ],
        });

        // Domain 2: GPU driver (PD 20)
        table.domains.push(IommuDomainEntry {
            domain_id: 2,
            backend: IommuBackend::IntelVtd,
            owner_pd: 20,
            iova_root_pa: 0x2000_1000,
            page_table_levels: 4,
            address_width_bits: 48,
            mappings: vec![
                DmaMapping {
                    iova: 0x0000_2000_0000,
                    phys_addr: 0x4000_0000,
                    size_bytes: 0x0100_0000, // 16 MiB GTT command/framebuffer aperture
                    permissions: DmaPermissions::ReadWrite,
                    pinned: true,
                },
            ],
        });

        // Domain 3: NIC driver (PD 30)
        table.domains.push(IommuDomainEntry {
            domain_id: 3,
            backend: IommuBackend::IntelVtd,
            owner_pd: 30,
            iova_root_pa: 0x2000_2000,
            page_table_levels: 4,
            address_width_bits: 48,
            mappings: vec![
                DmaMapping {
                    iova: 0x0000_3000_0000,
                    phys_addr: 0x5000_0000,
                    size_bytes: 0x0040_0000, // 4 MiB RX/TX descriptor rings
                    permissions: DmaPermissions::ReadWrite,
                    pinned: true,
                },
            ],
        });

        // Lease 1: NVMe controller (0000:01:00.0)
        table.device_leases.push(PreservedDeviceLease {
            bdf: PcieBdf::new(0, 1, 0, 0),
            domain_id: 1,
            owner_pd: 10,
            vendor_id: 0x144D,
            device_id: 0xA808,
            class_code: 0x010802, // NVMe
            bar_phys_bases: [0xF000_0000, 0, 0, 0, 0, 0],
            bus_master_enabled: true,
            msix_enabled: true,
            msix_vectors: vec![
                MsiXVectorEntry {
                    vector_index: 0,
                    msg_addr: 0xFEE0_0000,
                    msg_data: 0x0040,
                    target_cpu: 0,
                    target_irq: 64,
                    masked: false,
                },
                MsiXVectorEntry {
                    vector_index: 1,
                    msg_addr: 0xFEE0_1000,
                    msg_data: 0x0041,
                    target_cpu: 1,
                    target_irq: 65,
                    masked: false,
                },
            ],
        });

        // Lease 2: GPU (0000:02:00.0)
        table.device_leases.push(PreservedDeviceLease {
            bdf: PcieBdf::new(0, 2, 0, 0),
            domain_id: 2,
            owner_pd: 20,
            vendor_id: 0x1002,
            device_id: 0x744C,
            class_code: 0x030000, // VGA / GPU
            bar_phys_bases: [0xE000_0000, 0, 0xF100_0000, 0, 0, 0],
            bus_master_enabled: true,
            msix_enabled: true,
            msix_vectors: vec![MsiXVectorEntry {
                vector_index: 0,
                msg_addr: 0xFEE0_2000,
                msg_data: 0x0050,
                target_cpu: 2,
                target_irq: 80,
                masked: false,
            }],
        });

        // Lease 3: NIC (0000:03:00.0)
        table.device_leases.push(PreservedDeviceLease {
            bdf: PcieBdf::new(0, 3, 0, 0),
            domain_id: 3,
            owner_pd: 30,
            vendor_id: 0x8086,
            device_id: 0x15F2,
            class_code: 0x020000, // Ethernet NIC
            bar_phys_bases: [0xF200_0000, 0, 0, 0xF210_0000, 0, 0],
            bus_master_enabled: true,
            msix_enabled: true,
            msix_vectors: vec![
                MsiXVectorEntry {
                    vector_index: 0,
                    msg_addr: 0xFEE0_3000,
                    msg_data: 0x0060,
                    target_cpu: 3,
                    target_irq: 96,
                    masked: false,
                },
                MsiXVectorEntry {
                    vector_index: 1,
                    msg_addr: 0xFEE0_4000,
                    msg_data: 0x0061,
                    target_cpu: 4,
                    target_irq: 97,
                    masked: true,
                },
            ],
        });

        table
    }

    #[test]
    fn test_multi_device_nvme_gpu_nic_lease_preservation() {
        let table = sample_multi_device_table();
        let wire = encode_dma_table(&table).expect("valid multi-device table must encode");
        let decoded = decode_dma_table(&wire).expect("valid wire table must decode");

        assert_eq!(decoded, table);
        assert_eq!(decoded.domains.len(), 3);
        assert_eq!(decoded.device_leases.len(), 3);
        assert_eq!(decoded.total_msix_vectors(), 5);
        assert_eq!(
            decoded.total_pinned_dma_bytes(),
            0x0020_0000 + 0x0010_0000 + 0x0100_0000 + 0x0040_0000
        );

        let nvme = decoded
            .find_device(PcieBdf::new(0, 1, 0, 0))
            .expect("NVMe lease preserved");
        assert_eq!(nvme.class_code, 0x010802);
        assert_eq!(nvme.bdf.requester_id(), 0x0100);
        assert_eq!(nvme.msix_vectors.len(), 2);

        let gpu = decoded
            .find_device(PcieBdf::new(0, 2, 0, 0))
            .expect("GPU lease preserved");
        assert_eq!(gpu.class_code, 0x030000);

        let nic = decoded
            .find_device(PcieBdf::new(0, 3, 0, 0))
            .expect("NIC lease preserved");
        assert_eq!(nic.class_code, 0x020000);
        assert!(nic.msix_vectors[1].masked);
    }

    #[test]
    fn test_msix_vector_preservation_and_validation() {
        let mut table = sample_multi_device_table();
        // Add a masked high-index MSI-X vector to NIC and verify roundtrip.
        table.device_leases[2].msix_vectors.push(MsiXVectorEntry {
            vector_index: 15,
            msg_addr: 0xFEE0_F004,
            msg_data: 0x00FF,
            target_cpu: 7,
            target_irq: 111,
            masked: true,
        });
        let wire = encode_dma_table(&table).expect("valid MSI-X vectors must encode");
        let decoded = decode_dma_table(&wire).expect("valid MSI-X vectors must decode");
        assert_eq!(decoded.device_leases[2].msix_vectors.len(), 3);
        assert_eq!(decoded.device_leases[2].msix_vectors[2].vector_index, 15);

        // Duplicate vector index must be refused.
        let mut dup_table = table.clone();
        dup_table.device_leases[0].msix_vectors.push(MsiXVectorEntry {
            vector_index: 1,
            msg_addr: 0xFEE0_5000,
            msg_data: 0x0042,
            target_cpu: 1,
            target_irq: 66,
            masked: false,
        });
        assert_eq!(
            encode_dma_table(&dup_table),
            Err(DmaPreserveError::DuplicateMsixVector {
                bdf: PcieBdf::new(0, 1, 0, 0),
                vector_index: 1,
            })
        );

        // Unaligned msg_addr must be refused.
        let mut bad_addr = table.clone();
        bad_addr.device_leases[1].msix_vectors[0].msg_addr = 0xFEE0_2002;
        assert_eq!(
            encode_dma_table(&bad_addr),
            Err(DmaPreserveError::InvalidMsixVector {
                bdf: PcieBdf::new(0, 2, 0, 0),
                vector_index: 0,
            })
        );
    }

    #[test]
    fn test_cross_pd_overlapping_writable_dma_refused() {
        // Case 1: PD 10 (ReadWrite) overlaps PD 20 (ReadWrite)
        let mut table = sample_multi_device_table();
        table.domains[1].mappings.push(DmaMapping {
            iova: 0x0000_2500_0000,
            phys_addr: 0x3010_0000, // overlaps PD 10's [0x3000_0000, 0x3020_0000)
            size_bytes: 0x0001_0000,
            permissions: DmaPermissions::ReadWrite,
            pinned: true,
        });
        assert_eq!(
            encode_dma_table(&table),
            Err(DmaPreserveError::CrossPdDmaOverlap {
                pd_a: 10,
                pd_b: 20,
                overlap_pa: 0x3010_0000,
            })
        );

        // Case 2: PD 10 (SharedReadOnly) overlaps PD 20 (ReadWrite) -> still refused!
        let mut mixed = sample_multi_device_table();
        mixed.domains[0].mappings[0].permissions = DmaPermissions::SharedReadOnly;
        mixed.domains[1].mappings.push(DmaMapping {
            iova: 0x0000_2500_0000,
            phys_addr: 0x3010_0000,
            size_bytes: 0x0000_1000,
            permissions: DmaPermissions::ReadWrite,
            pinned: true,
        });
        assert_eq!(
            encode_dma_table(&mixed),
            Err(DmaPreserveError::CrossPdDmaOverlap {
                pd_a: 10,
                pd_b: 20,
                overlap_pa: 0x3010_0000,
            })
        );

        // Case 3: Both ReadOnly (not explicitly SharedReadOnly) -> refused!
        let mut priv_ro = sample_multi_device_table();
        priv_ro.domains[0].mappings[0].permissions = DmaPermissions::ReadOnly;
        priv_ro.domains[1].mappings.push(DmaMapping {
            iova: 0x0000_2500_0000,
            phys_addr: 0x301F_F000,
            size_bytes: 0x0000_1000,
            permissions: DmaPermissions::ReadOnly,
            pinned: true,
        });
        assert_eq!(
            encode_dma_table(&priv_ro),
            Err(DmaPreserveError::CrossPdDmaOverlap {
                pd_a: 10,
                pd_b: 20,
                overlap_pa: 0x301F_F000,
            })
        );
    }

    #[test]
    fn test_cross_pd_shared_readonly_dma_allowed() {
        let mut table = sample_multi_device_table();
        // Both PD 10 and PD 30 map physical page 0x6000_0000..0x6001_0000 as SharedReadOnly.
        table.domains[0].mappings.push(DmaMapping {
            iova: 0x0000_1800_0000,
            phys_addr: 0x6000_0000,
            size_bytes: 0x0001_0000,
            permissions: DmaPermissions::SharedReadOnly,
            pinned: true,
        });
        table.domains[2].mappings.push(DmaMapping {
            iova: 0x0000_3800_0000,
            phys_addr: 0x6000_4000,
            size_bytes: 0x0000_8000,
            permissions: DmaPermissions::SharedReadOnly,
            pinned: true,
        });

        let wire = encode_dma_table(&table).expect("explicit SharedReadOnly overlap must pass");
        let decoded = decode_dma_table(&wire).expect("SharedReadOnly overlap must decode");
        assert_eq!(decoded, table);
    }

    #[test]
    fn test_dma_into_kernel_memory_refused() {
        let mut table = sample_multi_device_table();
        table.domains[0].mappings.push(DmaMapping {
            iova: 0x0000_1900_0000,
            phys_addr: 0x0015_0000, // inside KernelImage [0x0010_0000, 0x0110_0000)
            size_bytes: 0x0000_4000,
            permissions: DmaPermissions::ReadOnly,
            pinned: true,
        });
        assert_eq!(
            encode_dma_table(&table),
            Err(DmaPreserveError::DmaIntoReservedMemory {
                domain_id: 1,
                phys_addr: 0x0015_0000,
                range_kind: ReservedRangeKind::KernelImage,
            })
        );
    }

    #[test]
    fn test_dma_into_sxkc_capsule_memory_refused() {
        // Mapping ending 4 KiB into SXKC capsule [0x1000_0000, 0x1200_0000)
        let mut table = sample_multi_device_table();
        table.domains[1].mappings.push(DmaMapping {
            iova: 0x0000_2900_0000,
            phys_addr: 0x0FFF_F000,
            size_bytes: 0x0000_2000, // covers 0x0FFF_F000..0x1000_1000
            permissions: DmaPermissions::ReadWrite,
            pinned: true,
        });
        assert_eq!(
            encode_dma_table(&table),
            Err(DmaPreserveError::DmaIntoReservedMemory {
                domain_id: 2,
                phys_addr: 0x1000_0000,
                range_kind: ReservedRangeKind::SxkcCapsule,
            })
        );

        // IOMMU root table placed inside SXKC capsule must also be refused.
        let mut bad_root = sample_multi_device_table();
        bad_root.domains[2].iova_root_pa = 0x1000_2000;
        assert_eq!(
            encode_dma_table(&bad_root),
            Err(DmaPreserveError::DmaIntoReservedMemory {
                domain_id: 3,
                phys_addr: 0x1000_2000,
                range_kind: ReservedRangeKind::SxkcCapsule,
            })
        );
    }

    #[test]
    fn test_unaligned_and_zero_iova_root_pa_refused() {
        let mut table = sample_multi_device_table();
        table.domains[0].iova_root_pa = 0x2000_0001;
        assert_eq!(
            encode_dma_table(&table),
            Err(DmaPreserveError::UnalignedIovaRootPa {
                domain_id: 1,
                iova_root_pa: 0x2000_0001,
            })
        );

        table.domains[0].iova_root_pa = 0x2000_0800;
        assert_eq!(
            encode_dma_table(&table),
            Err(DmaPreserveError::UnalignedIovaRootPa {
                domain_id: 1,
                iova_root_pa: 0x2000_0800,
            })
        );

        table.domains[0].iova_root_pa = 0;
        assert_eq!(
            encode_dma_table(&table),
            Err(DmaPreserveError::UnalignedIovaRootPa {
                domain_id: 1,
                iova_root_pa: 0,
            })
        );
    }

    #[test]
    fn test_unpinned_and_unaligned_dma_mapping_refused() {
        // Unpinned mapping refused
        let mut unpinned = sample_multi_device_table();
        unpinned.domains[0].mappings[0].pinned = false;
        assert_eq!(
            encode_dma_table(&unpinned),
            Err(DmaPreserveError::UnpinnedDmaMapping {
                domain_id: 1,
                iova: 0x0000_1000_0000,
            })
        );

        // Unaligned phys_addr refused
        let mut unaligned = sample_multi_device_table();
        unaligned.domains[1].mappings[0].phys_addr = 0x4000_0100;
        assert_eq!(
            encode_dma_table(&unaligned),
            Err(DmaPreserveError::InvalidDmaMapping {
                domain_id: 2,
                iova: 0x0000_2000_0000,
                phys_addr: 0x4000_0100,
            })
        );

        // Overlapping IOVA within same domain refused
        let mut dup_iova = sample_multi_device_table();
        dup_iova.domains[0].mappings[1].iova = 0x0000_1010_0000;
        assert_eq!(
            encode_dma_table(&dup_iova),
            Err(DmaPreserveError::OverlappingIova {
                domain_id: 1,
                iova: 0x0000_1010_0000,
            })
        );
    }

    #[test]
    fn test_sha256_tamper_refused() {
        let table = sample_multi_device_table();
        let wire = encode_dma_table(&table).expect("encode ok");

        // Flip 1 bit in header
        let mut tampered_hdr = wire.clone();
        tampered_hdr[8] ^= 0x01;
        assert_eq!(
            decode_dma_table(&tampered_hdr),
            Err(DmaPreserveError::IntegrityMismatch)
        );

        // Flip 1 bit in payload body
        let mut tampered_body = wire.clone();
        let mid = wire.len() / 2;
        tampered_body[mid] ^= 0x80;
        assert_eq!(
            decode_dma_table(&tampered_body),
            Err(DmaPreserveError::IntegrityMismatch)
        );

        // Flip 1 bit in SHA-256 digest trailer
        let mut tampered_sig = wire.clone();
        let last = tampered_sig.len() - 1;
        tampered_sig[last] ^= 0x04;
        assert_eq!(
            decode_dma_table(&tampered_sig),
            Err(DmaPreserveError::IntegrityMismatch)
        );
    }

    #[test]
    fn test_forged_resigned_table_invariants_refused() {
        let table = sample_multi_device_table();
        let mut wire = encode_dma_table(&table).expect("encode ok");

        // Locate the first device lease's owner_pd (10u64) and forge it to 20u64,
        // then re-sign with a valid SHA-256 digest to prove decode_dma_table still
        // enforces DeviceOwnerPdMismatch.
        let body_len = wire.len() - SHA256_DIGEST_LEN;
        let needle = 10u64.to_le_bytes();
        // Second occurrence of 10u64 is in device_leases[0].owner_pd (first is domains[0].owner_pd).
        let mut found = Vec::new();
        for i in 0..=body_len - 8 {
            if wire[i..i + 8] == needle {
                found.push(i);
            }
        }
        assert!(found.len() >= 2, "expected domain and lease owner_pd bytes");
        let lease_pd_offset = found[1];
        wire[lease_pd_offset..lease_pd_offset + 8].copy_from_slice(&20u64.to_le_bytes());

        let forged_digest = sha256(&wire[..body_len]);
        wire[body_len..].copy_from_slice(&forged_digest);

        assert_eq!(
            decode_dma_table(&wire),
            Err(DmaPreserveError::DeviceOwnerPdMismatch {
                bdf: PcieBdf::new(0, 1, 0, 0),
                lease_pd: 20,
                domain_pd: 10,
            })
        );
    }

    #[test]
    fn test_amd_vi_and_arm_smmuv3_backends_and_framing() {
        for backend in [IommuBackend::AmdVi, IommuBackend::ArmSmmuV3] {
            let mut table = DmaPreservationTable::new(9, 10, 11, backend);
            table.reserved_ranges = sample_reserved_ranges();
            table.domains.push(IommuDomainEntry {
                domain_id: 7,
                backend,
                owner_pd: 77,
                iova_root_pa: 0x2200_0000,
                page_table_levels: 4,
                address_width_bits: 48,
                mappings: vec![DmaMapping {
                    iova: 0x0000_7000_0000,
                    phys_addr: 0x7000_0000,
                    size_bytes: 0x0001_0000,
                    permissions: DmaPermissions::ReadWrite,
                    pinned: true,
                }],
            });
            table.device_leases.push(PreservedDeviceLease {
                bdf: PcieBdf::new(1, 0x0A, 0x1F, 7),
                domain_id: 7,
                owner_pd: 77,
                vendor_id: 0x1AF4,
                device_id: 0x1041,
                class_code: 0x020000,
                bar_phys_bases: [0xF800_0000, 0, 0, 0, 0, 0],
                bus_master_enabled: true,
                msix_enabled: false,
                msix_vectors: Vec::new(),
            });

            let wire = encode_dma_table(&table).expect("backend roundtrip encode");
            let decoded = decode_dma_table(&wire).expect("backend roundtrip decode");
            assert_eq!(decoded, table);
        }

        // Truncated buffer rejected
        assert_eq!(
            decode_dma_table(&[0u8; 16]),
            Err(DmaPreserveError::TruncatedBuffer)
        );

        // Trailing bytes rejected (even if re-signed)
        let table = sample_multi_device_table();
        let mut wire = encode_dma_table(&table).expect("encode ok");
        let body_len = wire.len() - SHA256_DIGEST_LEN;
        let mut extended = wire[..body_len].to_vec();
        extended.push(0xAA);
        let d = sha256(&extended);
        extended.extend_from_slice(&d);
        assert_eq!(
            decode_dma_table(&extended),
            Err(DmaPreserveError::TrailingBytes)
        );

        // Bad magic rejected (even if re-signed)
        wire[0..4].copy_from_slice(b"NOPE");
        let d2 = sha256(&wire[..body_len]);
        wire[body_len..].copy_from_slice(&d2);
        assert_eq!(decode_dma_table(&wire), Err(DmaPreserveError::InvalidMagic));
    }

    #[test]
    fn test_sha256_fips_180_4_known_vectors() {
        let empty = sha256(b"");
        assert_eq!(
            empty,
            [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14,
                0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9, 0x24,
                0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c,
                0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55,
            ]
        );

        let abc = sha256(b"abc");
        assert_eq!(
            abc,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea,
                0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
                0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c,
                0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }
}
