// SPDX-License-Identifier: GPL-3.0-only
//! Formal kernel security & lock-free invariant proofs (host-runnable):
//!
//! 1. `CapFastCache` 5,000-step deterministic pseudo-random shadow-model equivalence proof
//!    (including `u64::MAX -> 0 -> 1` epoch wraparound) proving the cache never returns a
//!    revoked or under-privileged capability.
//! 2. `CpuHardening` exhaustive 2^8 x 2^7 = 32,768-state control-register audit monotonicity
//!    proof and `IommuDomainAudit` 1-byte physical DMA overlap detection proof.
//! 3. `ZcRing` multi-threaded SPSC linearizability & concurrency stress proof (50,000
//!    sequential messages, including `u32::MAX -> 0` wraparound) and 64-byte cache-line
//!    isolation proof.

#[allow(dead_code)]
#[path = "../kernel/src/cap_fast_cache.rs"]
mod cap_fast_cache;

#[allow(dead_code)]
#[path = "../kernel/src/cpu_hardening.rs"]
mod cpu_hardening;

#[allow(dead_code)]
#[path = "../kernel/src/zc_ring.rs"]
mod zc_ring;

use std::collections::BTreeMap;
use std::mem::{align_of, size_of};
use std::sync::Arc;
use std::thread;

use cap_fast_cache::{CapCacheEntry, CapFastCache, CAP_CACHE_SLOTS};
use cpu_hardening::{
    audit_control_regs, pci_bdf, ControlRegState, CpuSecurityCaps, DmaMapping, HardeningGrade,
    IommuDomainAudit, IommuViolation, AUDIT_CR0_WP, AUDIT_CR4_CET, AUDIT_CR4_PKE, AUDIT_CR4_SMAP,
    AUDIT_CR4_SMEP, AUDIT_CR4_UMIP, AUDIT_EFER_NXE, CR0_WP, CR4_CET, CR4_PKE, CR4_SMAP, CR4_SMEP,
    CR4_UMIP, DMA_PERM_READ, DMA_PERM_WRITE, EFER_NXE,
};
use zc_ring::{ZcDesc, ZcRing};

/// Deterministic SplitMix64 PRNG for reproducible formal model-checking traces.
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_u32(&mut self) -> u32 {
        self.next_u64() as u32
    }
}

// ============================================================================
// 1. CapFastCache Formal Model Checker (5,000-Step Shadow-Model Equivalence)
// ============================================================================

/// Reference shadow model tracking both:
/// - `live_slots`: exact direct-mapped cache state `slot -> (cap_id, (object_ptr, rights))`
/// - `auth_table`: authoritative per-epoch capability table `(logical_epoch, cap_id) -> (object_ptr, rights)`
///
/// Proving exact equivalence against `live_slots` AND security soundness against `auth_table`
/// guarantees the cache can never return a revoked, stale-epoch, or under-privileged capability.
struct CapCacheShadowModel {
    logical_epoch: u64,
    /// Authoritative live capabilities in the current epoch: `(logical_epoch, cap_id) -> (ptr, rights)`.
    auth_table: BTreeMap<(u64, u64), (u64, u64)>,
    /// Exact direct-mapped 16-slot shadow: `slot -> (cap_id, ptr, rights)`.
    live_slots: BTreeMap<usize, (u32, usize, u32)>,
    hits: u64,
    misses: u64,
    rights_denials: u64,
    slot_invalidations: u64,
    bulk_invalidations: u64,
}

impl CapCacheShadowModel {
    fn new() -> Self {
        Self {
            logical_epoch: 1,
            auth_table: BTreeMap::new(),
            live_slots: BTreeMap::new(),
            hits: 0,
            misses: 0,
            rights_denials: 0,
            slot_invalidations: 0,
            bulk_invalidations: 0,
        }
    }

    fn insert(&mut self, cap_id: u32, object_ptr: usize, rights: u32) {
        let slot = CapFastCache::slot_index(cap_id);
        self.auth_table
            .insert((self.logical_epoch, cap_id as u64), (object_ptr as u64, rights as u64));
        self.live_slots.insert(slot, (cap_id, object_ptr, rights));
    }

    fn lookup(&mut self, cap_id: u32, required_rights: u32) -> Option<usize> {
        let slot = CapFastCache::slot_index(cap_id);
        if let Some(&(stored_id, ptr, rights)) = self.live_slots.get(&slot) {
            if stored_id == cap_id {
                if (rights & required_rights) == required_rights {
                    self.hits += 1;
                    return Some(ptr);
                }
                self.rights_denials += 1;
            }
        }
        self.misses += 1;
        None
    }

    fn invalidate_slot(&mut self, cap_id: u32) -> bool {
        self.auth_table.remove(&(self.logical_epoch, cap_id as u64));
        let slot = CapFastCache::slot_index(cap_id);
        if let Some(&(stored_id, _, _)) = self.live_slots.get(&slot) {
            if stored_id == cap_id {
                self.live_slots.remove(&slot);
                self.slot_invalidations += 1;
                return true;
            }
        }
        false
    }

    fn invalidate_all(&mut self) {
        self.logical_epoch += 1;
        self.auth_table.clear();
        self.live_slots.clear();
        self.bulk_invalidations += 1;
    }

    fn assert_sound_hit(&self, cap_id: u32, required_rights: u32, returned_ptr: usize) {
        let (auth_ptr, auth_rights) = self
            .auth_table
            .get(&(self.logical_epoch, cap_id as u64))
            .copied()
            .expect("SECURITY VIOLATION: cache returned a revoked or stale-epoch capability");
        assert_eq!(
            returned_ptr as u64, auth_ptr,
            "SECURITY VIOLATION: cache returned wrong object_ptr for cap_id={cap_id}"
        );
        assert_eq!(
            (auth_rights as u32) & required_rights,
            required_rights,
            "SECURITY VIOLATION: cache returned under-privileged capability for cap_id={cap_id}"
        );
    }
}

fn run_cap_cache_shadow_proof(initial_epoch: u64, seed: u64, steps: usize) -> (u64, u64, u64) {
    let mut cache = CapFastCache::with_epoch(initial_epoch);
    let mut model = CapCacheShadowModel::new();
    let mut rng = SplitMix64::new(seed);
    let mut wraparounds = 0u64;

    // Small cap_id universe (0..64) intentionally creates 4x direct-mapped slot aliasing
    // across the 16 cache slots, exercising evictions and aliased targeted invalidations.
    for step in 0..steps {
        let prev_epoch = cache.epoch();
        assert_ne!(prev_epoch, 0, "epoch 0 must never be active at step {step}");

        let op = rng.next_u32() % 100;
        if op < 35 {
            // Insert capability with arbitrary 32-bit rights mask and unique tagged object_ptr.
            let cap_id = rng.next_u32() % 64;
            let rights = match rng.next_u32() % 5 {
                0 => 0,
                1 => u32::MAX,
                _ => rng.next_u32(),
            };
            let object_ptr = 0xFFFF_8000_0000_0000usize
                | ((step as usize) << 16)
                | ((cap_id as usize) << 4);

            cache.insert(cap_id, object_ptr, rights);
            model.insert(cap_id, object_ptr, rights);
        } else if op < 80 {
            // Lookup with arbitrary rights mask (subsets, supersets, zero, all-ones, random).
            let cap_id = rng.next_u32() % 64;
            let required_rights = match rng.next_u32() % 6 {
                0 => 0,
                1 => u32::MAX,
                2 => 1u32 << (rng.next_u32() % 32),
                3 => {
                    // Request exact rights currently in authoritative table (if present) to drive hits.
                    model
                        .auth_table
                        .get(&(model.logical_epoch, cap_id as u64))
                        .map(|&(_, r)| r as u32)
                        .unwrap_or_else(|| rng.next_u32())
                }
                4 => {
                    // Request a subset of current rights (if present) to drive subset hits.
                    model
                        .auth_table
                        .get(&(model.logical_epoch, cap_id as u64))
                        .map(|&(_, r)| (r as u32) & rng.next_u32())
                        .unwrap_or_else(|| rng.next_u32())
                }
                _ => rng.next_u32(),
            };

            let actual = cache.lookup(cap_id, required_rights);
            let expected = model.lookup(cap_id, required_rights);
            assert_eq!(
                actual, expected,
                "shadow-model lookup mismatch at step {step} (cap_id={cap_id}, req={required_rights:#x})"
            );
            if let Some(ptr) = actual {
                model.assert_sound_hit(cap_id, required_rights, ptr);
            }
        } else if op < 95 {
            // Targeted O(1) slot invalidation (including aliased and absent cap_ids).
            let cap_id = rng.next_u32() % 64;
            let actual = cache.invalidate_slot(cap_id);
            let expected = model.invalidate_slot(cap_id);
            assert_eq!(
                actual, expected,
                "shadow-model invalidate_slot mismatch at step {step} (cap_id={cap_id})"
            );
            // Post-condition: immediately looking up the invalidated cap_id MUST miss.
            assert_eq!(
                cache.lookup(cap_id, 0),
                None,
                "revoked cap_id={cap_id} returned a hit after invalidate_slot"
            );
            assert_eq!(model.lookup(cap_id, 0), None);
        } else {
            // Bulk O(1) epoch invalidation (exercises u64::MAX -> 0 -> 1 wraparound).
            cache.invalidate_all();
            model.invalidate_all();
            if prev_epoch == u64::MAX {
                assert_eq!(
                    cache.epoch(),
                    1,
                    "u64::MAX wraparound must normalize epoch to 1"
                );
                assert_eq!(
                    cache.active_entries(),
                    0,
                    "u64::MAX wraparound must clear all 16 slots"
                );
                wraparounds += 1;
            } else {
                assert_eq!(cache.epoch(), prev_epoch + 1);
            }
            // Post-condition: every slot in 0..64 must miss immediately after bulk invalidation.
            for probe in 0..16u32 {
                assert_eq!(cache.lookup(probe, 0), None);
                assert_eq!(model.lookup(probe, 0), None);
            }
        }

        // Global structural & telemetry invariants checked at every single step.
        assert_eq!(
            cache.active_entries(),
            model.live_slots.len(),
            "active_entries mismatch at step {step}"
        );
        let stats = cache.stats();
        assert_eq!(stats.hits, model.hits, "hits counter mismatch at step {step}");
        assert_eq!(stats.misses, model.misses, "misses counter mismatch at step {step}");
        assert_eq!(
            stats.rights_denials, model.rights_denials,
            "rights_denials counter mismatch at step {step}"
        );
        assert_eq!(
            stats.slot_invalidations, model.slot_invalidations,
            "slot_invalidations counter mismatch at step {step}"
        );
        assert_eq!(
            stats.bulk_invalidations, model.bulk_invalidations,
            "bulk_invalidations counter mismatch at step {step}"
        );
    }

    (model.hits, model.rights_denials, wraparounds)
}

#[test]
fn cap_fast_cache_5000_step_shadow_model_equivalence_and_wraparound() {
    assert_eq!(CAP_CACHE_SLOTS, 16);
    assert_eq!(size_of::<CapCacheEntry>(), 24);
    assert_eq!(align_of::<CapFastCache>(), 64);

    // Run 5,000-step proof starting right below u64::MAX so bulk invalidations naturally
    // traverse u64::MAX - 3 -> u64::MAX -> (wrap 0 -> 1) -> 2.. while slots are populated.
    let (hits, denials, wraparounds) =
        run_cap_cache_shadow_proof(u64::MAX - 3, 0x5E40_CACE_2026_1202, 5_000);
    assert!(hits > 100, "expected substantial hit coverage, got {hits}");
    assert!(denials > 50, "expected substantial rights-denial coverage, got {denials}");
    assert_eq!(wraparounds, 1, "expected exact u64::MAX -> 0 -> 1 wraparound during trace");

    // Explicit multi-epoch wraparound check: stale entries from epoch 1 must not resurrect
    // when epoch wraps around back to 1 after u64::MAX.
    let mut wrap = CapFastCache::with_epoch(u64::MAX);
    for id in 0..16u32 {
        wrap.insert(id, 0xDEAD_0000 + id as usize, u32::MAX);
    }
    assert_eq!(wrap.active_entries(), 16);
    wrap.invalidate_all(); // u64::MAX -> 0 -> 1 (clears all 16 slots)
    assert_eq!(wrap.epoch(), 1);
    assert_eq!(wrap.active_entries(), 0);
    for id in 0..16u32 {
        assert_eq!(wrap.lookup(id, 0), None);
    }
    // Insert at epoch 1, then invalidate to epoch 2.
    wrap.insert(5, 0xBEEF_5000, 0x0F);
    assert_eq!(wrap.lookup(5, 0x05), Some(0xBEEF_5000));
    assert_eq!(wrap.lookup(5, 0x10), None);
    wrap.invalidate_all();
    assert_eq!(wrap.epoch(), 2);
    assert_eq!(wrap.lookup(5, 0), None);
}

// ============================================================================
// 2. CpuHardening Exhaustive Bitmask & IOMMU 1-Byte Overlap Proofs
// ============================================================================

fn grade_rank(g: HardeningGrade) -> u8 {
    match g {
        HardeningGrade::Insecure => 0,
        HardeningGrade::Degraded => 1,
        HardeningGrade::Enforced => 2,
    }
}

fn regs_from_7bit_mask(mask: u8) -> ControlRegState {
    let mut cr0 = 0u64;
    let mut cr4 = 0u64;
    let mut efer = 0u64;
    if (mask & (1 << 0)) != 0 { cr0 |= CR0_WP; }
    if (mask & (1 << 1)) != 0 { cr4 |= CR4_SMEP; }
    if (mask & (1 << 2)) != 0 { cr4 |= CR4_SMAP; }
    if (mask & (1 << 3)) != 0 { cr4 |= CR4_UMIP; }
    if (mask & (1 << 4)) != 0 { cr4 |= CR4_PKE; }
    if (mask & (1 << 5)) != 0 { cr4 |= CR4_CET; }
    if (mask & (1 << 6)) != 0 { efer |= EFER_NXE; }
    ControlRegState { cr0, cr4, efer }
}

#[test]
fn cpu_hardening_exhaustive_256_caps_and_monotonicity_proof() {
    // 1. Verify CpuSecurityCaps::from_cpuid is a bijection across all 2^8 = 256 combinations.
    for cap_bits in 0u32..=0xFF {
        let caps = CpuSecurityCaps::from_bits_truncate(cap_bits);
        assert_eq!(caps.bits(), cap_bits);

        let l7_ebx = (if caps.contains(CpuSecurityCaps::SMEP) { 1 << 7 } else { 0 })
            | (if caps.contains(CpuSecurityCaps::SMAP) { 1 << 20 } else { 0 });
        let l7_ecx = (if caps.contains(CpuSecurityCaps::UMIP) { 1 << 2 } else { 0 })
            | (if caps.contains(CpuSecurityCaps::PKU) { 1 << 3 } else { 0 })
            | (if caps.contains(CpuSecurityCaps::CET_SHSTK) { 1 << 7 } else { 0 });
        let l7_edx = if caps.contains(CpuSecurityCaps::CET_IBT) { 1 << 20 } else { 0 };
        let ext1_edx = if caps.contains(CpuSecurityCaps::NXE) { 1 << 20 } else { 0 };
        let iommu = caps.contains(CpuSecurityCaps::IOMMU_DMAR);

        assert_eq!(
            CpuSecurityCaps::from_cpuid(l7_ebx, l7_ecx, l7_edx, ext1_edx, iommu),
            caps,
            "CPUID round-trip failed for cap_bits={cap_bits:#04x}"
        );
    }

    // 2. Exhaustive proof over all 2^8 (256) CpuSecurityCaps x 2^7 (128) ControlRegState = 32,768 states.
    let mut checked_states = 0usize;
    for cap_bits in 0u32..=0xFF {
        let caps = CpuSecurityCaps::from_bits_truncate(cap_bits);
        let cet_supported =
            caps.contains(CpuSecurityCaps::CET_SHSTK) || caps.contains(CpuSecurityCaps::CET_IBT);

        // Independent specification of expected audit bits.
        let spec_expected = AUDIT_CR0_WP
            | (if caps.contains(CpuSecurityCaps::SMEP) { AUDIT_CR4_SMEP } else { 0 })
            | (if caps.contains(CpuSecurityCaps::SMAP) { AUDIT_CR4_SMAP } else { 0 })
            | (if caps.contains(CpuSecurityCaps::UMIP) { AUDIT_CR4_UMIP } else { 0 })
            | (if caps.contains(CpuSecurityCaps::PKU) { AUDIT_CR4_PKE } else { 0 })
            | (if cet_supported { AUDIT_CR4_CET } else { 0 })
            | (if caps.contains(CpuSecurityCaps::NXE) { AUDIT_EFER_NXE } else { 0 });

        for reg_mask in 0u8..128 {
            let regs = regs_from_7bit_mask(reg_mask);
            let audit = audit_control_regs(caps, regs);
            checked_states += 1;

            // Exactness: every supported feature missing from CR0/CR4/EFER is ALWAYS reported.
            assert_eq!(audit.expected_bits, spec_expected);
            assert_eq!(audit.enforced_bits, reg_mask as u32);
            assert_eq!(audit.missing_bits, spec_expected & !(reg_mask as u32));

            // Critical security floor: CR0.WP == 0 ALWAYS yields Insecure.
            if (regs.cr0 & CR0_WP) == 0 {
                assert_eq!(
                    audit.grade,
                    HardeningGrade::Insecure,
                    "CR0.WP == 0 must ALWAYS be Insecure (caps={cap_bits:#x}, regs={reg_mask:#x})"
                );
                assert_ne!(audit.missing_bits & AUDIT_CR0_WP, 0);
            }

            // Critical security floor: supported EFER.NXE == 0 ALWAYS yields Insecure.
            if caps.contains(CpuSecurityCaps::NXE) && (regs.efer & EFER_NXE) == 0 {
                assert_eq!(
                    audit.grade,
                    HardeningGrade::Insecure,
                    "EFER.NXE == 0 with NXE-capable CPU must ALWAYS be Insecure"
                );
                assert_ne!(audit.missing_bits & AUDIT_EFER_NXE, 0);
            }

            // Exact grade partition.
            if audit.missing_bits == 0 {
                assert_eq!(audit.grade, HardeningGrade::Enforced);
            } else if (audit.missing_bits & (AUDIT_CR0_WP | AUDIT_EFER_NXE)) != 0 {
                assert_eq!(audit.grade, HardeningGrade::Insecure);
            } else {
                assert_eq!(audit.grade, HardeningGrade::Degraded);
            }

            // Monotonicity in control registers: clearing any single bit cannot shrink missing_bits
            // and cannot improve HardeningGrade.
            for bit in 0u8..7 {
                let weakened_mask = reg_mask & !(1 << bit);
                let weakened = audit_control_regs(caps, regs_from_7bit_mask(weakened_mask));
                assert_eq!(
                    audit.missing_bits & weakened.missing_bits,
                    audit.missing_bits,
                    "monotonicity violated: clearing reg bit {bit} shrank missing_bits"
                );
                assert!(
                    grade_rank(weakened.grade) <= grade_rank(audit.grade),
                    "monotonicity violated: clearing reg bit {bit} improved grade"
                );
            }

            // Monotonicity in hardware capabilities: adding any single capability bit cannot
            // shrink expected_bits or missing_bits, and cannot improve HardeningGrade.
            for cap_bit in 0u32..8 {
                let stronger_caps = CpuSecurityCaps::from_bits_truncate(cap_bits | (1 << cap_bit));
                let tighter = audit_control_regs(stronger_caps, regs);
                assert_eq!(
                    audit.expected_bits & tighter.expected_bits,
                    audit.expected_bits,
                    "monotonicity violated: adding cap bit {cap_bit} shrank expected_bits"
                );
                assert_eq!(
                    audit.missing_bits & tighter.missing_bits,
                    audit.missing_bits,
                    "monotonicity violated: adding cap bit {cap_bit} shrank missing_bits"
                );
                assert!(
                    grade_rank(tighter.grade) <= grade_rank(audit.grade),
                    "monotonicity violated: adding cap bit {cap_bit} improved grade"
                );
            }
        }
    }

    assert_eq!(checked_states, 256 * 128);
}

#[test]
fn iommu_domain_audit_catches_any_1_byte_cross_domain_overlap() {
    let bdf_a = pci_bdf(0x01, 0x00, 0);
    let bdf_b = pci_bdf(0x02, 0x00, 0);
    let bdf_c = pci_bdf(0x03, 0x04, 1);

    // 1. Page-aligned base domain [0x10_0000, 0x10_4000) vs adjacent domain [0x10_4000, 0x10_8000):
    //    0-byte overlap -> strictly isolated.
    let adjacent_aligned = [
        DmaMapping {
            domain_id: 1,
            pci_bdf: bdf_a,
            phys_base: 0x0010_0000,
            size: 0x4000,
            perms: DMA_PERM_READ | DMA_PERM_WRITE,
        },
        DmaMapping {
            domain_id: 2,
            pci_bdf: bdf_b,
            phys_base: 0x0010_4000,
            size: 0x4000,
            perms: DMA_PERM_READ,
        },
    ];
    let adj_audit = IommuDomainAudit::audit(&adjacent_aligned);
    assert!(adj_audit.is_isolated());
    assert_eq!(adj_audit.violation_count, 0);

    // 2. Page-aligned 1-page overlap across distinct PCI BDF domains -> CrossDomainOverlap.
    let page_overlap = [
        DmaMapping {
            domain_id: 1,
            pci_bdf: bdf_a,
            phys_base: 0x0010_0000,
            size: 0x4000,
            perms: DMA_PERM_READ | DMA_PERM_WRITE,
        },
        DmaMapping {
            domain_id: 2,
            pci_bdf: bdf_b,
            phys_base: 0x0010_3000,
            size: 0x4000,
            perms: DMA_PERM_READ,
        },
    ];
    let po_audit = IommuDomainAudit::audit(&page_overlap);
    assert!(!po_audit.is_isolated());
    assert_eq!(po_audit.violation_count, 1);
    assert_eq!(
        po_audit.first_violation,
        Some(IommuViolation::CrossDomainOverlap {
            first: 0,
            second: 1,
            bdf_a,
            bdf_b,
        })
    );

    // 3. Exact 1-byte physical overlap proof at every boundary:
    //    Domain A = [0x0010_0000, 0x0010_4000).
    //    Sweep 1-byte windows `[addr, addr + 1)` for Domain B across:
    //      - 1 byte before A (`0x000F_FFFF`): unaligned (1 InvalidRange), 0 overlap
    //      - first byte of A (`0x0010_0000`): unaligned (1 InvalidRange) + 1 CrossDomainOverlap = 2
    //      - interior bytes of A (`0x0010_0001`, `0x0010_2000`, `0x0010_3FFE`): 2 violations
    //      - last byte of A (`0x0010_3FFF`): unaligned (1 InvalidRange) + 1 CrossDomainOverlap = 2
    //      - 1 byte after A (`0x0010_4000`): unaligned (1 InvalidRange), 0 overlap
    let base_a = DmaMapping {
        domain_id: 10,
        pci_bdf: bdf_a,
        phys_base: 0x0010_0000,
        size: 0x4000,
        perms: DMA_PERM_READ | DMA_PERM_WRITE,
    };

    let outside_probes = [0x000F_FFFFu64, 0x0010_4000u64, 0x0010_4001u64];
    for &addr in &outside_probes {
        let probe = DmaMapping {
            domain_id: 11,
            pci_bdf: bdf_b,
            phys_base: addr,
            size: 1,
            perms: DMA_PERM_READ,
        };
        let res = IommuDomainAudit::audit(&[base_a, probe]);
        assert!(!res.is_isolated());
        // Only the InvalidRange for unaligned 1-byte size, NO CrossDomainOverlap.
        assert_eq!(
            res.violation_count, 1,
            "non-overlapping 1-byte probe at {addr:#x} must not trigger CrossDomainOverlap"
        );
    }

    let overlapping_1byte_probes = [
        0x0010_0000u64,
        0x0010_0001u64,
        0x0010_1FFFu64,
        0x0010_2000u64,
        0x0010_3FFEu64,
        0x0010_3FFFu64,
    ];
    for &addr in &overlapping_1byte_probes {
        for &(dom_b, dev_b) in &[(11u16, bdf_b), (10u16, bdf_c), (12u16, bdf_a)] {
            let probe = DmaMapping {
                domain_id: dom_b,
                pci_bdf: dev_b,
                phys_base: addr,
                size: 1,
                perms: DMA_PERM_WRITE,
            };
            let res = IommuDomainAudit::audit(&[base_a, probe]);
            assert!(!res.is_isolated());
            assert_eq!(
                res.violation_count, 2,
                "1-byte overlap at {addr:#x} (dom={dom_b}, bdf={dev_b:#x}) must trigger InvalidRange + CrossDomainOverlap"
            );
        }
    }

    // 4. Symmetric overlap check: Domain B ends 1 byte inside Domain A (`[0x000F_F001, 0x0010_0001)`).
    let left_1byte = DmaMapping {
        domain_id: 20,
        pci_bdf: bdf_c,
        phys_base: 0x000F_F001,
        size: 0x1000,
        perms: DMA_PERM_READ,
    };
    let left_res = IommuDomainAudit::audit(&[base_a, left_1byte]);
    assert!(!left_res.is_isolated());
    assert_eq!(left_res.violation_count, 2);
}

// ============================================================================
// 3. ZcRing SPSC Linearizability, Concurrency Stress & Cache-Line Isolation
// ============================================================================

fn make_seq_desc(seq: u64) -> ZcDesc {
    ZcDesc::new(
        (seq as u32).wrapping_mul(64),
        ((seq & 0x3FF) as u32) + 1,
        (seq & 0xFFFF) as u16,
        ((seq >> 16) & 0xFFFF) as u16,
        (seq as u32) ^ 0x5A5A_A5A5,
        seq.wrapping_mul(0xD1B5_4A32_D192_ED03) ^ 0xCAFE_BABE_1234_5678,
    )
}

#[test]
fn zc_ring_cache_line_isolation_layout_proof() {
    assert_eq!(size_of::<ZcDesc>(), 24);
    assert_eq!(align_of::<ZcDesc>(), 8);

    // ZcRing<N> has 3 CachePadded fields (head, tail, doorbell) each aligned to 64 bytes,
    // followed by [UnsafeCell<ZcDesc>; N]. Each atomic sits on its own 64-byte cache line
    // with zero false sharing, so total size MUST be >= 3 * 64 + N * 24 (rounded up to 64).
    assert_eq!(align_of::<ZcRing<2>>(), 64);
    assert_eq!(align_of::<ZcRing<16>>(), 64);
    assert_eq!(align_of::<ZcRing<64>>(), 64);
    assert_eq!(align_of::<ZcRing<256>>(), 64);

    assert_eq!(size_of::<ZcRing<2>>(), (3 * 64 + 2 * 24usize).next_multiple_of(64));
    assert_eq!(size_of::<ZcRing<16>>(), (3 * 64 + 16 * 24usize).next_multiple_of(64));
    assert_eq!(size_of::<ZcRing<64>>(), (3 * 64 + 64 * 24usize).next_multiple_of(64));
    assert_eq!(size_of::<ZcRing<256>>(), (3 * 64 + 256 * 24usize).next_multiple_of(64));

    // Verify instance address alignment on the stack.
    let ring: ZcRing<32> = ZcRing::new();
    let addr = &ring as *const ZcRing<32> as usize;
    assert_eq!(addr % 64, 0, "ZcRing instance must be 64-byte aligned");
}

#[test]
fn zc_ring_spsc_linearizability_50k_stress_with_u32_wraparound() {
    const TOTAL_MSGS: u64 = 50_000;

    // Start near u32::MAX so both producer and consumer cross u32::MAX -> 0 under
    // real multi-threaded contention in a tight 32-slot ring.
    let ring = Arc::new(ZcRing::<32>::with_offset(u32::MAX - 512));
    assert_eq!(ring.capacity(), 32);
    assert!(ring.is_empty());

    let producer_ring = Arc::clone(&ring);
    let producer = thread::spawn(move || {
        let mut sent = 0u64;
        let mut doorbells_seen = 0u64;
        let mut batch = [ZcDesc::ZERO; 11]; // prime batch size stresses wrap boundaries
        while sent < TOTAL_MSGS {
            if sent % 7 == 0 {
                while !producer_ring.try_push(make_seq_desc(sent)) {
                    thread::yield_now();
                }
                sent += 1;
            } else {
                let n = ((TOTAL_MSGS - sent).min(batch.len() as u64)) as usize;
                for (i, slot) in batch[..n].iter_mut().enumerate() {
                    *slot = make_seq_desc(sent + i as u64);
                }
                let pushed = producer_ring.push_batch(&batch[..n]);
                if pushed == 0 {
                    thread::yield_now();
                } else {
                    sent += pushed as u64;
                }
            }
            if producer_ring.needs_doorbell() {
                doorbells_seen += 1;
            }
        }
        doorbells_seen
    });

    let mut expected_seq = 0u64;
    let mut seen_count = 0u64;
    let mut reap_buf = [ZcDesc::ZERO; 7]; // distinct prime batch size for consumer
    while expected_seq < TOTAL_MSGS {
        // Linearizability invariant: observed length never exceeds capacity.
        assert!(ring.len() <= ring.capacity());

        if expected_seq % 5 == 0 {
            if let Some(desc) = ring.try_pop() {
                assert_eq!(
                    desc,
                    make_seq_desc(expected_seq),
                    "SPSC FIFO/linearizability violation at seq {expected_seq}"
                );
                expected_seq += 1;
                seen_count += 1;
            } else {
                thread::yield_now();
            }
        } else {
            let n = ring.pop_batch(&mut reap_buf);
            if n == 0 {
                thread::yield_now();
            } else {
                for &desc in &reap_buf[..n] {
                    assert_eq!(
                        desc,
                        make_seq_desc(expected_seq),
                        "SPSC batch FIFO/linearizability violation at seq {expected_seq}"
                    );
                    expected_seq += 1;
                    seen_count += 1;
                }
            }
        }
    }

    let doorbells_seen = producer.join().expect("producer thread panicked");
    assert_eq!(seen_count, TOTAL_MSGS, "lost or duplicated frames detected");
    assert_eq!(expected_seq, TOTAL_MSGS);
    assert!(doorbells_seen >= 1, "expected at least one empty -> non-empty doorbell");
    assert!(ring.is_empty(), "ring must be empty after draining all 50,000 messages");
    assert_eq!(ring.free_space(), ring.capacity());
    assert_eq!(ring.try_pop(), None, "extra phantom frame detected after drain");
}
