// SPDX-License-Identifier: GPL-3.0-only
//! Host unit tests for kernel CPU hardware security hardening & IOMMU domain audit (`cpu_hardening`).

#[path = "../kernel/src/cpu_hardening.rs"]
mod cpu_hardening;

use cpu_hardening::{
    audit_control_regs, pci_bdf, ControlRegState, CpuSecurityCaps, DmaMapping, HardeningGrade,
    IommuDomainAudit, IommuViolation, AUDIT_CR0_WP, AUDIT_CR4_CET, AUDIT_CR4_PKE, AUDIT_CR4_SMAP,
    AUDIT_CR4_SMEP, AUDIT_CR4_UMIP, AUDIT_EFER_NXE, CR0_WP, CR4_CET, CR4_PKE, CR4_SMAP, CR4_SMEP,
    CR4_UMIP, DMA_PERM_READ, DMA_PERM_WRITE, EFER_NXE,
};

const ALL_CAPS: CpuSecurityCaps = CpuSecurityCaps::from_cpuid(
    (1 << 7) | (1 << 20),
    (1 << 2) | (1 << 3) | (1 << 7),
    1 << 20,
    1 << 20,
    true,
);

const ALL_REGS: ControlRegState = ControlRegState {
    cr0: CR0_WP,
    cr4: CR4_SMEP | CR4_SMAP | CR4_UMIP | CR4_PKE | CR4_CET,
    efer: EFER_NXE,
};

#[test]
fn cpuid_decode_all_and_individual_bits() {
    assert!(CpuSecurityCaps::empty().is_empty());
    assert_eq!(CpuSecurityCaps::from_cpuid(0, 0, 0, 0, false), CpuSecurityCaps::empty());

    // Unrelated CPUID bits must not set any security capability.
    let noise_ebx = !((1u32 << 7) | (1u32 << 20));
    let noise_ecx = !((1u32 << 2) | (1u32 << 3) | (1u32 << 7));
    let noise_edx = !(1u32 << 20);
    let noise_ext = !(1u32 << 20);
    assert!(CpuSecurityCaps::from_cpuid(noise_ebx, noise_ecx, noise_edx, noise_ext, false).is_empty());

    // Individual capability decoding.
    assert_eq!(CpuSecurityCaps::from_cpuid(1 << 7, 0, 0, 0, false), CpuSecurityCaps::SMEP);
    assert_eq!(CpuSecurityCaps::from_cpuid(1 << 20, 0, 0, 0, false), CpuSecurityCaps::SMAP);
    assert_eq!(CpuSecurityCaps::from_cpuid(0, 1 << 2, 0, 0, false), CpuSecurityCaps::UMIP);
    assert_eq!(CpuSecurityCaps::from_cpuid(0, 1 << 3, 0, 0, false), CpuSecurityCaps::PKU);
    assert_eq!(CpuSecurityCaps::from_cpuid(0, 1 << 7, 0, 0, false), CpuSecurityCaps::CET_SHSTK);
    assert_eq!(CpuSecurityCaps::from_cpuid(0, 0, 1 << 20, 0, false), CpuSecurityCaps::CET_IBT);
    assert_eq!(CpuSecurityCaps::from_cpuid(0, 0, 0, 1 << 20, false), CpuSecurityCaps::NXE);
    assert_eq!(CpuSecurityCaps::from_cpuid(0, 0, 0, 0, true), CpuSecurityCaps::IOMMU_DMAR);

    // All capabilities combined.
    assert_eq!(ALL_CAPS.bits(), 0xFF);
    assert!(ALL_CAPS.contains(CpuSecurityCaps::SMEP.union(CpuSecurityCaps::IOMMU_DMAR)));
    assert_eq!(CpuSecurityCaps::from_bits_truncate(0xFFFF_FFFF), ALL_CAPS);
}

#[test]
fn audit_enforced_full_and_minimal_hardware() {
    let full = audit_control_regs(ALL_CAPS, ALL_REGS);
    assert_eq!(full.grade, HardeningGrade::Enforced);
    assert_eq!(full.missing_bits, 0);
    assert_eq!(
        full.expected_bits,
        AUDIT_CR0_WP
            | AUDIT_CR4_SMEP
            | AUDIT_CR4_SMAP
            | AUDIT_CR4_UMIP
            | AUDIT_CR4_PKE
            | AUDIT_CR4_CET
            | AUDIT_EFER_NXE
    );
    assert_eq!(full.enforced_bits, full.expected_bits);

    // Hardware reporting no optional features still requires CR0.WP.
    let minimal_ok = audit_control_regs(
        CpuSecurityCaps::empty(),
        ControlRegState { cr0: CR0_WP, cr4: 0, efer: 0 },
    );
    assert_eq!(minimal_ok.grade, HardeningGrade::Enforced);
    assert_eq!(minimal_ok.expected_bits, AUDIT_CR0_WP);
    assert_eq!(minimal_ok.missing_bits, 0);
}

#[test]
fn audit_degraded_when_defense_in_depth_bits_missing() {
    // Missing SMAP + PKE while WP and NXE are active -> Degraded.
    let regs = ControlRegState {
        cr0: CR0_WP,
        cr4: CR4_SMEP | CR4_UMIP | CR4_CET,
        efer: EFER_NXE,
    };
    let res = audit_control_regs(ALL_CAPS, regs);
    assert_eq!(res.grade, HardeningGrade::Degraded);
    assert_eq!(res.missing_bits, AUDIT_CR4_SMAP | AUDIT_CR4_PKE);

    // Either CET_SHSTK or CET_IBT alone requires CR4.CET.
    let ibt_only = CpuSecurityCaps::CET_IBT.union(CpuSecurityCaps::NXE);
    let cet_missing = audit_control_regs(ibt_only, ControlRegState { cr0: CR0_WP, cr4: 0, efer: EFER_NXE });
    assert_eq!(cet_missing.grade, HardeningGrade::Degraded);
    assert_eq!(cet_missing.missing_bits, AUDIT_CR4_CET);

    let shstk_only = CpuSecurityCaps::CET_SHSTK.union(CpuSecurityCaps::NXE);
    let cet_ok = audit_control_regs(shstk_only, ControlRegState { cr0: CR0_WP, cr4: CR4_CET, efer: EFER_NXE });
    assert_eq!(cet_ok.grade, HardeningGrade::Enforced);
    assert_eq!(cet_ok.missing_bits, 0);
}

#[test]
fn audit_insecure_when_wp_or_nxe_missing() {
    // Missing CR0.WP is Insecure even if every CR4/EFER bit is enabled.
    let no_wp = audit_control_regs(ALL_CAPS, ControlRegState { cr0: 0, ..ALL_REGS });
    assert_eq!(no_wp.grade, HardeningGrade::Insecure);
    assert_eq!(no_wp.missing_bits, AUDIT_CR0_WP);

    // Missing EFER.NXE when hardware supports NXE is Insecure.
    let no_nxe = audit_control_regs(ALL_CAPS, ControlRegState { efer: 0, ..ALL_REGS });
    assert_eq!(no_nxe.grade, HardeningGrade::Insecure);
    assert_eq!(no_nxe.missing_bits, AUDIT_EFER_NXE);

    // Missing both WP and NXE reports both bits in missing_bits.
    let both = audit_control_regs(ALL_CAPS, ControlRegState::default());
    assert_eq!(both.grade, HardeningGrade::Insecure);
    assert_ne!(both.missing_bits & AUDIT_CR0_WP, 0);
    assert_ne!(both.missing_bits & AUDIT_EFER_NXE, 0);
}

#[test]
fn iommu_isolated_domains_and_adjacent_ranges() {
    let nvme_bdf = pci_bdf(0x01, 0x00, 0);
    let nic_bdf = pci_bdf(0x02, 0x03, 1);
    assert_eq!(nvme_bdf, 0x0100);
    assert_eq!(nic_bdf, (0x02 << 8) | (0x03 << 3) | 1);

    let mappings = [
        DmaMapping { domain_id: 1, pci_bdf: nvme_bdf, phys_base: 0x0010_0000, size: 0x10_0000, perms: DMA_PERM_READ | DMA_PERM_WRITE },
        DmaMapping { domain_id: 1, pci_bdf: nvme_bdf, phys_base: 0x0020_0000, size: 0x01_0000, perms: DMA_PERM_READ },
        // Adjacent to domain 1's end (0x0021_0000) — must not be flagged as overlapping.
        DmaMapping { domain_id: 2, pci_bdf: nic_bdf, phys_base: 0x0021_0000, size: 0x08_0000, perms: DMA_PERM_WRITE },
    ];
    let audit = IommuDomainAudit::audit(&mappings);
    assert!(audit.is_isolated());
    assert_eq!(audit.checked_mappings, 3);
    assert_eq!(audit.violation_count, 0);
    assert_eq!(audit.first_violation, None);
}

#[test]
fn iommu_detects_cross_domain_overlap() {
    let gpu_bdf = pci_bdf(0x03, 0x00, 0);
    let usb_bdf = pci_bdf(0x00, 0x14, 0);

    let overlapping = [
        DmaMapping { domain_id: 10, pci_bdf: gpu_bdf, phys_base: 0x1000_0000, size: 0x0020_0000, perms: DMA_PERM_READ | DMA_PERM_WRITE },
        DmaMapping { domain_id: 11, pci_bdf: usb_bdf, phys_base: 0x101F_F000, size: 0x0001_0000, perms: DMA_PERM_READ },
    ];
    let audit = IommuDomainAudit::audit(&overlapping);
    assert!(!audit.is_isolated());
    assert_eq!(audit.violation_count, 1);
    assert_eq!(
        audit.first_violation,
        Some(IommuViolation::CrossDomainOverlap { first: 0, second: 1, bdf_a: gpu_bdf, bdf_b: usb_bdf })
    );

    // Distinct PCI BDFs sharing the same domain_id with overlapping DMA still violate device isolation.
    let shared_dom = [
        DmaMapping { domain_id: 5, pci_bdf: gpu_bdf, phys_base: 0x2000_0000, size: 0x4000, perms: DMA_PERM_READ },
        DmaMapping { domain_id: 5, pci_bdf: usb_bdf, phys_base: 0x2000_2000, size: 0x4000, perms: DMA_PERM_WRITE },
    ];
    let audit2 = IommuDomainAudit::audit(&shared_dom);
    assert!(!audit2.is_isolated());
    assert_eq!(
        audit2.first_violation,
        Some(IommuViolation::CrossDomainOverlap { first: 0, second: 1, bdf_a: gpu_bdf, bdf_b: usb_bdf })
    );
}

#[test]
fn iommu_rejects_invalid_perms_and_bad_ranges() {
    let bdf = pci_bdf(0x00, 0x02, 0);

    // Zero permission mask rejected.
    let zero_perm = [DmaMapping { domain_id: 1, pci_bdf: bdf, phys_base: 0x1000, size: 0x1000, perms: 0 }];
    let r1 = IommuDomainAudit::audit(&zero_perm);
    assert!(!r1.is_isolated());
    assert_eq!(r1.first_violation, Some(IommuViolation::InvalidPerms { index: 0, perms: 0 }));

    // Reserved/unknown permission bit rejected.
    let bad_perm = [DmaMapping { domain_id: 1, pci_bdf: bdf, phys_base: 0x1000, size: 0x1000, perms: 0x04 | DMA_PERM_READ }];
    let r2 = IommuDomainAudit::audit(&bad_perm);
    assert!(!r2.is_isolated());
    assert_eq!(r2.first_violation, Some(IommuViolation::InvalidPerms { index: 0, perms: 0x05 }));

    // Unaligned base, zero size, and address overflow all rejected as InvalidRange.
    let bad_ranges = [
        DmaMapping { domain_id: 1, pci_bdf: bdf, phys_base: 0x1004, size: 0x1000, perms: DMA_PERM_READ },
        DmaMapping { domain_id: 2, pci_bdf: pci_bdf(0, 3, 0), phys_base: 0x4000, size: 0, perms: DMA_PERM_READ },
        DmaMapping { domain_id: 3, pci_bdf: pci_bdf(0, 4, 0), phys_base: u64::MAX - 0xFFF, size: 0x2000, perms: DMA_PERM_WRITE },
    ];
    let r3 = IommuDomainAudit::audit(&bad_ranges);
    assert!(!r3.is_isolated());
    assert_eq!(r3.violation_count, 3);
    assert_eq!(r3.first_violation, Some(IommuViolation::InvalidRange { index: 0 }));
}
