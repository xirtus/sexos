// SPDX-License-Identifier: GPL-3.0-only
//! ARMv8-A 4-Level 4 KiB Granule MMU & Translation Table Engine.
//!
//! Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency
//! Stage-1 AArch64 virtual memory subsystem implementing:
//! - Exact ARMv8-A Stage-1 descriptor bit encodings (`VALID`, `TABLE`/`PAGE`,
//!   `AttrIndx[4:2]`, `AP[2:1]`, `SH[9:8]`, `AF`, `nG`, `OA[47:12]`, `PXN`, `UXN`)
//! - Strict W^X enforcement on both 4 KiB page mappings and 2 MiB block mappings
//!   (`MapError::WxViolation`), plus automatic `PXN` on all user-accessible pages
//!   so EL1 can never execute user-space memory
//! - 48-bit canonical virtual address split (`TTBR0_EL1` user low half
//!   `0x0000_0000_0000_0000..=0x0000_FFFF_FFFF_FFFF` and `TTBR1_EL1` kernel high
//!   half `0xFFFF_0000_0000_0000..=0xFFFF_FFFF_FFFF_FFFF`) with non-canonical
//!   address rejection
//! - 4-level (L0 -> L1 -> L2 -> L3) table walker, mapper, unmapper, `ASID(u16)`
//!   isolation, `MAIR_EL1` / `TCR_EL1` register encoders, and `TlbiShootdownPlan`
//!   generation with Inner-Shareable TLBI coalescing

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

/// 4 KiB base translation granule size in bytes.
pub const PAGE_SIZE_4K: u64 = 4096;
/// Bit mask for 4 KiB page offset (`0xFFF`).
pub const PAGE_OFFSET_MASK_4K: u64 = PAGE_SIZE_4K - 1;

/// 2 MiB Level-2 block size in bytes.
pub const BLOCK_SIZE_2M: u64 = 2 * 1024 * 1024;
/// Bit mask for 2 MiB block offset (`0x1F_FFFF`).
pub const BLOCK_OFFSET_MASK_2M: u64 = BLOCK_SIZE_2M - 1;

/// Number of 64-bit descriptors in a 4 KiB translation table (512 entries).
pub const ENTRIES_PER_TABLE: usize = 512;

/// Maximum 48-bit physical address (exclusive): `2^48`.
pub const MAX_PA_48BIT: u64 = 1u64 << 48;

/// Upper bound (inclusive) of the 48-bit `TTBR0_EL1` user low canonical half.
pub const TTBR0_MAX_VA: u64 = 0x0000_FFFF_FFFF_FFFF;
/// Lower bound (inclusive) of the 48-bit `TTBR1_EL1` kernel high canonical half.
pub const TTBR1_MIN_VA: u64 = 0xFFFF_0000_0000_0000;

/// Default base physical address for the internal simulated table pool.
pub const DEFAULT_TABLE_POOL_PA_BASE: u64 = 0x0000_0000_4000_0000;

/// Default number of per-VA TLB invalidations before coalescing into an
/// ASID-wide (`TLBI ASIDE1IS`) or VM-wide (`TLBI VMALLE1IS`) shootdown.
pub const DEFAULT_TLBI_VA_COALESCE_THRESHOLD: usize = 16;

// ============================================================================
// Stage-1 ARMv8-A Descriptor Bit Constants
// ============================================================================

/// Descriptor valid bit (bit 0).
pub const DESC_VALID: u64 = 1u64 << 0;
/// Descriptor table/page bit (bit 1): `1` = L0/L1/L2 Table or L3 Page; `0` = L1/L2 Block.
pub const DESC_TABLE: u64 = 1u64 << 1;
/// `AttrIndx[4:2]` field shift.
pub const DESC_ATTR_INDX_SHIFT: u32 = 2;
/// `AttrIndx[4:2]` field mask.
pub const DESC_ATTR_INDX_MASK: u64 = 0b111u64 << DESC_ATTR_INDX_SHIFT;
/// Non-Secure bit (bit 5).
pub const DESC_NS: u64 = 1u64 << 5;
/// `AP[2:1]` access permissions shift (bits 7:6).
pub const DESC_AP_SHIFT: u32 = 6;
/// `AP[2:1]` access permissions mask (bits 7:6).
pub const DESC_AP_MASK: u64 = 0b11u64 << DESC_AP_SHIFT;
/// `SH[9:8]` shareability shift (bits 9:8).
pub const DESC_SH_SHIFT: u32 = 8;
/// `SH[9:8]` shareability mask (bits 9:8).
pub const DESC_SH_MASK: u64 = 0b11u64 << DESC_SH_SHIFT;
/// Access Flag bit (bit 10). Must be 1 to prevent Access Flag fault.
pub const DESC_AF: u64 = 1u64 << 10;
/// Not-Global bit (bit 11). `1` tags the TLB entry with the current ASID.
pub const DESC_NG: u64 = 1u64 << 11;
/// Output Address mask for 4 KiB pages and table descriptors (`OA[47:12]`).
pub const DESC_OA_4K_MASK: u64 = 0x0000_FFFF_FFFF_F000;
/// Output Address mask for 2 MiB Level-2 block descriptors (`OA[47:21]`).
pub const DESC_OA_2M_MASK: u64 = 0x0000_FFFF_FFE0_0000;
/// Privileged Execute-Never bit (bit 53).
pub const DESC_PXN: u64 = 1u64 << 53;
/// Unprivileged Execute-Never bit (bit 54).
pub const DESC_UXN: u64 = 1u64 << 54;

// ============================================================================
// Core Types: Memory Attributes, Permissions, Shareability, ASID, Errors
// ============================================================================

/// Index into `MAIR_EL1` (`AttrIndx[4:2]` in Stage-1 descriptors).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MemoryAttrIdx {
    /// `MAIR_EL1` slot 0: Device-nGnRnE (`0x00`) — strongly ordered MMIO.
    DeviceNGnRnE = 0,
    /// `MAIR_EL1` slot 1: Normal Write-Back RW-Allocate Cacheable (`0xFF`).
    NormalWriteBack = 1,
    /// `MAIR_EL1` slot 2: Normal Non-Cacheable (`0x44`).
    NormalNonCacheable = 2,
}

impl MemoryAttrIdx {
    /// Returns the 3-bit `AttrIndx` value (`0..=7`).
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decodes an `AttrIndx` value (`0..=7`) into a known [`MemoryAttrIdx`].
    #[inline]
    pub const fn from_u8(val: u8) -> Option<Self> {
        match val & 0b111 {
            0 => Some(Self::DeviceNGnRnE),
            1 => Some(Self::NormalWriteBack),
            2 => Some(Self::NormalNonCacheable),
            _ => None,
        }
    }
}

/// ARMv8-A Stage-1 `AP[2:1]` data access permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum AccessPerms {
    /// `AP[2:1] = 0b00`: EL1 Read/Write, EL0 No Access.
    KernelRw = 0b00,
    /// `AP[2:1] = 0b01`: EL1 Read/Write, EL0 Read/Write.
    UserRw = 0b01,
    /// `AP[2:1] = 0b10`: EL1 Read-Only, EL0 No Access.
    KernelRo = 0b10,
    /// `AP[2:1] = 0b11`: EL1 Read-Only, EL0 Read-Only.
    UserRo = 0b11,
}

impl AccessPerms {
    /// Returns the 2-bit `AP[2:1]` encoding.
    #[inline]
    pub const fn ap_bits(self) -> u64 {
        (self as u64) & 0b11
    }

    /// Decodes a 2-bit `AP[2:1]` field.
    #[inline]
    pub const fn from_ap_bits(bits: u64) -> Self {
        match bits & 0b11 {
            0b00 => Self::KernelRw,
            0b01 => Self::UserRw,
            0b10 => Self::KernelRo,
            _ => Self::UserRo,
        }
    }

    /// Returns `true` if this permission allows writes (by kernel or user).
    #[inline]
    pub const fn is_writable(self) -> bool {
        matches!(self, Self::KernelRw | Self::UserRw)
    }

    /// Returns `true` if EL0 (user space) has any access (read or write).
    #[inline]
    pub const fn is_user_accessible(self) -> bool {
        matches!(self, Self::UserRw | Self::UserRo)
    }
}

/// ARMv8-A Stage-1 `SH[9:8]` shareability attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Shareability {
    /// `SH = 0b00`: Non-shareable.
    NonShareable = 0b00,
    /// `SH = 0b10`: Outer Shareable.
    OuterShareable = 0b10,
    /// `SH = 0b11`: Inner Shareable (standard for SMP Normal memory).
    InnerShareable = 0b11,
}

impl Shareability {
    /// Returns the 2-bit `SH[9:8]` encoding.
    #[inline]
    pub const fn sh_bits(self) -> u64 {
        (self as u64) & 0b11
    }

    /// Decodes a 2-bit `SH[9:8]` field (`0b01` is reserved in ARMv8-A).
    #[inline]
    pub const fn from_sh_bits(bits: u64) -> Option<Self> {
        match bits & 0b11 {
            0b00 => Some(Self::NonShareable),
            0b10 => Some(Self::OuterShareable),
            0b11 => Some(Self::InnerShareable),
            _ => None,
        }
    }
}

/// 16-bit Address Space Identifier (`ASID`) stored in `TTBR0_EL1[63:48]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Asid(pub u16);

impl Asid {
    /// Global/kernel ASID `0`.
    pub const KERNEL: Self = Self(0);

    /// Returns the raw 16-bit ASID value.
    #[inline]
    pub const fn raw(self) -> u16 {
        self.0
    }
}

/// Canonical 48-bit virtual address region selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VaRegion {
    /// `TTBR0_EL1` low half (`0x0000_0000_0000_0000..=0x0000_FFFF_FFFF_FFFF`).
    UserLow,
    /// `TTBR1_EL1` high half (`0xFFFF_0000_0000_0000..=0xFFFF_FFFF_FFFF_FFFF`).
    KernelHigh,
}

/// Classifies a 64-bit virtual address under 48-bit ARMv8-A canonical split.
///
/// Returns `None` for addresses in the non-canonical hole
/// (`0x0001_0000_0000_0000..=0xFFFE_FFFF_FFFF_FFFF`).
#[inline]
pub const fn classify_va(va: u64) -> Option<VaRegion> {
    match va >> 48 {
        0x0000 => Some(VaRegion::UserLow),
        0xFFFF => Some(VaRegion::KernelHigh),
        _ => None,
    }
}

/// Errors returned by MMU mapping, unmapping, and descriptor validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MapError {
    /// Strict W^X violation: mapping is simultaneously writable and executable,
    /// or user-accessible with kernel execution enabled (`PXN == 0`).
    WxViolation,
    /// Virtual address is in the 48-bit non-canonical hole.
    NonCanonicalAddress,
    /// Virtual or physical address is not aligned to the required 4 KiB / 2 MiB boundary.
    MisalignedAddress,
    /// Physical address exceeds the 48-bit output address space (`>= 2^48`).
    PhysicalAddressOutOfRange,
    /// Target virtual address is already mapped.
    AlreadyMapped,
    /// Target virtual address is not currently mapped.
    NotMapped,
    /// An L2 2 MiB block descriptor conflicts with a 4 KiB page operation.
    BlockEntryConflict,
    /// An L2 table descriptor (pointing to an L3 table) conflicts with a 2 MiB block operation.
    TableEntryConflict,
    /// Attempted to map a user-accessible (`UserRw`/`UserRo`) page in `TTBR1_EL1` kernel high half.
    UserMappingInKernelHalf,
}

/// High-level mapping attributes passed to `map_4k` and `map_2m_block`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MapFlags {
    /// Data access permissions (`AP[2:1]`).
    pub perms: AccessPerms,
    /// Whether code execution is permitted (for EL0 on user perms, EL1 on kernel perms).
    /// Must be `false` whenever `perms.is_writable()` is `true` (strict W^X).
    pub executable: bool,
    /// `MAIR_EL1` attribute index.
    pub attr: MemoryAttrIdx,
    /// Shareability domain (`SH[9:8]`).
    pub shareability: Shareability,
}

impl MapFlags {
    /// Constructs a new [`MapFlags`] descriptor specification.
    #[inline]
    pub const fn new(
        perms: AccessPerms,
        executable: bool,
        attr: MemoryAttrIdx,
        shareability: Shareability,
    ) -> Self {
        Self {
            perms,
            executable,
            attr,
            shareability,
        }
    }

    /// Normal write-back inner-shareable kernel data (`KernelRw`, NX).
    #[inline]
    pub const fn kernel_data() -> Self {
        Self::new(
            AccessPerms::KernelRw,
            false,
            MemoryAttrIdx::NormalWriteBack,
            Shareability::InnerShareable,
        )
    }

    /// Normal write-back inner-shareable kernel code (`KernelRo`, `PXN=0`, `UXN=1`).
    #[inline]
    pub const fn kernel_code() -> Self {
        Self::new(
            AccessPerms::KernelRo,
            true,
            MemoryAttrIdx::NormalWriteBack,
            Shareability::InnerShareable,
        )
    }

    /// Device-nGnRnE non-shareable kernel MMIO (`KernelRw`, NX).
    #[inline]
    pub const fn kernel_mmio() -> Self {
        Self::new(
            AccessPerms::KernelRw,
            false,
            MemoryAttrIdx::DeviceNGnRnE,
            Shareability::NonShareable,
        )
    }

    /// Normal write-back inner-shareable user data (`UserRw`, `PXN=1`, `UXN=1`).
    #[inline]
    pub const fn user_data() -> Self {
        Self::new(
            AccessPerms::UserRw,
            false,
            MemoryAttrIdx::NormalWriteBack,
            Shareability::InnerShareable,
        )
    }

    /// Normal write-back inner-shareable user code (`UserRo`, `PXN=1`, `UXN=0`).
    #[inline]
    pub const fn user_code() -> Self {
        Self::new(
            AccessPerms::UserRo,
            true,
            MemoryAttrIdx::NormalWriteBack,
            Shareability::InnerShareable,
        )
    }
}

// ============================================================================
// ARMv8-A Stage-1 PageTableEntry
// ============================================================================

/// 64-bit ARMv8-A Stage-1 Translation Table Descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct PageTableEntry(pub u64);

impl PageTableEntry {
    /// Invalid (unmapped) descriptor (`0`).
    pub const INVALID: Self = Self(0);

    /// Wraps a raw 64-bit descriptor value.
    #[inline]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the raw 64-bit descriptor encoding.
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// Creates an L0/L1/L2 next-level Table descriptor pointing to a 4 KiB-aligned child table PA.
    pub const fn new_table(next_table_pa: u64) -> Result<Self, MapError> {
        if next_table_pa >= MAX_PA_48BIT {
            return Err(MapError::PhysicalAddressOutOfRange);
        }
        if (next_table_pa & PAGE_OFFSET_MASK_4K) != 0 {
            return Err(MapError::MisalignedAddress);
        }
        Ok(Self(DESC_VALID | DESC_TABLE | (next_table_pa & DESC_OA_4K_MASK)))
    }

    /// Creates an L3 4 KiB Page descriptor with strict W^X and automatic `PXN` on user mappings.
    pub const fn new_page_4k(
        pa: u64,
        flags: MapFlags,
        non_global: bool,
    ) -> Result<Self, MapError> {
        if pa >= MAX_PA_48BIT {
            return Err(MapError::PhysicalAddressOutOfRange);
        }
        if (pa & PAGE_OFFSET_MASK_4K) != 0 {
            return Err(MapError::MisalignedAddress);
        }
        Self::encode_leaf(pa & DESC_OA_4K_MASK, DESC_VALID | DESC_TABLE, flags, non_global)
    }

    /// Creates an L2 2 MiB Block descriptor with strict W^X and automatic `PXN` on user mappings.
    pub const fn new_block_2m(
        pa: u64,
        flags: MapFlags,
        non_global: bool,
    ) -> Result<Self, MapError> {
        if pa >= MAX_PA_48BIT {
            return Err(MapError::PhysicalAddressOutOfRange);
        }
        if (pa & BLOCK_OFFSET_MASK_2M) != 0 {
            return Err(MapError::MisalignedAddress);
        }
        // L2 Block descriptor has bit 0 (VALID) = 1 and bit 1 (TABLE) = 0.
        Self::encode_leaf(pa & DESC_OA_2M_MASK, DESC_VALID, flags, non_global)
    }

    /// Shared leaf descriptor encoder enforcing strict W^X and automatic `PXN`.
    const fn encode_leaf(
        oa_bits: u64,
        type_bits: u64,
        flags: MapFlags,
        non_global: bool,
    ) -> Result<Self, MapError> {
        // Strict W^X: refuse any mapping that is simultaneously Writable AND Executable.
        if flags.perms.is_writable() && flags.executable {
            return Err(MapError::WxViolation);
        }

        // Compute PXN (bit 53) and UXN (bit 54):
        // - User-accessible pages ALWAYS have PXN = 1 (kernel never executes user memory).
        // - User-executable (`UserRo` + executable): PXN = 1, UXN = 0.
        // - Kernel-executable (`KernelRo` + executable): PXN = 0, UXN = 1.
        // - Non-executable: PXN = 1, UXN = 1.
        let (pxn_bit, uxn_bit) = if flags.perms.is_user_accessible() {
            let uxn = if flags.executable { 0 } else { DESC_UXN };
            (DESC_PXN, uxn)
        } else {
            let pxn = if flags.executable { 0 } else { DESC_PXN };
            (pxn, DESC_UXN)
        };

        let ng_bit = if non_global { DESC_NG } else { 0 };

        let raw = type_bits
            | ((flags.attr.as_u8() as u64) << DESC_ATTR_INDX_SHIFT)
            | (flags.perms.ap_bits() << DESC_AP_SHIFT)
            | (flags.shareability.sh_bits() << DESC_SH_SHIFT)
            | DESC_AF
            | ng_bit
            | oa_bits
            | pxn_bit
            | uxn_bit;

        Ok(Self(raw))
    }

    /// Validates that a leaf descriptor (4 KiB page or 2 MiB block) obeys strict W^X
    /// and never permits kernel execution (`PXN == 0`) of user-accessible memory.
    pub const fn validate_wx(self) -> Result<(), MapError> {
        if !self.is_valid() {
            return Ok(());
        }
        let perms = self.access_perms();
        let pxn = self.is_pxn();
        let uxn = self.is_uxn();

        // Any writable mapping must have both PXN=1 and UXN=1.
        if perms.is_writable() && (!pxn || !uxn) {
            return Err(MapError::WxViolation);
        }
        // Any user-accessible mapping must have PXN=1 (no kernel execution of user pages).
        if perms.is_user_accessible() && !pxn {
            return Err(MapError::WxViolation);
        }
        Ok(())
    }

    /// Returns `true` if bit 0 (`VALID`) is set.
    #[inline]
    pub const fn is_valid(self) -> bool {
        (self.0 & DESC_VALID) != 0
    }

    /// Returns `true` if `VALID` and `TABLE` (bits `[1:0] == 0b11`).
    /// For L0/L1/L2 this identifies a Table descriptor; for L3 it identifies a 4 KiB Page.
    #[inline]
    pub const fn is_table_or_page(self) -> bool {
        (self.0 & (DESC_VALID | DESC_TABLE)) == (DESC_VALID | DESC_TABLE)
    }

    /// Returns `true` if `VALID = 1` and `TABLE = 0` (bits `[1:0] == 0b01`),
    /// identifying an L1/L2 Block descriptor.
    #[inline]
    pub const fn is_block(self) -> bool {
        (self.0 & (DESC_VALID | DESC_TABLE)) == DESC_VALID
    }

    /// Extracts the 4 KiB-aligned output address (`OA[47:12]`).
    #[inline]
    pub const fn output_addr_4k(self) -> u64 {
        self.0 & DESC_OA_4K_MASK
    }

    /// Extracts the 2 MiB-aligned output address (`OA[47:21]`).
    #[inline]
    pub const fn output_addr_2m(self) -> u64 {
        self.0 & DESC_OA_2M_MASK
    }

    /// Decodes `AP[2:1]` (bits `[7:6]`).
    #[inline]
    pub const fn access_perms(self) -> AccessPerms {
        AccessPerms::from_ap_bits((self.0 & DESC_AP_MASK) >> DESC_AP_SHIFT)
    }

    /// Decodes `AttrIndx[4:2]` (bits `[4:2]`).
    #[inline]
    pub const fn attr_idx(self) -> Option<MemoryAttrIdx> {
        MemoryAttrIdx::from_u8(((self.0 & DESC_ATTR_INDX_MASK) >> DESC_ATTR_INDX_SHIFT) as u8)
    }

    /// Decodes `SH[9:8]` (bits `[9:8]`).
    #[inline]
    pub const fn shareability(self) -> Option<Shareability> {
        Shareability::from_sh_bits((self.0 & DESC_SH_MASK) >> DESC_SH_SHIFT)
    }

    /// Returns `true` if Access Flag (`AF`, bit 10) is set.
    #[inline]
    pub const fn is_accessed(self) -> bool {
        (self.0 & DESC_AF) != 0
    }

    /// Returns `true` if Not-Global (`nG`, bit 11) is set.
    #[inline]
    pub const fn is_non_global(self) -> bool {
        (self.0 & DESC_NG) != 0
    }

    /// Returns `true` if Privileged Execute-Never (`PXN`, bit 53) is set.
    #[inline]
    pub const fn is_pxn(self) -> bool {
        (self.0 & DESC_PXN) != 0
    }

    /// Returns `true` if Unprivileged Execute-Never (`UXN`, bit 54) is set.
    #[inline]
    pub const fn is_uxn(self) -> bool {
        (self.0 & DESC_UXN) != 0
    }
}

// ============================================================================
// System Registers: MAIR_EL1 and TCR_EL1
// ============================================================================

/// `MAIR_EL1` Memory Attribute Indirection Register configuration.
///
/// Holds eight 8-bit attribute slots (`Attr0..=Attr7`) indexed by Stage-1
/// descriptor `AttrIndx[4:2]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MairEl1Config {
    attrs: [u8; 8],
}

impl MairEl1Config {
    /// Device-nGnRnE byte encoding (`0x00`).
    pub const ATTR_DEVICE_NGNRNE: u8 = 0x00;
    /// Normal Outer/Inner Write-Back Non-transient RW-Allocate (`0xFF`).
    pub const ATTR_NORMAL_WB_RWA: u8 = 0xFF;
    /// Normal Outer/Inner Non-Cacheable (`0x44`).
    pub const ATTR_NORMAL_NC: u8 = 0x44;

    /// Standard SexOS AArch64 `MAIR_EL1` layout:
    /// - Slot 0 (`DeviceNGnRnE`): `0x00`
    /// - Slot 1 (`NormalWriteBack`): `0xFF`
    /// - Slot 2 (`NormalNonCacheable`): `0x44`
    /// - Slots 3..7: `0x00`
    #[inline]
    pub const fn standard() -> Self {
        Self {
            attrs: [
                Self::ATTR_DEVICE_NGNRNE,
                Self::ATTR_NORMAL_WB_RWA,
                Self::ATTR_NORMAL_NC,
                0x00,
                0x00,
                0x00,
                0x00,
                0x00,
            ],
        }
    }

    /// Returns the 8-bit attribute encoding for a [`MemoryAttrIdx`].
    #[inline]
    pub const fn attr_byte(&self, idx: MemoryAttrIdx) -> u8 {
        self.attrs[idx.as_u8() as usize]
    }

    /// Sets a custom 8-bit attribute encoding for slot `idx` (`0..8`).
    #[inline]
    pub fn set_slot(&mut self, idx: u8, value: u8) -> bool {
        if (idx as usize) < self.attrs.len() {
            self.attrs[idx as usize] = value;
            true
        } else {
            false
        }
    }

    /// Encodes the full 64-bit `MAIR_EL1` register value.
    #[inline]
    pub const fn encode(&self) -> u64 {
        (self.attrs[0] as u64)
            | ((self.attrs[1] as u64) << 8)
            | ((self.attrs[2] as u64) << 16)
            | ((self.attrs[3] as u64) << 24)
            | ((self.attrs[4] as u64) << 32)
            | ((self.attrs[5] as u64) << 40)
            | ((self.attrs[6] as u64) << 48)
            | ((self.attrs[7] as u64) << 56)
    }
}

/// Intermediate Physical Address Size (`TCR_EL1.IPS[34:32]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum IpsSize {
    /// 32-bit PA (4 GiB): `0b000`.
    Bits32 = 0b000,
    /// 36-bit PA (64 GiB): `0b001`.
    Bits36 = 0b001,
    /// 40-bit PA (1 TiB): `0b010`.
    Bits40 = 0b010,
    /// 42-bit PA (4 TiB): `0b011`.
    Bits42 = 0b011,
    /// 44-bit PA (16 TiB): `0b100`.
    Bits44 = 0b100,
    /// 48-bit PA (256 TiB): `0b101`.
    Bits48 = 0b101,
}

/// `TCR_EL1` Translation Control Register configuration for 4 KiB granule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TcrEl1Config {
    /// `T0SZ[5:0]`: Size offset of `TTBR0_EL1` (`64 - va_bits`, `16` for 48-bit VA).
    pub t0sz: u8,
    /// `T1SZ[21:16]`: Size offset of `TTBR1_EL1` (`64 - va_bits`, `16` for 48-bit VA).
    pub t1sz: u8,
    /// `IRGN0[9:8]` / `IRGN1[25:24]`: Inner cacheability for table walks (`0b01` = WB RWA).
    pub irgn: u8,
    /// `ORGN0[11:10]` / `ORGN1[27:26]`: Outer cacheability for table walks (`0b01` = WB RWA).
    pub orgn: u8,
    /// `SH0[13:12]` / `SH1[29:28]`: Shareability for table walks.
    pub shareability: Shareability,
    /// `IPS[34:32]`: Intermediate Physical Address size.
    pub ips: IpsSize,
    /// `AS[36]`: `true` = 16-bit ASID, `false` = 8-bit ASID.
    pub asid_16bit: bool,
    /// `A1[22]`: `false` = `TTBR0_EL1.ASID` selects ASID; `true` = `TTBR1_EL1.ASID`.
    pub asid_in_ttbr1: bool,
    /// `EPD0[7]`: Disable `TTBR0_EL1` translation table walks.
    pub disable_ttbr0_walk: bool,
    /// `EPD1[23]`: Disable `TTBR1_EL1` translation table walks.
    pub disable_ttbr1_walk: bool,
    /// `TBI0[37]`: Top Byte Ignored for `TTBR0_EL1`.
    pub tbi0: bool,
    /// `TBI1[38]`: Top Byte Ignored for `TTBR1_EL1`.
    pub tbi1: bool,
}

impl TcrEl1Config {
    /// `TG0[15:14]` encoding for 4 KiB granule (`0b00`).
    pub const TG0_4K: u64 = 0b00;
    /// `TG1[31:30]` encoding for 4 KiB granule (`0b10`).
    pub const TG1_4K: u64 = 0b10;
    /// `IRGN`/`ORGN` encoding for Normal Write-Back Read-Allocate Write-Allocate (`0b01`).
    pub const RGN_WB_RWA: u8 = 0b01;

    /// Standard 48-bit VA (`T0SZ = T1SZ = 16`), 4 KiB granule (`TG0 = 0b00`, `TG1 = 0b10`),
    /// Inner-Shareable WB-RWA walks, 48-bit IPA (`IPS = 0b101`), 16-bit ASID in `TTBR0_EL1`.
    #[inline]
    pub const fn standard_48bit_4k() -> Self {
        Self {
            t0sz: 16,
            t1sz: 16,
            irgn: Self::RGN_WB_RWA,
            orgn: Self::RGN_WB_RWA,
            shareability: Shareability::InnerShareable,
            ips: IpsSize::Bits48,
            asid_16bit: true,
            asid_in_ttbr1: false,
            disable_ttbr0_walk: false,
            disable_ttbr1_walk: false,
            tbi0: false,
            tbi1: false,
        }
    }

    /// Encodes the full 64-bit `TCR_EL1` register value.
    #[inline]
    pub const fn encode(&self) -> u64 {
        let t0sz = (self.t0sz as u64) & 0x3F;
        let epd0 = if self.disable_ttbr0_walk { 1u64 << 7 } else { 0 };
        let irgn0 = ((self.irgn as u64) & 0b11) << 8;
        let orgn0 = ((self.orgn as u64) & 0b11) << 10;
        let sh0 = self.shareability.sh_bits() << 12;
        let tg0 = Self::TG0_4K << 14;

        let t1sz = ((self.t1sz as u64) & 0x3F) << 16;
        let a1 = if self.asid_in_ttbr1 { 1u64 << 22 } else { 0 };
        let epd1 = if self.disable_ttbr1_walk { 1u64 << 23 } else { 0 };
        let irgn1 = ((self.irgn as u64) & 0b11) << 24;
        let orgn1 = ((self.orgn as u64) & 0b11) << 26;
        let sh1 = self.shareability.sh_bits() << 28;
        let tg1 = Self::TG1_4K << 30;

        let ips = ((self.ips as u64) & 0b111) << 32;
        let as_bit = if self.asid_16bit { 1u64 << 36 } else { 0 };
        let tbi0 = if self.tbi0 { 1u64 << 37 } else { 0 };
        let tbi1 = if self.tbi1 { 1u64 << 38 } else { 0 };

        t0sz | epd0
            | irgn0
            | orgn0
            | sh0
            | tg0
            | t1sz
            | a1
            | epd1
            | irgn1
            | orgn1
            | sh1
            | tg1
            | ips
            | as_bit
            | tbi0
            | tbi1
    }
}

// ============================================================================
// TLBI Shootdown Planning
// ============================================================================

/// Individual ARMv8-A Inner-Shareable TLB Invalidation operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TlbiOp {
    /// `TLBI VAE1IS, Xt`: invalidate by VA + ASID across Inner Shareable domain.
    VaAe1Is(Asid, u64),
    /// `TLBI ASIDE1IS, Xt`: invalidate all non-global entries matching ASID (Inner Shareable).
    AsidE1Is(Asid),
    /// `TLBI VMALLE1IS`: invalidate all EL1&0 TLB entries (Inner Shareable).
    VmAllE1Is,
}

impl TlbiOp {
    /// Encodes the 64-bit `Xt` operand for `TLBI` instructions that take a register operand.
    ///
    /// - `VaAe1Is(asid, va)`: `(asid << 48) | ((va >> 12) & 0x0000_0FFF_FFFF_FFFF)`
    /// - `AsidE1Is(asid)`: `asid << 48`
    /// - `VmAllE1Is`: `None` (no register operand)
    #[inline]
    pub const fn encode_operand(self) -> Option<u64> {
        match self {
            Self::VaAe1Is(asid, va) => {
                let va_field = (va >> 12) & 0x0000_0FFF_FFFF_FFFF;
                Some(((asid.0 as u64) << 48) | va_field)
            }
            Self::AsidE1Is(asid) => Some((asid.0 as u64) << 48),
            Self::VmAllE1Is => None,
        }
    }
}

/// Ordered Inner-Shareable TLB shootdown plan with architectural barrier requirements.
///
/// ARMv8-A break-before-make sequence:
/// 1. `DSB ISHST` (ensure descriptor store is visible to all table walkers in IS domain)
/// 2. Execute each [`TlbiOp`] in `ops`
/// 3. `DSB ISH` + `ISB` (wait for TLB invalidation completion and synchronize context)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlbiShootdownPlan {
    ops: Vec<TlbiOp>,
    /// Whether `DSB ISHST` must precede the TLBI sequence.
    pub requires_pre_dsb_ishst: bool,
    /// Whether `DSB ISH` + `ISB` must follow the TLBI sequence.
    pub requires_post_dsb_ish_isb: bool,
}

impl TlbiShootdownPlan {
    /// Creates an empty shootdown plan (no TLBI needed).
    #[inline]
    pub const fn empty() -> Self {
        Self {
            ops: Vec::new(),
            requires_pre_dsb_ishst: false,
            requires_post_dsb_ish_isb: false,
        }
    }

    /// Creates a single-VA shootdown plan (`TLBI VAE1IS`).
    pub fn for_va(asid: Asid, va: u64) -> Self {
        let mut ops = Vec::with_capacity(1);
        ops.push(TlbiOp::VaAe1Is(asid, va & !PAGE_OFFSET_MASK_4K));
        Self {
            ops,
            requires_pre_dsb_ishst: true,
            requires_post_dsb_ish_isb: true,
        }
    }

    /// Creates an ASID-wide shootdown plan (`TLBI ASIDE1IS`).
    pub fn for_asid(asid: Asid) -> Self {
        let mut ops = Vec::with_capacity(1);
        ops.push(TlbiOp::AsidE1Is(asid));
        Self {
            ops,
            requires_pre_dsb_ishst: true,
            requires_post_dsb_ish_isb: true,
        }
    }

    /// Creates a full EL1&0 shootdown plan (`TLBI VMALLE1IS`).
    pub fn full_el1() -> Self {
        let mut ops = Vec::with_capacity(1);
        ops.push(TlbiOp::VmAllE1Is);
        Self {
            ops,
            requires_pre_dsb_ishst: true,
            requires_post_dsb_ish_isb: true,
        }
    }

    /// Builds a shootdown plan for a contiguous range of `page_count` 4 KiB pages.
    ///
    /// When `page_count > coalesce_threshold`:
    /// - For non-global user ranges (`is_global_kernel == false`), coalesces to a single
    ///   [`TlbiOp::AsidE1Is`].
    /// - For global kernel ranges (`is_global_kernel == true`), coalesces to a single
    ///   [`TlbiOp::VmAllE1Is`].
    pub fn for_va_range(
        asid: Asid,
        start_va: u64,
        page_count: usize,
        is_global_kernel: bool,
        coalesce_threshold: usize,
    ) -> Self {
        if page_count == 0 {
            return Self::empty();
        }
        if page_count > coalesce_threshold {
            return if is_global_kernel {
                Self::full_el1()
            } else {
                Self::for_asid(asid)
            };
        }
        let aligned = start_va & !PAGE_OFFSET_MASK_4K;
        let mut ops = Vec::with_capacity(page_count);
        let mut i = 0usize;
        while i < page_count {
            let va = aligned.wrapping_add((i as u64).wrapping_mul(PAGE_SIZE_4K));
            ops.push(TlbiOp::VaAe1Is(asid, va));
            i += 1;
        }
        Self {
            ops,
            requires_pre_dsb_ishst: true,
            requires_post_dsb_ish_isb: true,
        }
    }

    /// Appends a TLBI operation to the plan, enabling barrier flags.
    pub fn push(&mut self, op: TlbiOp) {
        self.ops.push(op);
        self.requires_pre_dsb_ishst = true;
        self.requires_post_dsb_ish_isb = true;
    }

    /// Returns the ordered slice of TLBI operations.
    #[inline]
    pub fn ops(&self) -> &[TlbiOp] {
        &self.ops
    }

    /// Returns `true` if no TLBI operations are queued.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }
}

// ============================================================================
// 4-Level Translation Table & Address Space Engine
// ============================================================================

/// Detailed result from a full 4-level translation table walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TranslationDetail {
    /// Translated physical address (including intra-page / intra-block offset).
    pub pa: u64,
    /// Decoded `AP[2:1]` data permissions.
    pub perms: AccessPerms,
    /// Privileged Execute-Never (`PXN`, bit 53).
    pub pxn: bool,
    /// Unprivileged Execute-Never (`UXN`, bit 54).
    pub uxn: bool,
    /// Decoded `MAIR_EL1` attribute index.
    pub attr: Option<MemoryAttrIdx>,
    /// Decoded shareability domain.
    pub shareability: Option<Shareability>,
    /// Not-Global (`nG`, bit 11).
    pub non_global: bool,
    /// `true` if resolved by an L2 2 MiB block descriptor; `false` for an L3 4 KiB page.
    pub is_block_2m: bool,
    /// Canonical region (`UserLow` / `KernelHigh`) that serviced the walk.
    pub region: VaRegion,
    /// Raw leaf [`PageTableEntry`].
    pub entry: PageTableEntry,
}

/// A single 4 KiB-aligned 512-entry ARMv8-A translation table (L0, L1, L2, or L3).
#[derive(Debug, Clone)]
struct TranslationTable {
    phys_addr: u64,
    entries: [PageTableEntry; ENTRIES_PER_TABLE],
}

impl TranslationTable {
    fn new(phys_addr: u64) -> Self {
        Self {
            phys_addr,
            entries: [PageTableEntry::INVALID; ENTRIES_PER_TABLE],
        }
    }
}

/// Extracts the 9-bit L0..L3 table indices from a 48-bit canonical virtual address.
#[inline]
pub const fn va_indices(va: u64) -> (usize, usize, usize, usize) {
    let l0 = ((va >> 39) & 0x1FF) as usize;
    let l1 = ((va >> 30) & 0x1FF) as usize;
    let l2 = ((va >> 21) & 0x1FF) as usize;
    let l3 = ((va >> 12) & 0x1FF) as usize;
    (l0, l1, l2, l3)
}

/// ARMv8-A 4-Level 4 KiB Granule Address Space (`TTBR0_EL1` + `TTBR1_EL1`).
///
/// Manages two independent 4-level translation table hierarchies:
/// - `TTBR0_EL1` (user low half `0x0000_0000_0000_0000..=0x0000_FFFF_FFFF_FFFF`),
///   tagged with `Asid` and `nG = 1`
/// - `TTBR1_EL1` (kernel high half `0xFFFF_0000_0000_0000..=0xFFFF_FFFF_FFFF_FFFF`),
///   global (`nG = 0`)
#[derive(Debug, Clone)]
pub struct Aarch64AddressSpace {
    asid: Asid,
    tcr: TcrEl1Config,
    mair: MairEl1Config,
    pool_pa_base: u64,
    tables: Vec<TranslationTable>,
    ttbr0_root_idx: usize,
    ttbr1_root_idx: usize,
    pending_tlbi: Vec<TlbiOp>,
    pending_has_global_kernel: bool,
    coalesce_threshold: usize,
}

impl Aarch64AddressSpace {
    /// Creates a new 48-bit 4 KiB granule address space with the given [`Asid`].
    pub fn new(asid: Asid) -> Self {
        Self::with_config(
            asid,
            TcrEl1Config::standard_48bit_4k(),
            MairEl1Config::standard(),
            DEFAULT_TABLE_POOL_PA_BASE,
        )
    }

    /// Creates a new address space with explicit `TCR_EL1`, `MAIR_EL1`, and table-pool PA base.
    pub fn with_config(
        asid: Asid,
        tcr: TcrEl1Config,
        mair: MairEl1Config,
        pool_pa_base: u64,
    ) -> Self {
        let aligned_base = pool_pa_base & !PAGE_OFFSET_MASK_4K;
        let mut tables = Vec::with_capacity(8);
        tables.push(TranslationTable::new(aligned_base));
        tables.push(TranslationTable::new(aligned_base + PAGE_SIZE_4K));

        Self {
            asid,
            tcr,
            mair,
            pool_pa_base: aligned_base,
            tables,
            ttbr0_root_idx: 0,
            ttbr1_root_idx: 1,
            pending_tlbi: Vec::new(),
            pending_has_global_kernel: false,
            coalesce_threshold: DEFAULT_TLBI_VA_COALESCE_THRESHOLD,
        }
    }

    /// Returns this address space's [`Asid`].
    #[inline]
    pub const fn asid(&self) -> Asid {
        self.asid
    }

    /// Returns the `TCR_EL1` configuration.
    #[inline]
    pub const fn tcr_config(&self) -> TcrEl1Config {
        self.tcr
    }

    /// Returns the `MAIR_EL1` configuration.
    #[inline]
    pub const fn mair_config(&self) -> MairEl1Config {
        self.mair
    }

    /// Returns the physical address of the `TTBR0_EL1` L0 root table.
    #[inline]
    pub fn ttbr0_root_pa(&self) -> u64 {
        self.tables[self.ttbr0_root_idx].phys_addr
    }

    /// Returns the physical address of the `TTBR1_EL1` L0 root table.
    #[inline]
    pub fn ttbr1_root_pa(&self) -> u64 {
        self.tables[self.ttbr1_root_idx].phys_addr
    }

    /// Encodes `TTBR0_EL1`: `ASID[63:48] | BADDR[47:12]`.
    #[inline]
    pub fn ttbr0_el1(&self) -> u64 {
        ((self.asid.0 as u64) << 48) | (self.ttbr0_root_pa() & DESC_OA_4K_MASK)
    }

    /// Encodes `TTBR1_EL1`: `BADDR[47:12]` (ASID 0 when `TCR_EL1.A1 == 0`).
    #[inline]
    pub fn ttbr1_el1(&self) -> u64 {
        self.ttbr1_root_pa() & DESC_OA_4K_MASK
    }

    /// Returns the total number of allocated 4 KiB translation tables across L0..L3.
    #[inline]
    pub fn allocated_table_count(&self) -> usize {
        self.tables.len()
    }

    /// Allocates a new zeroed 4 KiB translation table from the internal pool.
    fn alloc_table(&mut self) -> Result<(usize, u64), MapError> {
        let idx = self.tables.len();
        let pa = self
            .pool_pa_base
            .checked_add((idx as u64).saturating_mul(PAGE_SIZE_4K))
            .ok_or(MapError::PhysicalAddressOutOfRange)?;
        if pa >= MAX_PA_48BIT {
            return Err(MapError::PhysicalAddressOutOfRange);
        }
        self.tables.push(TranslationTable::new(pa));
        Ok((idx, pa))
    }

    /// Resolves a table's pool index from its 4 KiB-aligned physical address.
    fn table_index_from_pa(&self, pa: u64) -> Option<usize> {
        if pa < self.pool_pa_base {
            return None;
        }
        let offset = pa - self.pool_pa_base;
        if (offset & PAGE_OFFSET_MASK_4K) != 0 {
            return None;
        }
        let idx = (offset / PAGE_SIZE_4K) as usize;
        if idx < self.tables.len() && self.tables[idx].phys_addr == pa {
            Some(idx)
        } else {
            None
        }
    }

    /// Ensures a next-level table exists at `table_idx[slot]`, allocating one if empty.
    fn ensure_next_table(&mut self, table_idx: usize, slot: usize) -> Result<usize, MapError> {
        let existing = self.tables[table_idx].entries[slot];
        if existing.is_valid() {
            if existing.is_block() {
                return Err(MapError::BlockEntryConflict);
            }
            let child_pa = existing.output_addr_4k();
            return self
                .table_index_from_pa(child_pa)
                .ok_or(MapError::NotMapped);
        }
        let (child_idx, child_pa) = self.alloc_table()?;
        let desc = PageTableEntry::new_table(child_pa)?;
        self.tables[table_idx].entries[slot] = desc;
        Ok(child_idx)
    }

    /// Maps a 4 KiB virtual page `va` -> `pa` with strict W^X and canonical validation.
    pub fn map_4k(&mut self, va: u64, pa: u64, flags: MapFlags) -> Result<PageTableEntry, MapError> {
        let region = classify_va(va).ok_or(MapError::NonCanonicalAddress)?;
        if (va & PAGE_OFFSET_MASK_4K) != 0 || (pa & PAGE_OFFSET_MASK_4K) != 0 {
            return Err(MapError::MisalignedAddress);
        }
        if region == VaRegion::KernelHigh && flags.perms.is_user_accessible() {
            return Err(MapError::UserMappingInKernelHalf);
        }

        let non_global = region == VaRegion::UserLow;
        let leaf = PageTableEntry::new_page_4k(pa, flags, non_global)?;
        leaf.validate_wx()?;

        let (l0_i, l1_i, l2_i, l3_i) = va_indices(va);
        let root_idx = match region {
            VaRegion::UserLow => self.ttbr0_root_idx,
            VaRegion::KernelHigh => self.ttbr1_root_idx,
        };

        let l1_idx = self.ensure_next_table(root_idx, l0_i)?;
        let l2_idx = self.ensure_next_table(l1_idx, l1_i)?;
        let l3_idx = self.ensure_next_table(l2_idx, l2_i)?;

        if self.tables[l3_idx].entries[l3_i].is_valid() {
            return Err(MapError::AlreadyMapped);
        }

        self.tables[l3_idx].entries[l3_i] = leaf;
        Ok(leaf)
    }

    /// Maps a 2 MiB Level-2 block `va` -> `pa` with strict W^X and canonical validation.
    pub fn map_2m_block(
        &mut self,
        va: u64,
        pa: u64,
        flags: MapFlags,
    ) -> Result<PageTableEntry, MapError> {
        let region = classify_va(va).ok_or(MapError::NonCanonicalAddress)?;
        if (va & BLOCK_OFFSET_MASK_2M) != 0 || (pa & BLOCK_OFFSET_MASK_2M) != 0 {
            return Err(MapError::MisalignedAddress);
        }
        if region == VaRegion::KernelHigh && flags.perms.is_user_accessible() {
            return Err(MapError::UserMappingInKernelHalf);
        }

        let non_global = region == VaRegion::UserLow;
        let leaf = PageTableEntry::new_block_2m(pa, flags, non_global)?;
        leaf.validate_wx()?;

        let (l0_i, l1_i, l2_i, _) = va_indices(va);
        let root_idx = match region {
            VaRegion::UserLow => self.ttbr0_root_idx,
            VaRegion::KernelHigh => self.ttbr1_root_idx,
        };

        let l1_idx = self.ensure_next_table(root_idx, l0_i)?;
        let l2_idx = self.ensure_next_table(l1_idx, l1_i)?;

        let existing = self.tables[l2_idx].entries[l2_i];
        if existing.is_valid() {
            if existing.is_table_or_page() {
                return Err(MapError::TableEntryConflict);
            }
            return Err(MapError::AlreadyMapped);
        }

        self.tables[l2_idx].entries[l2_i] = leaf;
        Ok(leaf)
    }

    /// Unmaps a 4 KiB page at `va`, returning the previously mapped 4 KiB-aligned PA
    /// and queueing the corresponding `TLBI` operation.
    pub fn unmap_4k(&mut self, va: u64) -> Result<u64, MapError> {
        let region = classify_va(va).ok_or(MapError::NonCanonicalAddress)?;
        if (va & PAGE_OFFSET_MASK_4K) != 0 {
            return Err(MapError::MisalignedAddress);
        }

        let (l0_i, l1_i, l2_i, l3_i) = va_indices(va);
        let root_idx = match region {
            VaRegion::UserLow => self.ttbr0_root_idx,
            VaRegion::KernelHigh => self.ttbr1_root_idx,
        };

        let l0_e = self.tables[root_idx].entries[l0_i];
        if !l0_e.is_table_or_page() {
            return Err(MapError::NotMapped);
        }
        let l1_idx = self
            .table_index_from_pa(l0_e.output_addr_4k())
            .ok_or(MapError::NotMapped)?;

        let l1_e = self.tables[l1_idx].entries[l1_i];
        if !l1_e.is_table_or_page() {
            return Err(MapError::NotMapped);
        }
        let l2_idx = self
            .table_index_from_pa(l1_e.output_addr_4k())
            .ok_or(MapError::NotMapped)?;

        let l2_e = self.tables[l2_idx].entries[l2_i];
        if !l2_e.is_valid() {
            return Err(MapError::NotMapped);
        }
        if l2_e.is_block() {
            return Err(MapError::BlockEntryConflict);
        }
        let l3_idx = self
            .table_index_from_pa(l2_e.output_addr_4k())
            .ok_or(MapError::NotMapped)?;

        let l3_e = self.tables[l3_idx].entries[l3_i];
        if !l3_e.is_table_or_page() {
            return Err(MapError::NotMapped);
        }

        let old_pa = l3_e.output_addr_4k();
        self.tables[l3_idx].entries[l3_i] = PageTableEntry::INVALID;
        self.record_tlbi_for_va(region, va);
        Ok(old_pa)
    }

    /// Unmaps a 2 MiB Level-2 block at `va`, returning the previously mapped 2 MiB-aligned PA
    /// and queueing the corresponding `TLBI` operation.
    pub fn unmap_2m_block(&mut self, va: u64) -> Result<u64, MapError> {
        let region = classify_va(va).ok_or(MapError::NonCanonicalAddress)?;
        if (va & BLOCK_OFFSET_MASK_2M) != 0 {
            return Err(MapError::MisalignedAddress);
        }

        let (l0_i, l1_i, l2_i, _) = va_indices(va);
        let root_idx = match region {
            VaRegion::UserLow => self.ttbr0_root_idx,
            VaRegion::KernelHigh => self.ttbr1_root_idx,
        };

        let l0_e = self.tables[root_idx].entries[l0_i];
        if !l0_e.is_table_or_page() {
            return Err(MapError::NotMapped);
        }
        let l1_idx = self
            .table_index_from_pa(l0_e.output_addr_4k())
            .ok_or(MapError::NotMapped)?;

        let l1_e = self.tables[l1_idx].entries[l1_i];
        if !l1_e.is_table_or_page() {
            return Err(MapError::NotMapped);
        }
        let l2_idx = self
            .table_index_from_pa(l1_e.output_addr_4k())
            .ok_or(MapError::NotMapped)?;

        let l2_e = self.tables[l2_idx].entries[l2_i];
        if !l2_e.is_valid() {
            return Err(MapError::NotMapped);
        }
        if !l2_e.is_block() {
            return Err(MapError::TableEntryConflict);
        }

        let old_pa = l2_e.output_addr_2m();
        self.tables[l2_idx].entries[l2_i] = PageTableEntry::INVALID;
        self.record_tlbi_for_va(region, va);
        Ok(old_pa)
    }

    /// Walks the 4-level translation tables for `va` and returns `Some((pa, perms))`.
    ///
    /// Returns `None` if `va` is non-canonical or unmapped.
    pub fn translate(&self, va: u64) -> Option<(u64, AccessPerms)> {
        self.translate_detailed(va).map(|d| (d.pa, d.perms))
    }

    /// Walks the 4-level translation tables for `va` and returns full decoded metadata.
    pub fn translate_detailed(&self, va: u64) -> Option<TranslationDetail> {
        let region = classify_va(va)?;
        let (l0_i, l1_i, l2_i, l3_i) = va_indices(va);

        let root_idx = match region {
            VaRegion::UserLow => self.ttbr0_root_idx,
            VaRegion::KernelHigh => self.ttbr1_root_idx,
        };

        let l0_e = self.tables[root_idx].entries[l0_i];
        if !l0_e.is_table_or_page() {
            return None;
        }
        let l1_idx = self.table_index_from_pa(l0_e.output_addr_4k())?;

        let l1_e = self.tables[l1_idx].entries[l1_i];
        if !l1_e.is_table_or_page() {
            return None;
        }
        let l2_idx = self.table_index_from_pa(l1_e.output_addr_4k())?;

        let l2_e = self.tables[l2_idx].entries[l2_i];
        if !l2_e.is_valid() {
            return None;
        }
        if l2_e.is_block() {
            let pa = l2_e.output_addr_2m() | (va & BLOCK_OFFSET_MASK_2M);
            return Some(TranslationDetail {
                pa,
                perms: l2_e.access_perms(),
                pxn: l2_e.is_pxn(),
                uxn: l2_e.is_uxn(),
                attr: l2_e.attr_idx(),
                shareability: l2_e.shareability(),
                non_global: l2_e.is_non_global(),
                is_block_2m: true,
                region,
                entry: l2_e,
            });
        }

        let l3_idx = self.table_index_from_pa(l2_e.output_addr_4k())?;
        let l3_e = self.tables[l3_idx].entries[l3_i];
        if !l3_e.is_table_or_page() {
            return None;
        }

        let pa = l3_e.output_addr_4k() | (va & PAGE_OFFSET_MASK_4K);
        Some(TranslationDetail {
            pa,
            perms: l3_e.access_perms(),
            pxn: l3_e.is_pxn(),
            uxn: l3_e.is_uxn(),
            attr: l3_e.attr_idx(),
            shareability: l3_e.shareability(),
            non_global: l3_e.is_non_global(),
            is_block_2m: false,
            region,
            entry: l3_e,
        })
    }

    /// Drains all pending TLBI invalidations accumulated by `unmap_4k`/`unmap_2m_block`
    /// into a coalesced [`TlbiShootdownPlan`].
    pub fn take_pending_tlbi_plan(&mut self) -> TlbiShootdownPlan {
        if self.pending_tlbi.is_empty() {
            return TlbiShootdownPlan::empty();
        }
        let mut drained = Vec::new();
        core::mem::swap(&mut drained, &mut self.pending_tlbi);
        let has_global = self.pending_has_global_kernel;
        self.pending_has_global_kernel = false;

        if drained.iter().any(|op| matches!(op, TlbiOp::VmAllE1Is)) {
            return TlbiShootdownPlan::full_el1();
        }
        if drained.len() > self.coalesce_threshold {
            return if has_global {
                TlbiShootdownPlan::full_el1()
            } else {
                TlbiShootdownPlan::for_asid(self.asid)
            };
        }

        let mut plan = TlbiShootdownPlan::empty();
        for op in drained {
            plan.push(op);
        }
        plan
    }

    fn record_tlbi_for_va(&mut self, region: VaRegion, va: u64) {
        match region {
            VaRegion::UserLow => {
                self.pending_tlbi
                    .push(TlbiOp::VaAe1Is(self.asid, va & !PAGE_OFFSET_MASK_4K));
            }
            VaRegion::KernelHigh => {
                self.pending_has_global_kernel = true;
                self.pending_tlbi
                    .push(TlbiOp::VaAe1Is(Asid::KERNEL, va & !PAGE_OFFSET_MASK_4K));
            }
        }
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_4k_map_translate_unmap_round_trip() {
        let mut space = Aarch64AddressSpace::new(Asid(7));
        let va = 0x0000_0000_0040_2000;
        let pa = 0x0000_0000_8012_3000;

        let entry = space
            .map_4k(va, pa, MapFlags::user_data())
            .expect("4 KiB user_data map should succeed");
        assert!(entry.is_valid());
        assert!(entry.is_table_or_page());
        assert!(entry.is_accessed());
        assert!(entry.is_non_global());
        assert_eq!(entry.output_addr_4k(), pa);
        assert_eq!(entry.access_perms(), AccessPerms::UserRw);
        assert_eq!(entry.attr_idx(), Some(MemoryAttrIdx::NormalWriteBack));
        assert_eq!(entry.shareability(), Some(Shareability::InnerShareable));

        // Base and intra-page offset translation.
        assert_eq!(space.translate(va), Some((pa, AccessPerms::UserRw)));
        assert_eq!(
            space.translate(va + 0xABC),
            Some((pa + 0xABC, AccessPerms::UserRw))
        );

        let detail = space.translate_detailed(va + 0x10).expect("detail");
        assert_eq!(detail.pa, pa + 0x10);
        assert!(!detail.is_block_2m);
        assert_eq!(detail.region, VaRegion::UserLow);
        assert!(detail.pxn);
        assert!(detail.uxn);

        // Unmap and verify subsequent translation returns None.
        let unmapped_pa = space.unmap_4k(va).expect("unmap_4k should succeed");
        assert_eq!(unmapped_pa, pa);
        assert_eq!(space.translate(va), None);
        assert_eq!(space.unmap_4k(va), Err(MapError::NotMapped));
    }

    #[test]
    fn test_2m_block_mapping_and_offset_translation() {
        let mut space = Aarch64AddressSpace::new(Asid(1));
        let va = 0xFFFF_8000_0020_0000; // 2 MiB aligned in TTBR1
        let pa = 0x0000_0000_8020_0000; // 2 MiB aligned

        let entry = space
            .map_2m_block(va, pa, MapFlags::kernel_data())
            .expect("2 MiB kernel block map should succeed");
        assert!(entry.is_valid());
        assert!(entry.is_block());
        assert!(!entry.is_table_or_page());
        assert!(!entry.is_non_global()); // Kernel TTBR1 mapping is global
        assert_eq!(entry.output_addr_2m(), pa);

        // Translate start, middle, and last byte of the 2 MiB block.
        assert_eq!(space.translate(va), Some((pa, AccessPerms::KernelRw)));
        assert_eq!(
            space.translate(va + 0x0010_0420),
            Some((pa + 0x0010_0420, AccessPerms::KernelRw))
        );
        assert_eq!(
            space.translate(va + BLOCK_SIZE_2M - 1),
            Some((pa + BLOCK_SIZE_2M - 1, AccessPerms::KernelRw))
        );

        let detail = space.translate_detailed(va + 0x5555).expect("block detail");
        assert!(detail.is_block_2m);
        assert_eq!(detail.region, VaRegion::KernelHigh);

        // Conflicting 4 KiB map or unmap inside a 2 MiB block must fail.
        assert_eq!(
            space.map_4k(va + PAGE_SIZE_4K, pa + PAGE_SIZE_4K, MapFlags::kernel_data()),
            Err(MapError::BlockEntryConflict)
        );
        assert_eq!(space.unmap_4k(va), Err(MapError::BlockEntryConflict));

        // Unmap the 2 MiB block cleanly.
        assert_eq!(space.unmap_2m_block(va), Ok(pa));
        assert_eq!(space.translate(va), None);
    }

    #[test]
    fn test_strict_wx_rejection_4k_and_2m() {
        let mut space = Aarch64AddressSpace::new(Asid(3));

        let user_rwx = MapFlags::new(
            AccessPerms::UserRw,
            true,
            MemoryAttrIdx::NormalWriteBack,
            Shareability::InnerShareable,
        );
        let kernel_rwx = MapFlags::new(
            AccessPerms::KernelRw,
            true,
            MemoryAttrIdx::NormalWriteBack,
            Shareability::InnerShareable,
        );

        // 4 KiB mappings must refuse W+X.
        assert_eq!(
            space.map_4k(0x0000_0000_0010_0000, 0x8000_0000, user_rwx),
            Err(MapError::WxViolation)
        );
        assert_eq!(
            space.map_4k(0xFFFF_0000_0010_0000, 0x8000_0000, kernel_rwx),
            Err(MapError::WxViolation)
        );

        // 2 MiB block mappings must refuse W+X.
        assert_eq!(
            space.map_2m_block(0x0000_0000_0020_0000, 0x8020_0000, user_rwx),
            Err(MapError::WxViolation)
        );
        assert_eq!(
            space.map_2m_block(0xFFFF_0000_0020_0000, 0x8020_0000, kernel_rwx),
            Err(MapError::WxViolation)
        );

        // Nothing should have been mapped.
        assert_eq!(space.translate(0x0000_0000_0010_0000), None);
        assert_eq!(space.translate(0xFFFF_0000_0010_0000), None);
    }

    #[test]
    fn test_automatic_pxn_on_user_pages_and_raw_validation() {
        let mut space = Aarch64AddressSpace::new(Asid(5));

        // UserRo + Exec => PXN=1 (automatic!), UXN=0.
        let user_code_va = 0x0000_0000_0040_0000;
        let user_code_entry = space
            .map_4k(user_code_va, 0x8001_0000, MapFlags::user_code())
            .expect("user code map");
        assert!(user_code_entry.is_pxn(), "PXN must be set on user code");
        assert!(!user_code_entry.is_uxn(), "UXN must be clear on user code");
        assert_eq!(user_code_entry.validate_wx(), Ok(()));

        // UserRw (non-exec) => PXN=1, UXN=1.
        let user_data_va = 0x0000_0000_0040_1000;
        let user_data_entry = space
            .map_4k(user_data_va, 0x8001_1000, MapFlags::user_data())
            .expect("user data map");
        assert!(user_data_entry.is_pxn());
        assert!(user_data_entry.is_uxn());

        // KernelRo + Exec => PXN=0, UXN=1.
        let kern_code_va = 0xFFFF_0000_0040_0000;
        let kern_code_entry = space
            .map_4k(kern_code_va, 0x8002_0000, MapFlags::kernel_code())
            .expect("kernel code map");
        assert!(!kern_code_entry.is_pxn());
        assert!(kern_code_entry.is_uxn());
        assert_eq!(kern_code_entry.validate_wx(), Ok(()));

        // Crafted raw descriptor: UserRw + Kernel-executable (PXN=0, UXN=1) must be refused!
        let forged_user_rw_kexec = PageTableEntry::from_raw(
            DESC_VALID
                | DESC_TABLE
                | (AccessPerms::UserRw.ap_bits() << DESC_AP_SHIFT)
                | DESC_AF
                | DESC_UXN, // PXN deliberately cleared!
        );
        assert_eq!(forged_user_rw_kexec.validate_wx(), Err(MapError::WxViolation));

        // Crafted raw descriptor: UserRo + Kernel-executable (PXN=0) must also be refused!
        let forged_user_ro_kexec = PageTableEntry::from_raw(
            DESC_VALID
                | DESC_TABLE
                | (AccessPerms::UserRo.ap_bits() << DESC_AP_SHIFT)
                | DESC_AF
                | DESC_UXN,
        );
        assert_eq!(forged_user_ro_kexec.validate_wx(), Err(MapError::WxViolation));
    }

    #[test]
    fn test_ttbr0_vs_ttbr1_canonical_split_and_non_canonical_rejection() {
        let mut space = Aarch64AddressSpace::new(Asid(9));

        // Canonical boundaries.
        assert_eq!(classify_va(0x0000_0000_0000_0000), Some(VaRegion::UserLow));
        assert_eq!(classify_va(TTBR0_MAX_VA), Some(VaRegion::UserLow));
        assert_eq!(classify_va(TTBR1_MIN_VA), Some(VaRegion::KernelHigh));
        assert_eq!(classify_va(0xFFFF_FFFF_FFFF_FFFF), Some(VaRegion::KernelHigh));

        // Non-canonical hole boundaries & interior.
        let non_canonical_addrs = [
            0x0001_0000_0000_0000,
            0x0000_FFFF_FFFF_FFFFu64.wrapping_add(1),
            0x8000_0000_0000_0000,
            0xFFFE_FFFF_FFFF_F000,
        ];
        for va in non_canonical_addrs {
            assert_eq!(classify_va(va), None);
            assert_eq!(
                space.map_4k(va, 0x8000_0000, MapFlags::kernel_data()),
                Err(MapError::NonCanonicalAddress)
            );
            assert_eq!(space.translate(va), None);
            assert_eq!(space.unmap_4k(va), Err(MapError::NonCanonicalAddress));
        }

        // Map top 4 KiB page of TTBR0 and bottom 4 KiB page of TTBR1.
        let low_va = 0x0000_FFFF_FFFF_F000;
        let high_va = 0xFFFF_0000_0000_0000;
        let low_entry = space
            .map_4k(low_va, 0x9000_0000, MapFlags::user_data())
            .expect("TTBR0 max page");
        let high_entry = space
            .map_4k(high_va, 0xA000_0000, MapFlags::kernel_data())
            .expect("TTBR1 min page");

        assert!(low_entry.is_non_global());
        assert!(!high_entry.is_non_global());
        assert_eq!(space.translate(low_va), Some((0x9000_0000, AccessPerms::UserRw)));
        assert_eq!(
            space.translate(high_va),
            Some((0xA000_0000, AccessPerms::KernelRw))
        );
    }

    #[test]
    fn test_mair_el1_register_encoding() {
        let mair = MairEl1Config::standard();
        assert_eq!(mair.attr_byte(MemoryAttrIdx::DeviceNGnRnE), 0x00);
        assert_eq!(mair.attr_byte(MemoryAttrIdx::NormalWriteBack), 0xFF);
        assert_eq!(mair.attr_byte(MemoryAttrIdx::NormalNonCacheable), 0x44);

        // Slot 0 = 0x00 (bits 7:0), Slot 1 = 0xFF (bits 15:8), Slot 2 = 0x44 (bits 23:16).
        assert_eq!(mair.encode(), 0x0000_0000_0044_FF00);

        let mut custom = mair;
        assert!(custom.set_slot(3, 0x04)); // Device-nGnRE in slot 3
        assert!(!custom.set_slot(8, 0xFF)); // Out of range
        assert_eq!(custom.encode(), 0x0000_0000_0444_FF00);
    }

    #[test]
    fn test_tcr_el1_register_encoding() {
        let tcr = TcrEl1Config::standard_48bit_4k();
        let raw = tcr.encode();

        assert_eq!(raw & 0x3F, 16, "T0SZ must be 16 for 48-bit VA");
        assert_eq!((raw >> 7) & 1, 0, "EPD0 must be 0");
        assert_eq!((raw >> 8) & 0b11, 0b01, "IRGN0 must be WB RWA");
        assert_eq!((raw >> 10) & 0b11, 0b01, "ORGN0 must be WB RWA");
        assert_eq!((raw >> 12) & 0b11, 0b11, "SH0 must be Inner Shareable");
        assert_eq!((raw >> 14) & 0b11, 0b00, "TG0 must be 0b00 for 4 KiB");

        assert_eq!((raw >> 16) & 0x3F, 16, "T1SZ must be 16 for 48-bit VA");
        assert_eq!((raw >> 22) & 1, 0, "A1 must be 0 (TTBR0 defines ASID)");
        assert_eq!((raw >> 23) & 1, 0, "EPD1 must be 0");
        assert_eq!((raw >> 24) & 0b11, 0b01, "IRGN1 must be WB RWA");
        assert_eq!((raw >> 26) & 0b11, 0b01, "ORGN1 must be WB RWA");
        assert_eq!((raw >> 28) & 0b11, 0b11, "SH1 must be Inner Shareable");
        assert_eq!((raw >> 30) & 0b11, 0b10, "TG1 must be 0b10 for 4 KiB");

        assert_eq!((raw >> 32) & 0b111, 0b101, "IPS must be 0b101 for 48-bit PA");
        assert_eq!((raw >> 36) & 1, 1, "AS must be 1 for 16-bit ASID");
        assert_eq!((raw >> 37) & 0b11, 0, "TBI0/TBI1 must be 0");
    }

    #[test]
    fn test_asid_isolation_and_ttbr0_encoding() {
        let mut proc_a = Aarch64AddressSpace::new(Asid(0x001A));
        let mut proc_b = Aarch64AddressSpace::new(Asid(0x002B));

        let shared_user_va = 0x0000_0000_1000_0000;
        let pa_a = 0x0000_0000_8100_0000;
        let pa_b = 0x0000_0000_8200_0000;

        proc_a
            .map_4k(shared_user_va, pa_a, MapFlags::user_data())
            .expect("proc_a map");
        proc_b
            .map_4k(shared_user_va, pa_b, MapFlags::user_code())
            .expect("proc_b map");

        // Distinct ASIDs encoded in TTBR0_EL1[63:48].
        assert_eq!(proc_a.ttbr0_el1() >> 48, 0x001A);
        assert_eq!(proc_b.ttbr0_el1() >> 48, 0x002B);
        assert_eq!(proc_a.ttbr1_el1() >> 48, 0);

        // Completely isolated translations for the same user VA.
        assert_eq!(
            proc_a.translate(shared_user_va),
            Some((pa_a, AccessPerms::UserRw))
        );
        assert_eq!(
            proc_b.translate(shared_user_va),
            Some((pa_b, AccessPerms::UserRo))
        );

        // Unmapping in proc_a does not affect proc_b and emits ASID 0x001A TLBI.
        assert_eq!(proc_a.unmap_4k(shared_user_va), Ok(pa_a));
        assert_eq!(proc_a.translate(shared_user_va), None);
        assert_eq!(
            proc_b.translate(shared_user_va),
            Some((pa_b, AccessPerms::UserRo))
        );

        let plan = proc_a.take_pending_tlbi_plan();
        assert_eq!(plan.ops(), &[TlbiOp::VaAe1Is(Asid(0x001A), shared_user_va)]);
    }

    #[test]
    fn test_tlbi_shootdown_plan_generation_and_coalescing() {
        let asid = Asid(0x1234);
        let base_va = 0x0000_0000_0050_0000;

        // Single VA shootdown & exact operand encoding.
        let single = TlbiShootdownPlan::for_va(asid, base_va + 0x789);
        assert!(single.requires_pre_dsb_ishst);
        assert!(single.requires_post_dsb_ish_isb);
        assert_eq!(single.ops(), &[TlbiOp::VaAe1Is(asid, base_va)]);
        assert_eq!(
            single.ops()[0].encode_operand(),
            Some((0x1234u64 << 48) | (base_va >> 12))
        );

        // Small range (<= threshold) emits individual VaAe1Is ops.
        let small = TlbiShootdownPlan::for_va_range(asid, base_va, 3, false, 16);
        assert_eq!(
            small.ops(),
            &[
                TlbiOp::VaAe1Is(asid, base_va),
                TlbiOp::VaAe1Is(asid, base_va + PAGE_SIZE_4K),
                TlbiOp::VaAe1Is(asid, base_va + 2 * PAGE_SIZE_4K),
            ]
        );

        // Large user range (> threshold) coalesces to a single AsidE1Is.
        let coalesced_user = TlbiShootdownPlan::for_va_range(asid, base_va, 32, false, 16);
        assert_eq!(coalesced_user.ops(), &[TlbiOp::AsidE1Is(asid)]);
        assert_eq!(
            coalesced_user.ops()[0].encode_operand(),
            Some(0x1234u64 << 48)
        );

        // Large global kernel range (> threshold) coalesces to VmAllE1Is.
        let coalesced_kernel =
            TlbiShootdownPlan::for_va_range(Asid::KERNEL, 0xFFFF_8000_0000_0000, 32, true, 16);
        assert_eq!(coalesced_kernel.ops(), &[TlbiOp::VmAllE1Is]);
        assert_eq!(coalesced_kernel.ops()[0].encode_operand(), None);

        // Empty range produces empty plan with no barriers needed.
        let empty = TlbiShootdownPlan::for_va_range(asid, base_va, 0, false, 16);
        assert!(empty.is_empty());
        assert!(!empty.requires_pre_dsb_ishst);
        assert!(!empty.requires_post_dsb_ish_isb);
    }

    #[test]
    fn test_descriptor_exact_bit_positions() {
        let pa = 0x0000_ABCD_EF12_3000;
        let flags = MapFlags::new(
            AccessPerms::UserRo,
            true,
            MemoryAttrIdx::NormalNonCacheable,
            Shareability::OuterShareable,
        );
        let entry = PageTableEntry::new_page_4k(pa, flags, true).expect("page entry");
        let raw = entry.raw();

        assert_eq!(raw & 0b11, 0b11, "VALID=1, PAGE=1");
        assert_eq!((raw >> 2) & 0b111, 2, "AttrIndx=2 (NormalNonCacheable)");
        assert_eq!((raw >> 6) & 0b11, 0b11, "AP[2:1]=0b11 (UserRo)");
        assert_eq!((raw >> 8) & 0b11, 0b10, "SH[9:8]=0b10 (OuterShareable)");
        assert_eq!((raw >> 10) & 1, 1, "AF=1");
        assert_eq!((raw >> 11) & 1, 1, "nG=1");
        assert_eq!(raw & DESC_OA_4K_MASK, pa, "OA[47:12] exact match");
        assert_eq!((raw >> 53) & 1, 1, "PXN=1 (automatic for user page)");
        assert_eq!((raw >> 54) & 1, 0, "UXN=0 (user executable)");
    }

    #[test]
    fn test_alignment_and_pa_bounds_rejection() {
        let mut space = Aarch64AddressSpace::new(Asid(2));

        // Misaligned 4 KiB VA & PA.
        assert_eq!(
            space.map_4k(0x0000_0000_0010_0001, 0x8000_0000, MapFlags::user_data()),
            Err(MapError::MisalignedAddress)
        );
        assert_eq!(
            space.map_4k(0x0000_0000_0010_0000, 0x8000_0800, MapFlags::user_data()),
            Err(MapError::MisalignedAddress)
        );

        // Misaligned 2 MiB VA & PA.
        assert_eq!(
            space.map_2m_block(0x0000_0000_0020_1000, 0x8020_0000, MapFlags::user_data()),
            Err(MapError::MisalignedAddress)
        );
        assert_eq!(
            space.map_2m_block(0x0000_0000_0020_0000, 0x8020_1000, MapFlags::user_data()),
            Err(MapError::MisalignedAddress)
        );

        // Physical address >= 2^48.
        assert_eq!(
            space.map_4k(0x0000_0000_0010_0000, MAX_PA_48BIT, MapFlags::user_data()),
            Err(MapError::PhysicalAddressOutOfRange)
        );
        assert_eq!(
            space.map_2m_block(0x0000_0000_0020_0000, MAX_PA_48BIT, MapFlags::user_data()),
            Err(MapError::PhysicalAddressOutOfRange)
        );
    }

    #[test]
    fn test_already_mapped_and_table_block_conflict() {
        let mut space = Aarch64AddressSpace::new(Asid(4));
        let va = 0x0000_0000_0040_0000; // 2 MiB aligned
        let pa = 0x0000_0000_8040_0000;

        space
            .map_4k(va, pa, MapFlags::user_data())
            .expect("initial 4k map");
        assert_eq!(
            space.map_4k(va, pa + PAGE_SIZE_4K, MapFlags::user_data()),
            Err(MapError::AlreadyMapped)
        );

        // Cannot place a 2 MiB block where an L3 table already exists.
        assert_eq!(
            space.map_2m_block(va, pa, MapFlags::user_data()),
            Err(MapError::TableEntryConflict)
        );
        assert_eq!(
            space.unmap_2m_block(va),
            Err(MapError::TableEntryConflict)
        );
    }

    #[test]
    fn test_user_mapping_in_kernel_half_rejected() {
        let mut space = Aarch64AddressSpace::new(Asid(6));
        let kern_va = 0xFFFF_8000_0000_0000;

        assert_eq!(
            space.map_4k(kern_va, 0x8000_0000, MapFlags::user_data()),
            Err(MapError::UserMappingInKernelHalf)
        );
        assert_eq!(
            space.map_4k(kern_va, 0x8000_0000, MapFlags::user_code()),
            Err(MapError::UserMappingInKernelHalf)
        );
        assert_eq!(
            space.map_2m_block(kern_va, 0x8020_0000, MapFlags::user_data()),
            Err(MapError::UserMappingInKernelHalf)
        );
    }

    #[test]
    fn test_pending_tlbi_coalescing_on_bulk_unmap() {
        let mut space = Aarch64AddressSpace::new(Asid(42));
        let base_va = 0x0000_0000_2000_0000;
        let base_pa = 0x0000_0000_9000_0000;

        // Map and unmap 20 pages (> DEFAULT_TLBI_VA_COALESCE_THRESHOLD = 16).
        for i in 0..20u64 {
            space
                .map_4k(
                    base_va + i * PAGE_SIZE_4K,
                    base_pa + i * PAGE_SIZE_4K,
                    MapFlags::user_data(),
                )
                .expect("bulk map");
        }
        for i in 0..20u64 {
            space
                .unmap_4k(base_va + i * PAGE_SIZE_4K)
                .expect("bulk unmap");
        }

        let plan = space.take_pending_tlbi_plan();
        assert_eq!(plan.ops(), &[TlbiOp::AsidE1Is(Asid(42))]);
        assert!(plan.requires_pre_dsb_ishst);
        assert!(plan.requires_post_dsb_ish_isb);

        // Subsequent take returns empty plan.
        assert!(space.take_pending_tlbi_plan().is_empty());
    }
}
