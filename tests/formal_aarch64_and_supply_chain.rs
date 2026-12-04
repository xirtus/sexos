// SPDX-License-Identifier: GPL-3.0-only
//! Wave 37–38 AArch64 Hardware Abstraction & Supply-Chain Formal Invariant Proof Suite (W39-L2).
//!
//! Directly verifies 5 real Wave 37–38 production Rust modules across
//! 15 formal security & safety invariant `#[test]` proofs:
//!
//! 1. **AArch64 4-Level MMU (`crates/sex-arch-aarch64/src/paging_mmu.rs`)**
//!    - Strict W^X impossibility across 1,000 randomized 4 KiB & 2 MiB mappings + exhaustive raw descriptor audit
//!    - Automatic `PXN` on all user-accessible pages & `TTBR1_EL1` user-mapping refusal
//!    - Non-canonical 48-bit virtual address hole rejection across boundaries & 256 randomized VAs
//! 2. **VirtIO 1.2 MMIO & Split Virtqueue (`crates/sex-arch-aarch64/src/virtio_mmio.rs`)**
//!    - Descriptor-chain cycle refusal across arbitrary cycle lengths & lasso topologies
//!    - Out-of-bounds descriptor index rejection across `validate_chain`, `complete_chain`, and `pop_used`
//!    - VirtIO 1.2 §3.1.1 initialization state-machine strict transition order enforcement
//! 3. **Devicetree Spec v0.4 FDT/DTB Parser (`crates/sex-arch-aarch64/src/dtb_boot.rs`)**
//!    - Zero-panic resilience across exhaustive prefix truncations & 512 randomized/corrupt FDT headers
//!    - Oversized `totalsize`, `u32` arithmetic overflow, unaligned offset, & overlapping section rejection
//!    - Strict `MAX_FDT_DEPTH` (32) enforcement & structural token abuse refusal
//! 4. **Content-Addressed Registry Mirror & AirGap (`crates/sex-pkg/src/registry_mirror.rs`)**
//!    - Single-bit blob corruption triggers immediate mirror quarantine & automatic failover
//!    - Deterministic SemVer dependency cycle refusal across self-loops, multi-hop cycles, & diamond conflicts
//!    - Exhaustive single-bit `AirGapBundle` SHA-256 tamper rejection across every wire byte offset
//! 5. **Patchwork Signed A/B Delta OTA Server (`servers/patchwork/src/ota_delta_server.rs`)**
//!    - Strict monotonic anti-rollback security epoch refusal across multi-generation A/B swaps
//!    - Exhaustive tampered manifest, signature, & delta chunk refusal leaving `SlotB` `Unbootable`
//!    - 3-failure automatic rollback to `SlotA` without latching unverified epoch + 2-failure recovery proof
//!
//! Host-runnable standalone:
//! ```text
//! rustc --edition=2021 --test -D warnings tests/formal_aarch64_and_supply_chain.rs -o /tmp/w39_l2_formal && /tmp/w39_l2_formal
//! ```

extern crate alloc;

#[allow(dead_code)]
#[path = "../crates/sex-arch-aarch64/src/paging_mmu.rs"]
mod paging_mmu;

#[allow(dead_code)]
#[path = "../crates/sex-arch-aarch64/src/virtio_mmio.rs"]
mod virtio_mmio;

#[allow(dead_code)]
#[path = "../crates/sex-arch-aarch64/src/dtb_boot.rs"]
mod dtb_boot;

#[allow(dead_code)]
#[path = "../crates/sex-pkg/src/registry_mirror.rs"]
mod registry_mirror;

#[allow(dead_code)]
#[path = "../servers/patchwork/src/ota_delta_server.rs"]
mod ota_delta_server;

/// Deterministic SplitMix64 PRNG for reproducible formal property proofs.
struct Rng {
    state: u64,
}

impl Rng {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    fn next_u8(&mut self) -> u8 {
        (self.next_u64() >> 56) as u8
    }

    fn fill_bytes(&mut self, buf: &mut [u8]) {
        for b in buf.iter_mut() {
            *b = self.next_u8();
        }
    }
}

// ============================================================================
// Proof Group 1: AArch64 4-Level MMU (`crates/sex-arch-aarch64/src/paging_mmu.rs`)
// ============================================================================

#[test]
fn proof_paging_mmu_strict_wx_impossibility_1000_randomized_mappings() {
    use paging_mmu::{
        Aarch64AddressSpace, AccessPerms, Asid, MapError, MapFlags, MemoryAttrIdx, PageTableEntry,
        Shareability, BLOCK_SIZE_2M, DESC_AF, DESC_AP_SHIFT, DESC_PXN, DESC_TABLE, DESC_UXN,
        DESC_VALID, PAGE_SIZE_4K, TTBR1_MIN_VA,
    };

    let mut rng = Rng::new(0xA4C6_4000_5758_1000);
    let mut space = Aarch64AddressSpace::new(Asid(42));

    let all_perms = [
        AccessPerms::KernelRw,
        AccessPerms::UserRw,
        AccessPerms::KernelRo,
        AccessPerms::UserRo,
    ];
    let all_attrs = [
        MemoryAttrIdx::DeviceNGnRnE,
        MemoryAttrIdx::NormalWriteBack,
        MemoryAttrIdx::NormalNonCacheable,
    ];
    let all_shares = [
        Shareability::NonShareable,
        Shareability::OuterShareable,
        Shareability::InnerShareable,
    ];

    let mut wx_rejections = 0usize;
    let mut valid_mappings = 0usize;

    for trial in 0..1000usize {
        let perms = all_perms[(rng.next_u64() as usize) % all_perms.len()];
        let executable = (rng.next_u64() & 1) != 0;
        let attr = all_attrs[(rng.next_u64() as usize) % all_attrs.len()];
        let shareability = all_shares[(rng.next_u64() as usize) % all_shares.len()];
        let use_2m_block = (rng.next_u64() & 0b10) != 0;
        let kernel_half = !perms.is_user_accessible() && ((rng.next_u64() & 0b100) != 0);

        let flags = MapFlags::new(perms, executable, attr, shareability);
        let slot_stride = (trial as u64) + 1;
        let (va, pa) = if use_2m_block {
            let base_va = if kernel_half {
                TTBR1_MIN_VA + slot_stride * BLOCK_SIZE_2M
            } else {
                0x0000_0001_0000_0000 + slot_stride * BLOCK_SIZE_2M
            };
            let base_pa = 0x0000_0001_0000_0000 + slot_stride * BLOCK_SIZE_2M;
            (base_va, base_pa)
        } else {
            let base_va = if kernel_half {
                TTBR1_MIN_VA + 0x0000_0040_0000_0000 + slot_stride * PAGE_SIZE_4K
            } else {
                0x0000_0040_0000_0000 + slot_stride * PAGE_SIZE_4K
            };
            let base_pa = 0x0000_0008_0000_0000 + slot_stride * PAGE_SIZE_4K;
            (base_va, base_pa)
        };

        let result = if use_2m_block {
            space.map_2m_block(va, pa, flags)
        } else {
            space.map_4k(va, pa, flags)
        };

        if perms.is_writable() && executable {
            assert_eq!(
                result,
                Err(MapError::WxViolation),
                "Trial {trial}: W+X mapping MUST be refused (perms={perms:?}, 2m={use_2m_block})"
            );
            assert_eq!(
                space.translate(va),
                None,
                "Trial {trial}: rejected W+X VA must remain unmapped"
            );
            wx_rejections += 1;
        } else {
            let entry = result.expect("non-W^X canonical mapping must succeed");
            assert_eq!(entry.validate_wx(), Ok(()));
            let detail = space
                .translate_detailed(va)
                .expect("mapped VA must translate");
            assert_eq!(detail.pa, pa);
            assert_eq!(detail.perms, perms);
            assert_eq!(detail.is_block_2m, use_2m_block);

            // Invariant: writable => strictly both PXN=1 and UXN=1.
            if detail.perms.is_writable() {
                assert!(detail.pxn, "Trial {trial}: writable mapping had PXN=0");
                assert!(detail.uxn, "Trial {trial}: writable mapping had UXN=0");
            }
            // Invariant: user-accessible => strictly PXN=1.
            if detail.perms.is_user_accessible() {
                assert!(detail.pxn, "Trial {trial}: user mapping had PXN=0");
            }
            valid_mappings += 1;
        }
    }

    assert!(wx_rejections > 150, "expected substantial W^X trials");
    assert!(valid_mappings > 500, "expected substantial valid trials");

    // Exhaustive 16-state truth-table audit over raw leaf descriptors (4 AP x 2 PXN x 2 UXN).
    for &perms in &all_perms {
        for pxn in [false, true] {
            for uxn in [false, true] {
                let raw = DESC_VALID
                    | DESC_TABLE
                    | (perms.ap_bits() << DESC_AP_SHIFT)
                    | DESC_AF
                    | if pxn { DESC_PXN } else { 0 }
                    | if uxn { DESC_UXN } else { 0 };
                let pte = PageTableEntry::from_raw(raw);
                let should_fail =
                    (perms.is_writable() && (!pxn || !uxn)) || (perms.is_user_accessible() && !pxn);
                if should_fail {
                    assert_eq!(pte.validate_wx(), Err(MapError::WxViolation));
                } else {
                    assert_eq!(pte.validate_wx(), Ok(()));
                }
            }
        }
    }
}

#[test]
fn proof_paging_mmu_automatic_pxn_on_all_user_pages() {
    use paging_mmu::{
        Aarch64AddressSpace, AccessPerms, Asid, MapError, MapFlags, MemoryAttrIdx, PageTableEntry,
        Shareability, BLOCK_SIZE_2M, DESC_AF, DESC_AP_SHIFT, DESC_TABLE, DESC_UXN, DESC_VALID,
        PAGE_SIZE_4K, TTBR1_MIN_VA,
    };

    let mut space = Aarch64AddressSpace::new(Asid(7));
    let user_perms = [AccessPerms::UserRo, AccessPerms::UserRw];
    let attrs = [
        MemoryAttrIdx::DeviceNGnRnE,
        MemoryAttrIdx::NormalWriteBack,
        MemoryAttrIdx::NormalNonCacheable,
    ];
    let shares = [
        Shareability::NonShareable,
        Shareability::OuterShareable,
        Shareability::InnerShareable,
    ];

    let mut page_slot = 1u64;
    let mut block_slot = 1u64;

    for &perms in &user_perms {
        for &executable in &[false, true] {
            for &attr in &attrs {
                for &share in &shares {
                    let flags = MapFlags::new(perms, executable, attr, share);

                    // 1. User mapping in TTBR1_EL1 kernel high half MUST always be rejected.
                    let kern_va_4k = TTBR1_MIN_VA + page_slot * PAGE_SIZE_4K;
                    let kern_va_2m = TTBR1_MIN_VA + block_slot * BLOCK_SIZE_2M;
                    assert_eq!(
                        space.map_4k(kern_va_4k, 0x8000_0000, flags),
                        Err(MapError::UserMappingInKernelHalf)
                    );
                    assert_eq!(
                        space.map_2m_block(kern_va_2m, 0x8020_0000, flags),
                        Err(MapError::UserMappingInKernelHalf)
                    );

                    // 2. User mapping in TTBR0_EL1: if W+X -> WxViolation; otherwise PXN MUST be 1.
                    let user_va_4k = 0x0000_0000_1000_0000 + page_slot * PAGE_SIZE_4K;
                    let user_pa_4k = 0x0000_0000_9000_0000 + page_slot * PAGE_SIZE_4K;
                    let user_va_2m = 0x0000_0002_0000_0000 + block_slot * BLOCK_SIZE_2M;
                    let user_pa_2m = 0x0000_0002_0000_0000 + block_slot * BLOCK_SIZE_2M;
                    page_slot += 1;
                    block_slot += 1;

                    let res_4k = space.map_4k(user_va_4k, user_pa_4k, flags);
                    let res_2m = space.map_2m_block(user_va_2m, user_pa_2m, flags);

                    if perms.is_writable() && executable {
                        assert_eq!(res_4k, Err(MapError::WxViolation));
                        assert_eq!(res_2m, Err(MapError::WxViolation));
                    } else {
                        let e4k = res_4k.expect("valid user 4k mapping");
                        let e2m = res_2m.expect("valid user 2m mapping");

                        assert!(e4k.is_pxn(), "4 KiB user page MUST have automatic PXN=1");
                        assert!(e2m.is_pxn(), "2 MiB user block MUST have automatic PXN=1");
                        assert_eq!(e4k.is_uxn(), !executable);
                        assert_eq!(e2m.is_uxn(), !executable);
                        assert!(e4k.is_non_global());
                        assert!(e2m.is_non_global());

                        let d4k = space.translate_detailed(user_va_4k + 0x123).unwrap();
                        assert!(d4k.pxn);
                        assert_eq!(d4k.uxn, !executable);
                        assert_eq!(d4k.pa, user_pa_4k + 0x123);

                        let d2m = space.translate_detailed(user_va_2m + 0x1_2345).unwrap();
                        assert!(d2m.pxn);
                        assert_eq!(d2m.uxn, !executable);
                        assert_eq!(d2m.pa, user_pa_2m + 0x1_2345);
                    }
                }
            }
        }
    }

    // 3. Forged raw user descriptors with PXN=0 are rejected by validate_wx().
    for &perms in &user_perms {
        for &uxn_bit in &[0u64, DESC_UXN] {
            let forged = PageTableEntry::from_raw(
                DESC_VALID | DESC_TABLE | (perms.ap_bits() << DESC_AP_SHIFT) | DESC_AF | uxn_bit,
            );
            assert!(!forged.is_pxn());
            assert_eq!(forged.validate_wx(), Err(MapError::WxViolation));
        }
    }
}

#[test]
fn proof_paging_mmu_non_canonical_va_rejection() {
    use paging_mmu::{
        classify_va, Aarch64AddressSpace, Asid, MapError, MapFlags, VaRegion, BLOCK_OFFSET_MASK_2M,
        PAGE_OFFSET_MASK_4K, TTBR0_MAX_VA, TTBR1_MIN_VA,
    };

    let mut space = Aarch64AddressSpace::new(Asid(19));
    let mut rng = Rng::new(0x0048_B175_CA40_41CA);

    // 1. Exact boundary non-canonical addresses.
    let boundary_non_canonical = [
        TTBR0_MAX_VA.wrapping_add(1),           // 0x0001_0000_0000_0000 (first hole byte, 2M aligned)
        0x0001_0000_0000_1000,                  // 4K aligned just past TTBR0
        0x0001_FFFF_FFFF_F000,                  // top of tag 0x0001
        0x7FFF_FFFF_FFE0_0000,                  // midpoint - 2M
        0x8000_0000_0000_0000,                  // exact bit-63 flip
        0xDEAD_BEEF_CAFE_0000,                  // arbitrary kernel-like garbage tag
        0xFFFE_0000_0000_0000,                  // bottom of tag 0xFFFE
        TTBR1_MIN_VA.wrapping_sub(0x20_0000),   // last 2M-aligned hole VA
        TTBR1_MIN_VA.wrapping_sub(0x1000),      // last 4K-aligned hole VA
        TTBR1_MIN_VA.wrapping_sub(1),           // 0xFFFE_FFFF_FFFF_FFFF (last hole byte)
    ];

    for va in boundary_non_canonical {
        assert_eq!(classify_va(va), None, "VA {va:#018x} must be non-canonical");
        assert_eq!(
            space.map_4k(va, 0x8000_0000, MapFlags::kernel_data()),
            Err(MapError::NonCanonicalAddress)
        );
        assert_eq!(
            space.map_2m_block(va, 0x8020_0000, MapFlags::kernel_data()),
            Err(MapError::NonCanonicalAddress)
        );
        assert_eq!(space.unmap_4k(va), Err(MapError::NonCanonicalAddress));
        assert_eq!(space.unmap_2m_block(va), Err(MapError::NonCanonicalAddress));
        assert_eq!(space.translate(va), None);
        assert_eq!(space.translate_detailed(va), None);
    }

    // 2. 256 randomized non-canonical VAs covering tags 0x0001..=0xFFFE.
    for _ in 0..256 {
        let tag = 1u64 + (rng.next_u64() % 0xFFFE); // strictly in 0x0001..=0xFFFE
        let low48 = rng.next_u64() & 0x0000_FFFF_FFFF_FFFF;
        let va_4k = (tag << 48) | (low48 & !PAGE_OFFSET_MASK_4K);
        let va_2m = (tag << 48) | (low48 & !BLOCK_OFFSET_MASK_2M);

        assert_eq!(classify_va(va_4k), None);
        assert_eq!(classify_va(va_2m), None);
        assert_eq!(
            space.map_4k(va_4k, 0x8000_0000, MapFlags::user_data()),
            Err(MapError::NonCanonicalAddress)
        );
        assert_eq!(
            space.map_2m_block(va_2m, 0x8020_0000, MapFlags::kernel_code()),
            Err(MapError::NonCanonicalAddress)
        );
        assert_eq!(space.translate(va_4k), None);
        assert_eq!(space.translate(va_2m), None);
    }

    // 3. Canonical extremes remain valid and isolated across TTBR0 / TTBR1.
    let ttbr0_min = 0x0000_0000_0000_0000u64;
    let ttbr0_max_page = 0x0000_FFFF_FFFF_F000u64;
    let ttbr1_min_page = 0xFFFF_0000_0000_0000u64;
    let ttbr1_max_page = 0xFFFF_FFFF_FFFF_F000u64;

    assert_eq!(classify_va(ttbr0_min), Some(VaRegion::UserLow));
    assert_eq!(classify_va(ttbr0_max_page), Some(VaRegion::UserLow));
    assert_eq!(classify_va(ttbr1_min_page), Some(VaRegion::KernelHigh));
    assert_eq!(classify_va(ttbr1_max_page), Some(VaRegion::KernelHigh));

    space.map_4k(ttbr0_min, 0x4100_0000, MapFlags::user_data()).unwrap();
    space.map_4k(ttbr0_max_page, 0x4200_0000, MapFlags::user_code()).unwrap();
    space.map_4k(ttbr1_min_page, 0x4300_0000, MapFlags::kernel_data()).unwrap();
    space.map_4k(ttbr1_max_page, 0x4400_0000, MapFlags::kernel_code()).unwrap();

    assert_eq!(space.translate_detailed(ttbr0_min).unwrap().region, VaRegion::UserLow);
    assert_eq!(space.translate_detailed(ttbr0_max_page).unwrap().region, VaRegion::UserLow);
    assert_eq!(space.translate_detailed(ttbr1_min_page).unwrap().region, VaRegion::KernelHigh);
    assert_eq!(space.translate_detailed(ttbr1_max_page).unwrap().region, VaRegion::KernelHigh);
}

// ============================================================================
// Proof Group 2: VirtIO 1.2 MMIO (`crates/sex-arch-aarch64/src/virtio_mmio.rs`)
// ============================================================================

#[test]
fn proof_virtio_mmio_descriptor_chain_cycle_refusal_arbitrary_lengths() {
    use virtio_mmio::{
        SplitVirtqueue, VirtioError, VirtqBuffer, VirtqUsedElem, VRING_DESC_F_NEXT,
    };

    // Test arbitrary cycle lengths & lasso shapes across multiple power-of-two queue sizes.
    let scenarios: &[(u16, usize, usize)] = &[
        // (queue_size, prefix_len, cycle_len)
        (8, 0, 1),    // immediate self-loop (0 -> 0)
        (8, 0, 2),    // 2-node cycle (0 -> 1 -> 0)
        (8, 2, 3),    // lasso: 0 -> 1 -> (2 -> 3 -> 4 -> 2)
        (8, 0, 8),    // full-queue 8-node cycle
        (16, 5, 1),   // lasso into self-loop
        (16, 3, 7),   // prime-length cycle
        (64, 0, 64),  // full 64-node cycle
        (64, 11, 19), // mid-sized lasso
        (256, 7, 63), // large lasso crossing 64-bit bitmap word boundary
        (256, 0, 128),
    ];

    for &(qsize, prefix_len, cycle_len) in scenarios {
        let total_len = prefix_len + cycle_len;
        let mut vq = SplitVirtqueue::new(qsize).unwrap();

        let buffers: Vec<VirtqBuffer> = (0..total_len)
            .map(|i| VirtqBuffer {
                addr: 0x4000_0000 + (i as u64) * 4096,
                len: 512,
                device_writable: i + 1 == total_len,
            })
            .collect();

        let head = vq.submit_chain(&buffers).unwrap();
        assert_eq!(vq.validate_chain(head), Ok(total_len));

        // Walk the valid chain to find the exact descriptor indices of `loop_entry` and `tail`.
        let mut chain_indices = Vec::with_capacity(total_len);
        let mut cur = head;
        for _ in 0..total_len {
            chain_indices.push(cur);
            cur = vq.desc(cur).unwrap().next;
        }
        let loop_target = chain_indices[prefix_len];
        let tail_idx = *chain_indices.last().unwrap();

        // Corrupt the tail descriptor to point back to `loop_target`, creating a cycle of length `cycle_len`.
        {
            let tail = vq.desc_mut(tail_idx).unwrap();
            tail.flags |= VRING_DESC_F_NEXT;
            tail.next = loop_target;
        }

        // Full-queue cycles (total_len == qsize) hit the strict `count >= queue_size` guard
        // (`DescriptorChainTooLong`); all shorter cycles hit `DescriptorCycleDetected(loop_target)`.
        let expected_err = if total_len == qsize as usize {
            VirtioError::DescriptorChainTooLong
        } else {
            VirtioError::DescriptorCycleDetected(loop_target)
        };

        // 1. validate_chain MUST refuse the cycle.
        assert_eq!(
            vq.validate_chain(head),
            Err(expected_err),
            "Failed to refuse cycle (qsize={qsize}, prefix={prefix_len}, cycle={cycle_len})"
        );

        // 2. complete_chain MUST reject the cyclic chain and leave used_idx untouched.
        let used_before = vq.used_idx();
        assert_eq!(vq.complete_chain(head, 512), Err(expected_err));
        assert_eq!(vq.used_idx(), used_before);

        // 3. Even if a buggy/malicious hypervisor forces a raw completion into the used ring,
        //    pop_used MUST refuse it without leaking or corrupting the free-list.
        let free_before = vq.num_free();
        let last_used_before = vq.last_used_idx();
        vq.push_raw_used_elem(VirtqUsedElem {
            id: head as u32,
            len: 512,
        })
        .unwrap();
        assert_eq!(vq.pop_used(), Err(expected_err));
        assert_eq!(vq.num_free(), free_before);
        assert_eq!(vq.last_used_idx(), last_used_before);
    }
}

#[test]
fn proof_virtio_mmio_out_of_bounds_descriptor_index_rejection() {
    use virtio_mmio::{
        SplitVirtqueue, VirtioError, VirtqBuffer, VirtqUsedElem, VRING_DESC_F_NEXT,
    };

    let mut rng = Rng::new(0x7147_1000_00B0_0005);

    for &qsize in &[8u16, 32, 128, 1024] {
        let mut vq = SplitVirtqueue::new(qsize).unwrap();

        // 1. Direct OOB head indices in validate_chain & complete_chain.
        let mut oob_heads = vec![qsize, qsize.saturating_add(1), 1024, 4096, u16::MAX];
        for _ in 0..16 {
            let span = (u16::MAX - qsize) as u64;
            let cand = qsize + ((rng.next_u64() % (span + 1)) as u16);
            oob_heads.push(cand);
        }
        for bad_head in oob_heads {
            assert_eq!(
                vq.validate_chain(bad_head),
                Err(VirtioError::DescriptorOutOfBounds(bad_head))
            );
            assert_eq!(
                vq.complete_chain(bad_head, 16),
                Err(VirtioError::DescriptorOutOfBounds(bad_head))
            );
        }

        // 2. Mid-chain OOB `next` pointer injected into a 3-descriptor chain.
        let bufs = [
            VirtqBuffer {
                addr: 0x5000_0000,
                len: 64,
                device_writable: false,
            },
            VirtqBuffer {
                addr: 0x5000_1000,
                len: 128,
                device_writable: true,
            },
            VirtqBuffer {
                addr: 0x5000_2000,
                len: 1,
                device_writable: true,
            },
        ];
        let head = vq.submit_chain(&bufs).unwrap();
        let mid_idx = vq.desc(head).unwrap().next;
        let orig_next = vq.desc(mid_idx).unwrap().next;

        for &bad_next in &[qsize, qsize.saturating_add(5), u16::MAX] {
            {
                let mid = vq.desc_mut(mid_idx).unwrap();
                mid.flags |= VRING_DESC_F_NEXT;
                mid.next = bad_next;
            }
            assert_eq!(
                vq.validate_chain(head),
                Err(VirtioError::DescriptorOutOfBounds(bad_next))
            );
            assert_eq!(
                vq.complete_chain(head, 128),
                Err(VirtioError::DescriptorOutOfBounds(bad_next))
            );
        }

        // Restore valid mid->next and verify raw used-ring OOB & unknown head rejection.
        vq.desc_mut(mid_idx).unwrap().next = orig_next;
        assert_eq!(vq.validate_chain(head), Ok(3));

        // Raw used-ring element with OOB u32 id (both exact qsize and > u16::MAX).
        for &(raw_id, expected_err) in &[
            (qsize as u32, VirtioError::DescriptorOutOfBounds(qsize)),
            (u32::MAX, VirtioError::DescriptorOutOfBounds(u16::MAX)),
        ] {
            let mut vq_oob = SplitVirtqueue::new(qsize).unwrap();
            let free_before = vq_oob.num_free();
            vq_oob
                .push_raw_used_elem(VirtqUsedElem { id: raw_id, len: 8 })
                .unwrap();
            assert_eq!(vq_oob.pop_used(), Err(expected_err));
            assert_eq!(vq_oob.num_free(), free_before);
            assert_eq!(vq_oob.last_used_idx(), 0);
        }

        // Raw used-ring element referencing a valid-range index that is NOT an in-flight head.
        let non_head = mid_idx;
        let free_before = vq.num_free();
        vq.push_raw_used_elem(VirtqUsedElem {
            id: non_head as u32,
            len: 8,
        })
        .unwrap();
        assert_eq!(
            vq.pop_used(),
            Err(VirtioError::UnknownCompletionHead(non_head))
        );
        assert_eq!(vq.num_free(), free_before);
    }
}

struct FormalMockMmioBus {
    device_features: u64,
    device_features_sel: u32,
    driver_features: u64,
    driver_features_sel: u32,
    status: u32,
    reject_features_ok: bool,
    queue_sel: u32,
    queue_num_max: u32,
    queue_ready: u32,
    notify_count: u32,
}

impl FormalMockMmioBus {
    fn new(device_features: u64) -> Self {
        Self {
            device_features,
            device_features_sel: 0,
            driver_features: 0,
            driver_features_sel: 0,
            status: 0,
            reject_features_ok: false,
            queue_sel: 0,
            queue_num_max: 64,
            queue_ready: 0,
            notify_count: 0,
        }
    }
}

impl virtio_mmio::MmioBus for FormalMockMmioBus {
    fn read32(&self, offset: u32) -> u32 {
        use virtio_mmio::*;
        match offset {
            REG_MAGIC_VALUE => VIRTIO_MMIO_MAGIC,
            REG_VERSION => VIRTIO_MMIO_VERSION_MODERN,
            REG_DEVICE_ID => VirtioDeviceId::Block.as_u32(),
            REG_VENDOR_ID => 0x554D_4551,
            REG_DEVICE_FEATURES => {
                if self.device_features_sel == 0 {
                    self.device_features as u32
                } else {
                    (self.device_features >> 32) as u32
                }
            }
            REG_QUEUE_NUM_MAX => self.queue_num_max,
            REG_QUEUE_READY => self.queue_ready,
            REG_STATUS => self.status,
            REG_CONFIG_GENERATION => 1,
            _ => 0,
        }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        use virtio_mmio::*;
        match offset {
            REG_DEVICE_FEATURES_SEL => self.device_features_sel = value,
            REG_DRIVER_FEATURES_SEL => self.driver_features_sel = value,
            REG_DRIVER_FEATURES => {
                if self.driver_features_sel == 0 {
                    self.driver_features =
                        (self.driver_features & 0xFFFF_FFFF_0000_0000) | (value as u64);
                } else {
                    self.driver_features =
                        (self.driver_features & 0x0000_0000_FFFF_FFFF) | ((value as u64) << 32);
                }
            }
            REG_QUEUE_SEL => self.queue_sel = value,
            REG_QUEUE_READY => self.queue_ready = value,
            REG_QUEUE_NOTIFY => self.notify_count += 1,
            REG_STATUS => {
                if value == 0 {
                    self.status = 0;
                    self.queue_ready = 0;
                } else if self.reject_features_ok && (value & STATUS_FEATURES_OK) != 0 {
                    self.status = value & !STATUS_FEATURES_OK;
                } else {
                    self.status = value;
                }
            }
            _ => {}
        }
    }
}

#[test]
fn proof_virtio_mmio_spec_3_1_1_state_machine_order_enforcement() {
    use virtio_mmio::{
        VirtioError, VirtioInitState, VirtioMmioTransport, VirtqPhysicalAddrs,
        QEMU_VIRT_MMIO_BASE, STATUS_FAILED, VIRTIO_F_VERSION_1,
    };

    let valid_addrs = VirtqPhysicalAddrs {
        desc_addr: 0x4100_0000,
        driver_addr: 0x4100_1000,
        device_addr: 0x4100_2000,
    };

    let mut bus = FormalMockMmioBus::new(VIRTIO_F_VERSION_1 | 0x20);
    let mut dev = VirtioMmioTransport::probe_and_reset(&mut bus, QEMU_VIRT_MMIO_BASE).unwrap();
    assert_eq!(dev.state(), VirtioInitState::Reset);

    // State = Reset: only `acknowledge` is permitted.
    assert_eq!(
        dev.driver(&mut bus),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Reset,
            expected: VirtioInitState::Acknowledge,
        })
    );
    assert_eq!(
        dev.negotiate_features(&mut bus, 0, 0),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Reset,
            expected: VirtioInitState::Driver,
        })
    );
    assert_eq!(
        dev.setup_queue(&mut bus, 0, 16, valid_addrs),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Reset,
            expected: VirtioInitState::FeaturesOk,
        })
    );
    assert_eq!(
        dev.driver_ok(&mut bus),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Reset,
            expected: VirtioInitState::FeaturesOk,
        })
    );
    assert_eq!(
        dev.notify_queue(&mut bus, 0),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Reset,
            expected: VirtioInitState::DriverOk,
        })
    );

    // Reset -> Acknowledge: only `driver` is permitted.
    dev.acknowledge(&mut bus).unwrap();
    assert_eq!(dev.state(), VirtioInitState::Acknowledge);
    assert_eq!(
        dev.acknowledge(&mut bus),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Acknowledge,
            expected: VirtioInitState::Reset,
        })
    );
    assert_eq!(
        dev.negotiate_features(&mut bus, 0, 0),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Acknowledge,
            expected: VirtioInitState::Driver,
        })
    );
    assert_eq!(
        dev.setup_queue(&mut bus, 0, 16, valid_addrs),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Acknowledge,
            expected: VirtioInitState::FeaturesOk,
        })
    );
    assert_eq!(
        dev.driver_ok(&mut bus),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Acknowledge,
            expected: VirtioInitState::FeaturesOk,
        })
    );
    assert_eq!(
        dev.notify_queue(&mut bus, 0),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Acknowledge,
            expected: VirtioInitState::DriverOk,
        })
    );

    // Acknowledge -> Driver: only `negotiate_features` is permitted.
    dev.driver(&mut bus).unwrap();
    assert_eq!(dev.state(), VirtioInitState::Driver);
    assert_eq!(
        dev.acknowledge(&mut bus),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Driver,
            expected: VirtioInitState::Reset,
        })
    );
    assert_eq!(
        dev.driver(&mut bus),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Driver,
            expected: VirtioInitState::Acknowledge,
        })
    );
    assert_eq!(
        dev.setup_queue(&mut bus, 0, 16, valid_addrs),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Driver,
            expected: VirtioInitState::FeaturesOk,
        })
    );
    assert_eq!(
        dev.driver_ok(&mut bus),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Driver,
            expected: VirtioInitState::FeaturesOk,
        })
    );

    // Driver -> FeaturesOk: only `setup_queue` and `driver_ok` are permitted.
    let negotiated = dev.negotiate_features(&mut bus, 0x20, 0).unwrap();
    assert_eq!(negotiated, VIRTIO_F_VERSION_1 | 0x20);
    assert_eq!(dev.state(), VirtioInitState::FeaturesOk);
    assert_eq!(
        dev.negotiate_features(&mut bus, 0, 0),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::FeaturesOk,
            expected: VirtioInitState::Driver,
        })
    );
    assert_eq!(
        dev.notify_queue(&mut bus, 0),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::FeaturesOk,
            expected: VirtioInitState::DriverOk,
        })
    );

    dev.setup_queue(&mut bus, 0, 16, valid_addrs).unwrap();
    dev.driver_ok(&mut bus).unwrap();
    assert_eq!(dev.state(), VirtioInitState::DriverOk);

    // DriverOk: queue setup & earlier init transitions MUST now be forbidden; notify works.
    assert_eq!(
        dev.setup_queue(&mut bus, 1, 16, valid_addrs),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::DriverOk,
            expected: VirtioInitState::FeaturesOk,
        })
    );
    assert_eq!(
        dev.driver_ok(&mut bus),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::DriverOk,
            expected: VirtioInitState::FeaturesOk,
        })
    );
    dev.notify_queue(&mut bus, 0).unwrap();
    assert_eq!(bus.notify_count, 1);

    // Missing VIRTIO_F_VERSION_1 or rejected FEATURES_OK must transition to Failed.
    let mut legacy_bus = FormalMockMmioBus::new(0x0000_00FF); // bit 32 missing!
    let mut legacy_dev =
        VirtioMmioTransport::probe_and_reset(&mut legacy_bus, QEMU_VIRT_MMIO_BASE).unwrap();
    legacy_dev.acknowledge(&mut legacy_bus).unwrap();
    legacy_dev.driver(&mut legacy_bus).unwrap();
    assert_eq!(
        legacy_dev.negotiate_features(&mut legacy_bus, 0, 0),
        Err(VirtioError::MissingVersion1Feature)
    );
    assert_eq!(legacy_dev.state(), VirtioInitState::Failed);
    assert_ne!(legacy_bus.status & STATUS_FAILED, 0);

    // From Failed, every non-reset operation is refused until reset().
    assert_eq!(
        legacy_dev.acknowledge(&mut legacy_bus),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Failed,
            expected: VirtioInitState::Reset,
        })
    );
    assert_eq!(
        legacy_dev.notify_queue(&mut legacy_bus, 0),
        Err(VirtioError::InvalidStateTransition {
            current: VirtioInitState::Failed,
            expected: VirtioInitState::DriverOk,
        })
    );

    let mut reject_bus = FormalMockMmioBus::new(VIRTIO_F_VERSION_1);
    reject_bus.reject_features_ok = true;
    let mut reject_dev =
        VirtioMmioTransport::probe_and_reset(&mut reject_bus, QEMU_VIRT_MMIO_BASE).unwrap();
    reject_dev.acknowledge(&mut reject_bus).unwrap();
    reject_dev.driver(&mut reject_bus).unwrap();
    assert_eq!(
        reject_dev.negotiate_features(&mut reject_bus, 0, 0),
        Err(VirtioError::FeaturesNotAccepted)
    );
    assert_eq!(reject_dev.state(), VirtioInitState::Failed);

    // Explicit reset() recovers cleanly back to Reset.
    reject_bus.reject_features_ok = false;
    reject_dev.reset(&mut reject_bus);
    assert_eq!(reject_dev.state(), VirtioInitState::Reset);
    reject_dev.acknowledge(&mut reject_bus).unwrap();
    reject_dev.driver(&mut reject_bus).unwrap();
    reject_dev.negotiate_features(&mut reject_bus, 0, 0).unwrap();
    reject_dev.driver_ok(&mut reject_bus).unwrap();
    assert_eq!(reject_dev.state(), VirtioInitState::DriverOk);
}

// ============================================================================
// Proof Group 3: Devicetree Spec v0.4 FDT/DTB (`crates/sex-arch-aarch64/src/dtb_boot.rs`)
// ============================================================================

fn build_sample_aarch64_dtb() -> Vec<u8> {
    use dtb_boot::FdtBuilder;

    let mut b = FdtBuilder::new();
    b.boot_cpuid_phys(0);
    b.add_mem_reservation(0x4000_0000, 0x10000);
    b.begin_node("")
        .prop_u32("#address-cells", 2)
        .prop_u32("#size-cells", 2);
    b.begin_node("chosen")
        .prop_str("bootargs", "console=ttyAMA0")
        .prop_str("stdout-path", "/pl011@9000000")
        .end_node();
    b.begin_node("memory@40000000")
        .prop_str("device_type", "memory")
        .prop_reg(&[(0x4000_0000, 0x4000_0000)], 2, 2)
        .end_node();
    b.begin_node("cpus")
        .prop_u32("#address-cells", 1)
        .prop_u32("#size-cells", 0);
    b.begin_node("cpu@0")
        .prop_str("device_type", "cpu")
        .prop_u32("reg", 0)
        .end_node();
    b.end_node();
    b.begin_node("pl011@9000000")
        .prop_str("compatible", "arm,pl011")
        .prop_reg(&[(0x0900_0000, 0x1000)], 2, 2)
        .end_node();
    b.end_node();
    b.finish()
}

#[test]
fn proof_dtb_boot_zero_panic_truncated_and_corrupt_headers() {
    use dtb_boot::{Aarch64BootInfo, FdtError, FdtHeader, FdtTree, FDT_HEADER_SIZE, FDT_MAGIC};

    let valid = build_sample_aarch64_dtb();
    assert!(Aarch64BootInfo::from_dtb(&valid).is_ok());

    // 1. Exhaustive prefix truncation: EVERY prefix 0..valid.len() MUST fail cleanly without panic.
    for cut in 0..valid.len() {
        let prefix = &valid[..cut];
        let res = Aarch64BootInfo::from_dtb(prefix);
        if cut < FDT_HEADER_SIZE {
            assert_eq!(res, Err(FdtError::TruncatedHeader));
        } else {
            assert_eq!(
                res,
                Err(FdtError::InvalidTotalSize {
                    totalsize: valid.len() as u32,
                    blob_len: cut,
                })
            );
        }
    }

    // 2. 512 randomized/corrupt DTB blobs (half with valid FDT_MAGIC and fuzz-mutated header/body)
    //    must NEVER panic in FdtHeader::parse, FdtTree::parse, or Aarch64BootInfo::from_dtb.
    let mut rng = Rng::new(0xD00D_FEED_F022_0007);
    for trial in 0..512usize {
        let len = (rng.next_u32() as usize) % 256;
        let mut blob = vec![0u8; len];
        rng.fill_bytes(&mut blob);

        if trial % 2 == 0 && len >= FDT_HEADER_SIZE {
            // Stamp valid FDT_MAGIC and valid totalsize on half the fuzz cases to drive deep parser paths.
            blob[0..4].copy_from_slice(&FDT_MAGIC.to_be_bytes());
            if trial % 4 == 0 {
                blob[4..8].copy_from_slice(&(len as u32).to_be_bytes());
                blob[20..24].copy_from_slice(&17u32.to_be_bytes());
                blob[24..28].copy_from_slice(&16u32.to_be_bytes());
            }
        }

        let _ = FdtHeader::parse(&blob);
        let _ = FdtTree::parse(&blob);
        let _ = Aarch64BootInfo::from_dtb(&blob);
    }

    // 3. Single-word header corruption on a valid DTB across every header field (offsets 0..40).
    for word_idx in 0..10usize {
        let off = word_idx * 4;
        for &poison in &[0u32, 1, 3, 7, 39, u32::MAX - 3, u32::MAX] {
            let mut mutated = valid.clone();
            mutated[off..off + 4].copy_from_slice(&poison.to_be_bytes());
            let _ = Aarch64BootInfo::from_dtb(&mutated);
        }
    }
}

#[test]
fn proof_dtb_boot_oversized_and_overlapping_section_rejection() {
    use dtb_boot::{FdtError, FdtHeader, FdtTree, FDT_HEADER_SIZE};

    let valid = build_sample_aarch64_dtb();

    // 1. Oversized totalsize (blob.len() + 1 and u32::MAX) and undersized totalsize (< 40).
    for &bad_total in &[0u32, 39, (valid.len() as u32) + 1, u32::MAX] {
        let mut blob = valid.clone();
        blob[4..8].copy_from_slice(&bad_total.to_be_bytes());
        assert_eq!(
            FdtHeader::parse(&blob),
            Err(FdtError::InvalidTotalSize {
                totalsize: bad_total,
                blob_len: valid.len(),
            })
        );
    }

    // 2. Integer overflow in off_dt_struct + size_dt_struct.
    {
        let mut blob = valid.clone();
        blob[36..40].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(
            FdtHeader::parse(&blob),
            Err(FdtError::InvalidSectionBounds("dt_struct"))
        );
    }

    // 3. Integer overflow in off_dt_strings + size_dt_strings.
    {
        let mut blob = valid.clone();
        blob[32..36].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(
            FdtHeader::parse(&blob),
            Err(FdtError::InvalidSectionBounds("dt_strings"))
        );
    }

    // 4. Section offset inside the 40-byte header (< FDT_HEADER_SIZE).
    {
        let mut blob = valid.clone();
        blob[8..12].copy_from_slice(&36u32.to_be_bytes());
        assert_eq!(
            FdtHeader::parse(&blob),
            Err(FdtError::InvalidSectionBounds("dt_struct"))
        );
    }
    {
        let mut blob = valid.clone();
        blob[16..20].copy_from_slice(&32u32.to_be_bytes());
        assert_eq!(
            FdtHeader::parse(&blob),
            Err(FdtError::InvalidSectionBounds("mem_rsvmap"))
        );
    }

    // 5. Unaligned offsets: mem_rsvmap requires 8-byte alignment, dt_struct requires 4-byte.
    {
        let mut blob = valid.clone();
        blob[16..20].copy_from_slice(&((FDT_HEADER_SIZE as u32) + 4).to_be_bytes());
        assert_eq!(
            FdtHeader::parse(&blob),
            Err(FdtError::UnalignedOffset {
                section: "mem_rsvmap",
                offset: 44,
            })
        );
    }
    {
        let mut blob = valid.clone();
        blob[8..12].copy_from_slice(&74u32.to_be_bytes());
        assert_eq!(
            FdtHeader::parse(&blob),
            Err(FdtError::UnalignedOffset {
                section: "dt_struct",
                offset: 74,
            })
        );
    }

    // 6. Overlapping dt_struct and dt_strings.
    {
        let mut blob = valid.clone();
        let off_struct = u32::from_be_bytes([blob[8], blob[9], blob[10], blob[11]]);
        blob[12..16].copy_from_slice(&off_struct.to_be_bytes());
        assert_eq!(FdtTree::parse(&blob), Err(FdtError::OverlappingSections));
    }

    // 7. Overlapping mem_rsvmap and dt_struct.
    {
        let mut blob = valid.clone();
        let off_rsv = u32::from_be_bytes([blob[16], blob[17], blob[18], blob[19]]);
        blob[8..12].copy_from_slice(&off_rsv.to_be_bytes());
        assert_eq!(FdtTree::parse(&blob), Err(FdtError::OverlappingSections));
    }
}

#[test]
fn proof_dtb_boot_depth_limit_and_structural_abuse_refusal() {
    use dtb_boot::{
        FdtBuilder, FdtError, FdtTree, FDT_END, FDT_END_NODE, FDT_HEADER_SIZE, FDT_MAGIC,
        FDT_PROP, MAX_FDT_DEPTH,
    };

    // 1. Exact depth boundary: depth == MAX_FDT_DEPTH succeeds.
    {
        let mut b = FdtBuilder::new();
        b.begin_node("");
        for i in 1..MAX_FDT_DEPTH {
            b.begin_node(&format!("d{i}"));
        }
        for _ in 0..MAX_FDT_DEPTH {
            b.end_node();
        }
        assert!(FdtTree::parse(&b.finish()).is_ok());
    }

    // 2. Depth > MAX_FDT_DEPTH (33, 34, 48, 64) MUST be rejected with DepthLimitExceeded.
    for &depth in &[MAX_FDT_DEPTH + 1, MAX_FDT_DEPTH + 2, 48, 64] {
        let mut b = FdtBuilder::new();
        b.begin_node("");
        for i in 1..depth {
            b.begin_node(&format!("d{i}"));
        }
        for _ in 0..depth {
            b.end_node();
        }
        assert_eq!(
            FdtTree::parse(&b.finish()),
            Err(FdtError::DepthLimitExceeded {
                max_depth: MAX_FDT_DEPTH,
            }),
            "Depth {depth} must be rejected"
        );
    }

    // Helper to wrap raw struct & strings slices into a syntactically valid FDT container.
    let wrap_raw_fdt = |struct_bytes: &[u8], strings_bytes: &[u8]| -> Vec<u8> {
        let off_mem_rsvmap = FDT_HEADER_SIZE as u32;
        let off_dt_struct = off_mem_rsvmap + 16;
        let off_dt_strings = off_dt_struct + (struct_bytes.len() as u32);
        let totalsize = off_dt_strings + (strings_bytes.len() as u32);
        let mut out = Vec::with_capacity(totalsize as usize);
        for word in [
            FDT_MAGIC,
            totalsize,
            off_dt_struct,
            off_dt_strings,
            off_mem_rsvmap,
            17,
            16,
            0,
            strings_bytes.len() as u32,
            struct_bytes.len() as u32,
        ] {
            out.extend_from_slice(&word.to_be_bytes());
        }
        out.extend_from_slice(&[0u8; 16]); // empty rsvmap terminator
        out.extend_from_slice(struct_bytes);
        out.extend_from_slice(strings_bytes);
        out
    };

    // 3. FDT_PROP outside any open node -> PropertyOutsideNode.
    {
        let mut s = Vec::new();
        s.extend_from_slice(&FDT_PROP.to_be_bytes());
        s.extend_from_slice(&0u32.to_be_bytes());
        s.extend_from_slice(&0u32.to_be_bytes());
        s.extend_from_slice(&FDT_END.to_be_bytes());
        assert_eq!(
            FdtTree::parse(&wrap_raw_fdt(&s, b"p\0")),
            Err(FdtError::PropertyOutsideNode)
        );
    }

    // 4. Unexpected FDT_END_NODE with empty stack -> UnexpectedEndNode.
    {
        let mut s = Vec::new();
        s.extend_from_slice(&FDT_END_NODE.to_be_bytes());
        s.extend_from_slice(&FDT_END.to_be_bytes());
        assert_eq!(
            FdtTree::parse(&wrap_raw_fdt(&s, b"")),
            Err(FdtError::UnexpectedEndNode)
        );
    }

    // 5. Multiple root nodes -> MultipleRootNodes.
    {
        let mut b = FdtBuilder::new();
        b.begin_node("").end_node();
        b.begin_node("").end_node();
        assert_eq!(FdtTree::parse(&b.finish()), Err(FdtError::MultipleRootNodes));
    }

    // 6. Unclosed node at FDT_END -> UnclosedNodesAtEnd.
    {
        let mut b = FdtBuilder::new();
        b.begin_node("").begin_node("orphan");
        assert_eq!(
            FdtTree::parse(&b.finish()),
            Err(FdtError::UnclosedNodesAtEnd)
        );
    }

    // 7. Unknown token -> UnknownToken.
    {
        let mut s = Vec::new();
        s.extend_from_slice(&0x0000_00FFu32.to_be_bytes());
        s.extend_from_slice(&FDT_END.to_be_bytes());
        assert_eq!(
            FdtTree::parse(&wrap_raw_fdt(&s, b"")),
            Err(FdtError::UnknownToken(0x0000_00FF))
        );
    }
}

// ============================================================================
// Proof Group 4: Registry Mirror & AirGap (`crates/sex-pkg/src/registry_mirror.rs`)
// ============================================================================

#[test]
fn proof_registry_mirror_single_bit_corruption_quarantine_and_failover() {
    use registry_mirror::{
        sha256, MirrorAttempt, MirrorAttemptOutcome, MirrorEndpoint, MirrorFetchError,
        MirrorPoolError, MirrorStatus, QuarantineReason, RegistryMirrorPool,
    };

    let mut rng = Rng::new(0x5E70_F11E_C044_0010);
    let mut good_blob = vec![0u8; 256];
    rng.fill_bytes(&mut good_blob);
    let expected = sha256(&good_blob);

    // 1. Test 64 distinct single-bit corruptions (boundaries + randomized positions).
    for trial in 0..64usize {
        let (byte_idx, bit_idx) = match trial {
            0 => (0, 0),
            1 => (0, 7),
            2 => (127, 4),
            3 => (255, 7),
            _ => (
                (rng.next_u64() as usize) % good_blob.len(),
                (rng.next_u8() & 7),
            ),
        };
        let mut corrupt_blob = good_blob.clone();
        corrupt_blob[byte_idx] ^= 1u8 << bit_idx;
        let corrupt_digest = sha256(&corrupt_blob);
        assert_ne!(corrupt_digest, expected);

        let mut pool = RegistryMirrorPool::new();
        pool.add_mirror(MirrorEndpoint::new("m3-backup", "https://m3.sexos.org", 10));
        pool.add_mirror(MirrorEndpoint::new("m1-primary", "https://m1.sexos.org", 1));
        pool.add_mirror(MirrorEndpoint::new("m2-timeout", "https://m2.sexos.org", 5));

        let verified = pool
            .fetch_verified_blob("packages/silk-2.0.0.sexpkg", expected, |mirror, _path| {
                match mirror.id.as_str() {
                    "m1-primary" => Ok(corrupt_blob.clone()),
                    "m2-timeout" => Err(MirrorFetchError::Timeout),
                    "m3-backup" => Ok(good_blob.clone()),
                    _ => unreachable!(),
                }
            })
            .expect("must fail over cleanly to m3-backup");

        assert_eq!(verified.mirror_id, "m3-backup");
        assert_eq!(verified.digest, expected);
        assert_eq!(verified.payload, good_blob);
        assert_eq!(
            verified.attempts,
            vec![
                MirrorAttempt {
                    mirror_id: "m1-primary".to_string(),
                    outcome: MirrorAttemptOutcome::DigestMismatch {
                        actual: corrupt_digest,
                    },
                },
                MirrorAttempt {
                    mirror_id: "m2-timeout".to_string(),
                    outcome: MirrorAttemptOutcome::TimedOut,
                },
                MirrorAttempt {
                    mirror_id: "m3-backup".to_string(),
                    outcome: MirrorAttemptOutcome::Verified,
                },
            ]
        );

        // m1-primary MUST be immediately quarantined with exact expected/actual digests.
        let m1 = pool.get("m1-primary").unwrap();
        assert!(m1.is_quarantined());
        assert!(!m1.is_available());
        assert_eq!(m1.hash_mismatch_count, 1);
        assert_eq!(
            m1.status,
            MirrorStatus::Quarantined {
                reason: QuarantineReason::DigestMismatch {
                    expected,
                    actual: corrupt_digest,
                }
            }
        );

        // Subsequent fetch MUST skip quarantined m1-primary completely.
        let mut contacted_m1 = false;
        let second = pool
            .fetch_verified_blob("packages/silk-2.0.0.sexpkg", expected, |mirror, _path| {
                if mirror.id == "m1-primary" {
                    contacted_m1 = true;
                }
                Ok(good_blob.clone())
            })
            .expect("second fetch should succeed without contacting quarantined mirror");
        assert!(!contacted_m1, "quarantined mirror must never be contacted");
        assert_eq!(second.mirror_id, "m2-timeout");
    }

    // 2. If all mirrors serve corrupted payloads, all become quarantined and next fetch returns AllMirrorsQuarantined.
    let mut poisoned = good_blob.clone();
    poisoned[0] ^= 0x01;
    let mut pool = RegistryMirrorPool::new();
    pool.add_mirror(MirrorEndpoint::new("a", "https://a.example", 1));
    pool.add_mirror(MirrorEndpoint::new("b", "https://b.example", 2));

    let err1 = pool.fetch_verified_blob("packages/x.sexpkg", expected, |_, _| Ok(poisoned.clone()));
    assert!(matches!(err1, Err(MirrorPoolError::AllMirrorsExhausted { .. })));
    assert_eq!(pool.quarantined_mirrors().len(), 2);

    let err2 = pool.fetch_verified_blob("packages/x.sexpkg", expected, |_, _| Ok(good_blob.clone()));
    assert_eq!(err2, Err(MirrorPoolError::AllMirrorsQuarantined));
}

#[test]
fn proof_registry_mirror_semver_dependency_cycle_refusal() {
    use registry_mirror::{
        sha256, DependencySpec, PackageManifest, RegistryIndex, ResolveError, SemVer,
    };

    let dummy_sha = sha256(b"cycle-pkg");

    // 1. Self-loop: a -> a.
    {
        let mut idx = RegistryIndex::new();
        idx.publish(
            PackageManifest::new("a", SemVer::new(1, 0, 0), dummy_sha)
                .with_dep(DependencySpec::parse("a", "^1.0.0").unwrap()),
        );
        let err = idx
            .resolve(&[DependencySpec::parse("a", "^1.0.0").unwrap()])
            .unwrap_err();
        match err {
            ResolveError::CycleDetected { cycle } => {
                assert_eq!(cycle, vec!["a", "a"]);
            }
            other => panic!("expected CycleDetected for self-loop, got {other:?}"),
        }
    }

    // 2. Arbitrary-length cycles: lengths 2, 3, and 5.
    for &cycle_len in &[2usize, 3, 5] {
        let mut idx = RegistryIndex::new();
        for i in 0..cycle_len {
            let name = format!("pkg-{i}");
            let next = format!("pkg-{}", (i + 1) % cycle_len);
            idx.publish(
                PackageManifest::new(name, SemVer::new(1, 0, 0), dummy_sha)
                    .with_dep(DependencySpec::parse(next, "^1.0.0").unwrap()),
            );
        }
        let err = idx
            .resolve(&[DependencySpec::parse("pkg-0", "^1.0.0").unwrap()])
            .unwrap_err();
        match err {
            ResolveError::CycleDetected { cycle } => {
                assert_eq!(cycle.first(), cycle.last());
                assert_eq!(cycle.len(), cycle_len + 1);
            }
            other => panic!("expected CycleDetected for len {cycle_len}, got {other:?}"),
        }
    }

    // 3. Cycle reachable through a non-cyclic root prefix: app -> x -> y -> z -> x.
    {
        let mut idx = RegistryIndex::new();
        idx.publish(
            PackageManifest::new("app", SemVer::new(1, 0, 0), dummy_sha)
                .with_dep(DependencySpec::parse("x", "^1.0.0").unwrap()),
        );
        idx.publish(
            PackageManifest::new("x", SemVer::new(1, 0, 0), dummy_sha)
                .with_dep(DependencySpec::parse("y", "^1.0.0").unwrap()),
        );
        idx.publish(
            PackageManifest::new("y", SemVer::new(1, 0, 0), dummy_sha)
                .with_dep(DependencySpec::parse("z", "^1.0.0").unwrap()),
        );
        idx.publish(
            PackageManifest::new("z", SemVer::new(1, 0, 0), dummy_sha)
                .with_dep(DependencySpec::parse("x", "^1.0.0").unwrap()),
        );
        let err = idx
            .resolve(&[DependencySpec::parse("app", "^1.0.0").unwrap()])
            .unwrap_err();
        match err {
            ResolveError::CycleDetected { cycle } => {
                assert_eq!(cycle.first(), cycle.last());
                assert_eq!(cycle.len(), 4);
                assert!(!cycle.iter().any(|n| n == "app"));
            }
            other => panic!("expected CycleDetected for deep cycle, got {other:?}"),
        }
    }

    // 4. Unsatisfiable diamond dependency returns DiamondConflict (never silently picks mismatch).
    {
        let mut idx = RegistryIndex::new();
        idx.publish(
            PackageManifest::new("root-app", SemVer::new(1, 0, 0), dummy_sha)
                .with_dep(DependencySpec::parse("left", "^1.0.0").unwrap())
                .with_dep(DependencySpec::parse("right", "^1.0.0").unwrap()),
        );
        idx.publish(
            PackageManifest::new("left", SemVer::new(1, 0, 0), dummy_sha)
                .with_dep(DependencySpec::parse("shared", "^1.0.0").unwrap()),
        );
        idx.publish(
            PackageManifest::new("right", SemVer::new(1, 0, 0), dummy_sha)
                .with_dep(DependencySpec::parse("shared", "^2.0.0").unwrap()),
        );
        idx.publish(PackageManifest::new("shared", SemVer::new(1, 5, 0), dummy_sha));
        idx.publish(PackageManifest::new("shared", SemVer::new(2, 0, 0), dummy_sha));

        let err = idx
            .resolve(&[DependencySpec::parse("root-app", "^1.0.0").unwrap()])
            .unwrap_err();
        assert!(matches!(err, ResolveError::DiamondConflict { ref name, .. } if name == "shared"));
    }
}

#[test]
fn proof_registry_mirror_airgap_bundle_sha256_tamper_rejection() {
    use alloc::collections::BTreeMap;
    use registry_mirror::{
        sha256, AirGapBundle, AirGapError, DependencySpec, PackageManifest, RegistryIndex, SemVer,
    };

    let blob_core = b"SEXPKG01-core-runtime-binary-v1.2.3".to_vec();
    let blob_app = b"SEXPKG01-silk-shell-binary-v2.0.0".to_vec();
    let sha_core = sha256(&blob_core);
    let sha_app = sha256(&blob_app);

    let mut idx = RegistryIndex::new();
    idx.publish(PackageManifest::new("core", SemVer::new(1, 2, 3), sha_core));
    idx.publish(
        PackageManifest::new("silk-shell", SemVer::new(2, 0, 0), sha_app)
            .with_dep(DependencySpec::parse("core", "^1.2.0").unwrap()),
    );

    let lockfile = idx
        .resolve(&[DependencySpec::parse("silk-shell", "^2.0.0").unwrap()])
        .unwrap();
    assert!(lockfile.verify_integrity());

    let mut blobs = BTreeMap::new();
    blobs.insert("core".to_string(), blob_core.clone());
    blobs.insert("silk-shell".to_string(), blob_app.clone());

    let bundle = AirGapBundle::export(lockfile, &blobs).unwrap();
    assert_eq!(bundle.verify(), Ok(()));
    let wire = bundle.to_bytes();

    // Clean roundtrip & store import.
    let imported = AirGapBundle::from_bytes(&wire).unwrap();
    assert_eq!(imported, bundle);
    let store = imported.import_into_store().unwrap();
    assert_eq!(store.get(&sha_core), Some(&blob_core));
    assert_eq!(store.get(&sha_app), Some(&blob_app));

    // 1. Exhaustive single-bit flip at EVERY byte offset in the serialized AirGapBundle.
    for byte_idx in 0..wire.len() {
        let mut tampered = wire.clone();
        tampered[byte_idx] ^= 1u8 << (byte_idx % 8);
        let res = AirGapBundle::from_bytes(&tampered);
        if byte_idx < 8 {
            assert_eq!(
                res,
                Err(AirGapError::InvalidMagic),
                "magic corruption at byte {byte_idx} must return InvalidMagic"
            );
        } else {
            assert!(
                matches!(res, Err(AirGapError::BundleDigestMismatch { .. })),
                "tamper at byte {byte_idx} must return BundleDigestMismatch, got {res:?}"
            );
        }
    }

    // 2. Attacker mutates a blob byte AND recomputes the outer bundle SHA-256 trailer:
    //    inner per-package SHA-256 check MUST still reject with BlobDigestMismatch!
    {
        let mut forged_bundle = bundle.clone();
        forged_bundle.blobs.get_mut("core").unwrap()[0] ^= 0x80;
        let mut forged_wire = forged_bundle.to_bytes();
        let body_len = forged_wire.len() - 32;
        let new_trailer = sha256(&forged_wire[..body_len]);
        forged_wire[body_len..].copy_from_slice(&new_trailer);

        assert!(matches!(
            AirGapBundle::from_bytes(&forged_wire),
            Err(AirGapError::BlobDigestMismatch { ref package, .. }) if package == "core"
        ));
    }

    // 3. In-memory lockfile metadata tampering fails verify() and import_into_store().
    {
        let mut forged = bundle.clone();
        forged.lockfile.packages[0].version.patch += 1;
        assert_eq!(forged.verify(), Err(AirGapError::LockfileIntegrityFailed));
        assert_eq!(
            forged.import_into_store(),
            Err(AirGapError::LockfileIntegrityFailed)
        );
    }

    // 4. Truncation and trailing-byte injection are both refused.
    assert_eq!(
        AirGapBundle::from_bytes(&wire[..wire.len() - 1]),
        Err(AirGapError::BundleDigestMismatch {
            expected: {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(&wire[wire.len() - 33..wire.len() - 1]);
                arr
            },
            actual: sha256(&wire[..wire.len() - 33]),
        })
    );
    assert_eq!(AirGapBundle::from_bytes(&wire[..40]), Err(AirGapError::Truncated));
}

// ============================================================================
// Proof Group 5: Patchwork Signed A/B OTA (`servers/patchwork/src/ota_delta_server.rs`)
// ============================================================================

fn ota_test_key(id: &str, seed: u8) -> ota_delta_server::TrustedOtaKey {
    let mut mat = [0u8; 32];
    for (i, b) in mat.iter_mut().enumerate() {
        *b = seed.wrapping_mul(31).wrapping_add(i as u8);
    }
    ota_delta_server::TrustedOtaKey::active(id, mat, None)
}

fn ota_test_image(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| ((i as u32).wrapping_mul(41).wrapping_add(seed as u32) & 0xFF) as u8)
        .collect()
}

#[test]
fn proof_ota_delta_server_strict_monotonic_anti_rollback_epoch_refusal() {
    use ota_delta_server::{
        sha256, BootOutcome, BootSlot, DeltaChunkPlan, OtaChannel, OtaError, OtaFeedClient,
        SignedOtaManifest, SlotState,
    };

    let img_v10 = ota_test_image(8192, 0x10);
    let img_v20 = ota_test_image(8192, 0x20);
    let img_v35 = ota_test_image(8192, 0x35);

    let k1 = ota_test_key("rel-k1", 1);
    let k2 = ota_test_key("rel-k2", 2);
    let k3 = ota_test_key("rel-k3", 3);

    let mut client = OtaFeedClient::new(OtaChannel::Stable, 10, sha256(&img_v10))
        .with_signature_threshold(2)
        .unwrap();
    client.add_trusted_key(k1.clone()).unwrap();
    client.add_trusted_key(k2.clone()).unwrap();
    client.add_trusted_key(k3.clone()).unwrap();

    // 1. Every epoch strictly below current_epoch (10) MUST be refused.
    let plan_10_to_20 = DeltaChunkPlan::from_images(&img_v10, &img_v20, 2048);
    for stale_epoch in [0u64, 1, 5, 9] {
        let mut m =
            SignedOtaManifest::from_plan("2026.12.0", OtaChannel::Stable, stale_epoch, &plan_10_to_20);
        m.sign_with(&k1.key_id, &k1.key_material);
        m.sign_with(&k2.key_id, &k2.key_material);

        assert_eq!(
            client.verify_manifest(&m),
            Err(OtaError::RollbackEpochRefused {
                current_epoch: 10,
                manifest_epoch: stale_epoch,
            })
        );
        assert_eq!(
            client.stage_hotswap_delta(&m, &plan_10_to_20, &img_v10),
            Err(OtaError::RollbackEpochRefused {
                current_epoch: 10,
                manifest_epoch: stale_epoch,
            })
        );
        assert_eq!(client.health().active_slot(), BootSlot::SlotA);
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::Unbootable
        );
    }

    // 2. Stage & promote valid epoch 20 onto SlotB -> latches current_epoch == 20.
    let mut m20 = SignedOtaManifest::from_plan("2026.12.20", OtaChannel::Stable, 20, &plan_10_to_20);
    m20.sign_with(&k1.key_id, &k1.key_material);
    m20.sign_with(&k3.key_id, &k3.key_material);
    let staged_b = client
        .stage_hotswap_delta(&m20, &plan_10_to_20, &img_v10)
        .unwrap();
    assert_eq!(staged_b.target_slot, BootSlot::SlotB);
    assert_eq!(client.current_epoch(), 10); // not latched before health check!

    assert_eq!(
        client.confirm_boot_health(),
        Ok(BootOutcome::PromotedHealthy {
            slot: BootSlot::SlotB,
            security_epoch: 20,
        })
    );
    assert_eq!(client.current_epoch(), 20);

    // 3. Replaying epoch 10 or attempting epoch 19 is now permanently refused.
    let plan_20_to_35 = DeltaChunkPlan::from_images(&img_v20, &img_v35, 2048);
    for downgrade in [0u64, 10, 19] {
        let mut m_down =
            SignedOtaManifest::from_plan("2026.12.19", OtaChannel::Stable, downgrade, &plan_20_to_35);
        m_down.sign_with(&k2.key_id, &k2.key_material);
        m_down.sign_with(&k3.key_id, &k3.key_material);
        assert_eq!(
            client.stage_hotswap_delta(&m_down, &plan_20_to_35, &img_v20),
            Err(OtaError::RollbackEpochRefused {
                current_epoch: 20,
                manifest_epoch: downgrade,
            })
        );
    }
    // Direct SlotHealthController floor check also refuses epoch < 20.
    assert_eq!(
        client.health_mut().mark_standby_bootable(19, sha256(&img_v35)),
        Err(OtaError::RollbackEpochRefused {
            current_epoch: 20,
            manifest_epoch: 19,
        })
    );

    // 4. Advance alternatingly back to SlotA at epoch 35 and verify monotonicity latches to 35.
    let mut m35 = SignedOtaManifest::from_plan("2026.12.35", OtaChannel::Stable, 35, &plan_20_to_35);
    m35.sign_with(&k1.key_id, &k1.key_material);
    m35.sign_with(&k2.key_id, &k2.key_material);
    let staged_a = client
        .stage_hotswap_delta(&m35, &plan_20_to_35, &img_v20)
        .unwrap();
    assert_eq!(staged_a.target_slot, BootSlot::SlotA);
    client.confirm_boot_health().unwrap();
    assert_eq!(client.current_epoch(), 35);

    let mut m34 = SignedOtaManifest::from_plan("2026.12.34", OtaChannel::Stable, 34, &plan_20_to_35);
    m34.sign_with(&k1.key_id, &k1.key_material);
    m34.sign_with(&k2.key_id, &k2.key_material);
    assert_eq!(
        client.verify_manifest(&m34),
        Err(OtaError::RollbackEpochRefused {
            current_epoch: 35,
            manifest_epoch: 34,
        })
    );
}

#[test]
fn proof_ota_delta_server_tampered_manifest_and_chunk_leaves_slot_b_unbootable() {
    use ota_delta_server::{
        sha256, BootSlot, DeltaChunk, DeltaChunkPlan, OtaChannel, OtaError, OtaFeedClient,
        SignedOtaManifest, SlotState,
    };

    let slot_a = ota_test_image(12_288, 0xA1);
    let mut target = slot_a.clone();
    // Keep first 4 KiB identical (CopyFromSlotA) and mutate middle 4 KiB (PatchDeltaBytes).
    for b in &mut target[4096..8192] {
        *b ^= 0x3C;
    }

    let plan = DeltaChunkPlan::from_images(&slot_a, &target, 4096);
    assert!(plan
        .chunks
        .iter()
        .any(|c| matches!(c, DeltaChunk::CopyFromSlotA { .. })));
    assert!(plan
        .chunks
        .iter()
        .any(|c| matches!(c, DeltaChunk::PatchDeltaBytes { .. })));

    let k1 = ota_test_key("rel-a", 11);
    let k2 = ota_test_key("rel-b", 22);

    let mut client = OtaFeedClient::new(OtaChannel::Stable, 10, sha256(&slot_a))
        .with_signature_threshold(2)
        .unwrap();
    client.add_trusted_key(k1.clone()).unwrap();
    client.add_trusted_key(k2.clone()).unwrap();

    let mut base_manifest = SignedOtaManifest::from_plan("2026.12.9", OtaChannel::Stable, 15, &plan);
    base_manifest.sign_with(&k1.key_id, &k1.key_material);
    base_manifest.sign_with(&k2.key_id, &k2.key_material);

    let assert_slot_b_untouched = |c: &OtaFeedClient| {
        assert_eq!(c.health().active_slot(), BootSlot::SlotA);
        assert_eq!(c.health().slot_meta(BootSlot::SlotA).state, SlotState::Healthy);
        assert_eq!(
            c.health().slot_meta(BootSlot::SlotB).state,
            SlotState::Unbootable
        );
    };

    // 1. Single-bit flip in EVERY byte of signature tag 0.
    for byte_idx in 0..32 {
        let mut m = base_manifest.clone();
        m.signatures[0].tag[byte_idx] ^= 1u8 << (byte_idx % 8);
        assert_eq!(
            client.stage_hotswap_delta(&m, &plan, &slot_a),
            Err(OtaError::InvalidSignature {
                key_id: k1.key_id.clone(),
            })
        );
        assert_slot_b_untouched(&client);
    }

    // 2. Post-signing manifest field tampering (version, epoch, target hash, plan hash, channel).
    {
        let mut m = base_manifest.clone();
        m.version.push_str("-evil");
        assert!(matches!(
            client.stage_hotswap_delta(&m, &plan, &slot_a),
            Err(OtaError::InvalidSignature { .. })
        ));
        assert_slot_b_untouched(&client);
    }
    {
        let mut m = base_manifest.clone();
        m.security_epoch = 16;
        assert!(matches!(
            client.stage_hotswap_delta(&m, &plan, &slot_a),
            Err(OtaError::InvalidSignature { .. })
        ));
        assert_slot_b_untouched(&client);
    }
    {
        let mut m = base_manifest.clone();
        m.channel = OtaChannel::Canary;
        assert_eq!(
            client.stage_hotswap_delta(&m, &plan, &slot_a),
            Err(OtaError::ChannelMismatch {
                expected: OtaChannel::Stable,
                actual: OtaChannel::Canary,
            })
        );
        assert_slot_b_untouched(&client);
    }

    // 3. Single-bit flip in PatchDeltaBytes payload without re-signing manifest -> PlanDigestMismatch.
    let mut tampered_chunk_plan = plan.clone();
    for c in &mut tampered_chunk_plan.chunks {
        if let DeltaChunk::PatchDeltaBytes { data, .. } = c {
            data[17] ^= 0x01;
            break;
        }
    }
    assert!(matches!(
        client.stage_hotswap_delta(&base_manifest, &tampered_chunk_plan, &slot_a),
        Err(OtaError::PlanDigestMismatch { .. })
    ));
    assert_slot_b_untouched(&client);

    // 4. Even if re-signed over the tampered chunk, per-chunk SHA-256 catches it -> ChunkHashMismatch.
    {
        let mut m = SignedOtaManifest::from_plan(
            "2026.12.9",
            OtaChannel::Stable,
            15,
            &tampered_chunk_plan,
        );
        m.sign_with(&k1.key_id, &k1.key_material);
        m.sign_with(&k2.key_id, &k2.key_material);
        assert!(matches!(
            client.stage_hotswap_delta(&m, &tampered_chunk_plan, &slot_a),
            Err(OtaError::ChunkHashMismatch { .. })
        ));
        assert_slot_b_untouched(&client);
    }

    // 5. Re-signed plan with matching per-chunk SHA-256 but mismatched final target image SHA-256 -> TargetHashMismatch.
    {
        let mut bad_target_plan = tampered_chunk_plan.clone();
        for c in &mut bad_target_plan.chunks {
            if let DeltaChunk::PatchDeltaBytes { data, chunk_sha256 } = c {
                *chunk_sha256 = sha256(data);
            }
        }
        let mut m = SignedOtaManifest::from_plan(
            "2026.12.9",
            OtaChannel::Stable,
            15,
            &bad_target_plan,
        );
        m.sign_with(&k1.key_id, &k1.key_material);
        m.sign_with(&k2.key_id, &k2.key_material);
        assert!(matches!(
            client.stage_hotswap_delta(&m, &bad_target_plan, &slot_a),
            Err(OtaError::TargetHashMismatch { .. })
        ));
        assert_slot_b_untouched(&client);
    }

    // 6. Out-of-bounds CopyFromSlotA range -> ChunkOutOfBounds, SlotB still Unbootable.
    {
        let mut oob_plan = plan.clone();
        oob_plan.chunks[0] = DeltaChunk::CopyFromSlotA {
            src_offset: slot_a.len() as u64,
            len: 64,
        };
        let mut m = SignedOtaManifest::from_plan("2026.12.9", OtaChannel::Stable, 15, &oob_plan);
        m.sign_with(&k1.key_id, &k1.key_material);
        m.sign_with(&k2.key_id, &k2.key_material);
        assert!(matches!(
            client.stage_hotswap_delta(&m, &oob_plan, &slot_a),
            Err(OtaError::ChunkOutOfBounds { .. })
        ));
        assert_slot_b_untouched(&client);
    }

    // 7. Corrupted active slot_a image -> SourceHashMismatch, SlotB still Unbootable.
    {
        let mut bad_slot_a = slot_a.clone();
        bad_slot_a[0] ^= 0xFF;
        assert!(matches!(
            client.stage_hotswap_delta(&base_manifest, &plan, &bad_slot_a),
            Err(OtaError::SourceHashMismatch { .. })
        ));
        assert_slot_b_untouched(&client);
    }
}

#[test]
fn proof_ota_delta_server_three_failure_automatic_rollback_to_slot_a() {
    use ota_delta_server::{
        sha256, BootOutcome, BootSlot, DeltaChunkPlan, OtaChannel, OtaFeedClient,
        SignedOtaManifest, SlotState, DEFAULT_MAX_BOOT_ATTEMPTS,
    };

    let slot_a_img = ota_test_image(8192, 0x0A);
    let buggy_b_img = ota_test_image(8192, 0xBB);
    let fixed_b_img = ota_test_image(8192, 0xCC);

    let key = ota_test_key("rel-primary", 77);
    let mut client = OtaFeedClient::new(OtaChannel::Stable, 10, sha256(&slot_a_img));
    client.add_trusted_key(key.clone()).unwrap();
    assert_eq!(client.health().max_boot_attempts(), DEFAULT_MAX_BOOT_ATTEMPTS);
    assert_eq!(DEFAULT_MAX_BOOT_ATTEMPTS, 3);

    // Stage buggy epoch-20 image into SlotB.
    let plan_buggy = DeltaChunkPlan::from_images(&slot_a_img, &buggy_b_img, 2048);
    let mut m_buggy = SignedOtaManifest::from_plan("2026.12.20-rc1", OtaChannel::Stable, 20, &plan_buggy);
    m_buggy.sign_with(&key.key_id, &key.key_material);

    let staged = client
        .stage_hotswap_delta(&m_buggy, &plan_buggy, &slot_a_img)
        .unwrap();
    assert_eq!(staged.target_slot, BootSlot::SlotB);
    assert_eq!(client.health().active_slot(), BootSlot::SlotB);
    assert_eq!(
        client.health().slot_meta(BootSlot::SlotB).state,
        SlotState::StagedUnverified
    );
    assert_eq!(client.current_epoch(), 10);

    // Failure 1 of 3: stays on SlotB, attempts == 1.
    assert_eq!(
        client.record_boot_failure(),
        Ok(BootOutcome::BootAttemptRecorded {
            slot: BootSlot::SlotB,
            attempts: 1,
            max_attempts: 3,
        })
    );
    assert_eq!(client.health().active_slot(), BootSlot::SlotB);

    // Failure 2 of 3: stays on SlotB, attempts == 2.
    assert_eq!(
        client.record_boot_failure(),
        Ok(BootOutcome::BootAttemptRecorded {
            slot: BootSlot::SlotB,
            attempts: 2,
            max_attempts: 3,
        })
    );
    assert_eq!(client.health().active_slot(), BootSlot::SlotB);

    // Failure 3 of 3: AUTOMATIC ROLLBACK to SlotA!
    assert_eq!(
        client.record_boot_failure(),
        Ok(BootOutcome::RolledBack {
            failed_slot: BootSlot::SlotB,
            fallback_slot: BootSlot::SlotA,
            fallback_epoch: 10,
        })
    );

    // Post-rollback invariants:
    assert_eq!(client.health().active_slot(), BootSlot::SlotA);
    assert_eq!(
        client.health().slot_meta(BootSlot::SlotA).state,
        SlotState::Healthy
    );
    assert_eq!(
        client.health().slot_meta(BootSlot::SlotA).security_epoch,
        10
    );
    assert_eq!(
        client.health().slot_meta(BootSlot::SlotB).state,
        SlotState::Unbootable
    );
    assert_eq!(client.health().slot_meta(BootSlot::SlotB).boot_attempts, 3);
    assert_eq!(client.current_epoch(), 10);

    // Recovery proof: stage a fixed epoch-21 update onto SlotB, tolerate 2 transient failures,
    // then pass health-check on attempt 3 -> promotes SlotB to Healthy and latches epoch 21.
    let plan_fixed = DeltaChunkPlan::from_images(&slot_a_img, &fixed_b_img, 2048);
    let mut m_fixed = SignedOtaManifest::from_plan("2026.12.21", OtaChannel::Stable, 21, &plan_fixed);
    m_fixed.sign_with(&key.key_id, &key.key_material);

    let staged_fixed = client
        .stage_hotswap_delta(&m_fixed, &plan_fixed, &slot_a_img)
        .unwrap();
    assert_eq!(staged_fixed.target_slot, BootSlot::SlotB);

    assert!(matches!(
        client.record_boot_failure(),
        Ok(BootOutcome::BootAttemptRecorded { attempts: 1, .. })
    ));
    assert!(matches!(
        client.record_boot_failure(),
        Ok(BootOutcome::BootAttemptRecorded { attempts: 2, .. })
    ));

    assert_eq!(
        client.confirm_boot_health(),
        Ok(BootOutcome::PromotedHealthy {
            slot: BootSlot::SlotB,
            security_epoch: 21,
        })
    );
    assert_eq!(client.health().active_slot(), BootSlot::SlotB);
    assert_eq!(
        client.health().slot_meta(BootSlot::SlotB).state,
        SlotState::Healthy
    );
    assert_eq!(client.health().slot_meta(BootSlot::SlotB).boot_attempts, 0);
    assert_eq!(client.current_epoch(), 21);
}
