// SPDX-License-Identifier: GPL-3.0-only
//! Hardware CPU security posture auditing and IOMMU DMA domain isolation verifier.
//! Pure `#![no_std]`, zero heap allocation.

/// Hardware security features decoded from CPUID leaves and ACPI DMAR discovery.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuSecurityCaps(u32);

impl CpuSecurityCaps {
    pub const SMEP: Self = Self(1 << 0); pub const SMAP: Self = Self(1 << 1);
    pub const UMIP: Self = Self(1 << 2); pub const PKU: Self = Self(1 << 3);
    pub const CET_SHSTK: Self = Self(1 << 4); pub const CET_IBT: Self = Self(1 << 5);
    pub const NXE: Self = Self(1 << 6); pub const IOMMU_DMAR: Self = Self(1 << 7);

    pub const fn empty() -> Self { Self(0) }
    pub const fn bits(self) -> u32 { self.0 }
    pub const fn from_bits_truncate(bits: u32) -> Self { Self(bits & 0xFF) }
    pub const fn contains(self, other: Self) -> bool { (self.0 & other.0) == other.0 }
    pub const fn union(self, other: Self) -> Self { Self(self.0 | other.0) }
    pub const fn is_empty(self) -> bool { self.0 == 0 }

    /// Decode from CPUID leaf 7.0 (`ebx`/`ecx`/`edx`), leaf `0x8000_0001` (`edx`), and ACPI DMAR.
    pub const fn from_cpuid(l7_ebx: u32, l7_ecx: u32, l7_edx: u32, ext1_edx: u32, iommu_dmar: bool) -> Self {
        Self(((l7_ebx >> 7) & 1) | (((l7_ebx >> 20) & 1) << 1) | (((l7_ecx >> 2) & 1) << 2)
            | (((l7_ecx >> 3) & 1) << 3) | (((l7_ecx >> 7) & 1) << 4) | (((l7_edx >> 20) & 1) << 5)
            | (((ext1_edx >> 20) & 1) << 6) | ((iommu_dmar as u32) << 7))
    }
}

pub const CR0_WP: u64 = 1 << 16; pub const EFER_NXE: u64 = 1 << 11;
pub const CR4_UMIP: u64 = 1 << 11; pub const CR4_SMEP: u64 = 1 << 20;
pub const CR4_SMAP: u64 = 1 << 21; pub const CR4_PKE: u64 = 1 << 22;
pub const CR4_CET: u64 = 1 << 23;

pub const AUDIT_CR0_WP: u32 = 1 << 0; pub const AUDIT_CR4_SMEP: u32 = 1 << 1;
pub const AUDIT_CR4_SMAP: u32 = 1 << 2; pub const AUDIT_CR4_UMIP: u32 = 1 << 3;
pub const AUDIT_CR4_PKE: u32 = 1 << 4; pub const AUDIT_CR4_CET: u32 = 1 << 5;
pub const AUDIT_EFER_NXE: u32 = 1 << 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControlRegState { pub cr0: u64, pub cr4: u64, pub efer: u64 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardeningGrade { Enforced, Degraded, Insecure }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HardeningAudit { pub expected_bits: u32, pub enforced_bits: u32, pub missing_bits: u32, pub grade: HardeningGrade }

const fn bit_if(cond: bool, mask: u32) -> u32 { if cond { mask } else { 0 } }

/// Pure validator verifying supported CPU hardening bits are active in CR0/CR4/EFER.
/// Missing `CR0.WP` or supported `EFER.NXE` -> `Insecure`; other missing bits -> `Degraded`.
pub const fn audit_control_regs(caps: CpuSecurityCaps, regs: ControlRegState) -> HardeningAudit {
    let cet_sup = caps.contains(CpuSecurityCaps::CET_SHSTK) || caps.contains(CpuSecurityCaps::CET_IBT);
    let expected = AUDIT_CR0_WP
        | bit_if(caps.contains(CpuSecurityCaps::SMEP), AUDIT_CR4_SMEP)
        | bit_if(caps.contains(CpuSecurityCaps::SMAP), AUDIT_CR4_SMAP)
        | bit_if(caps.contains(CpuSecurityCaps::UMIP), AUDIT_CR4_UMIP)
        | bit_if(caps.contains(CpuSecurityCaps::PKU), AUDIT_CR4_PKE)
        | bit_if(cet_sup, AUDIT_CR4_CET)
        | bit_if(caps.contains(CpuSecurityCaps::NXE), AUDIT_EFER_NXE);
    let enforced = bit_if((regs.cr0 & CR0_WP) != 0, AUDIT_CR0_WP)
        | bit_if((regs.cr4 & CR4_SMEP) != 0, AUDIT_CR4_SMEP)
        | bit_if((regs.cr4 & CR4_SMAP) != 0, AUDIT_CR4_SMAP)
        | bit_if((regs.cr4 & CR4_UMIP) != 0, AUDIT_CR4_UMIP)
        | bit_if((regs.cr4 & CR4_PKE) != 0, AUDIT_CR4_PKE)
        | bit_if((regs.cr4 & CR4_CET) != 0, AUDIT_CR4_CET)
        | bit_if((regs.efer & EFER_NXE) != 0, AUDIT_EFER_NXE);
    let missing = expected & !enforced;
    let grade = if (missing & (AUDIT_CR0_WP | AUDIT_EFER_NXE)) != 0 { HardeningGrade::Insecure }
        else if missing != 0 { HardeningGrade::Degraded } else { HardeningGrade::Enforced };
    HardeningAudit { expected_bits: expected, enforced_bits: enforced, missing_bits: missing, grade }
}

pub const DMA_PERM_READ: u8 = 1 << 0; pub const DMA_PERM_WRITE: u8 = 1 << 1;
pub const DMA_PERM_VALID_MASK: u8 = DMA_PERM_READ | DMA_PERM_WRITE;

pub const fn pci_bdf(bus: u8, dev: u8, func: u8) -> u16 { ((bus as u16) << 8) | (((dev as u16) & 0x1F) << 3) | ((func as u16) & 0x07) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaMapping { pub domain_id: u16, pub pci_bdf: u16, pub phys_base: u64, pub size: u64, pub perms: u8 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IommuViolation {
    InvalidPerms { index: usize, perms: u8 },
    InvalidRange { index: usize },
    CrossDomainOverlap { first: usize, second: usize, bdf_a: u16, bdf_b: u16 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IommuDomainAudit { pub checked_mappings: usize, pub violation_count: usize, pub first_violation: Option<IommuViolation> }

impl IommuDomainAudit {
    pub const fn is_isolated(&self) -> bool { self.violation_count == 0 }

    /// Verify R/W permission masks, 4 KiB alignment/bounds, and zero DMA overlap across distinct PCI BDF domains.
    pub fn audit(mappings: &[DmaMapping]) -> Self {
        let (mut violations, mut first) = (0usize, None);
        let mut rec = |v| { if first.is_none() { first = Some(v); } violations += 1; };
        for (i, m) in mappings.iter().enumerate() {
            if m.perms == 0 || (m.perms & !DMA_PERM_VALID_MASK) != 0 { rec(IommuViolation::InvalidPerms { index: i, perms: m.perms }); }
            if m.size == 0 || ((m.phys_base | m.size) & 0xFFF) != 0 || m.phys_base.checked_add(m.size).is_none() { rec(IommuViolation::InvalidRange { index: i }); }
        }
        for i in 0..mappings.len() {
            let a = mappings[i];
            let Some(a_end) = a.phys_base.checked_add(a.size).filter(|_| a.size != 0) else { continue; };
            for j in (i + 1)..mappings.len() {
                let b = mappings[j];
                if a.domain_id == b.domain_id && a.pci_bdf == b.pci_bdf { continue; }
                let Some(b_end) = b.phys_base.checked_add(b.size).filter(|_| b.size != 0) else { continue; };
                if a.phys_base < b_end && b.phys_base < a_end { rec(IommuViolation::CrossDomainOverlap { first: i, second: j, bdf_a: a.pci_bdf, bdf_b: b.pci_bdf }); }
            }
        }
        Self { checked_mappings: mappings.len(), violation_count: violations, first_violation: first }
    }
}
