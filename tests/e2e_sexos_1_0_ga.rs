// SPDX-License-Identifier: GPL-3.0-only
//! Full-OS SexOS 1.0 GA End-to-End Integration Proof Suite (Wave 39 Lane 7).
//!
//! Imports real Wave 37–38 production modules directly via `#[path = "../..."]`
//! and proves cross-subsystem end-to-end lifecycles covering:
//! 1. ARM64 QEMU `virt` DTB boot -> 4-level W^X MMU -> GICv3 + 240 Hz Generic Timer -> VirtIO-Blk MMIO v2
//! 2. Signed A/B `hotswap` delta OTA -> SHA-256 verification -> 3-failure auto-rollback -> epoch+1 promotion
//! 3. Multi-mirror quarantine & failover -> deterministic SemVer lockfile -> `AirGapBundle` -> Store Collar `graft`/`prune`
//! 4. `SXCD` v1 PKU crash capture -> CRC-32 verification -> fault classification -> privacy-sanitized report
//! 5. Closed-loop cross-subsystem incident recovery and full SexOS 1.0 GA lifecycle proof.

extern crate alloc;

#[allow(dead_code)]
#[path = "../crates/sex-arch-aarch64/src/dtb_boot.rs"]
mod dtb_boot;

#[allow(dead_code)]
#[path = "../crates/sex-arch-aarch64/src/paging_mmu.rs"]
mod paging_mmu;

#[allow(dead_code)]
#[path = "../crates/sex-arch-aarch64/src/gicv3_timer.rs"]
mod gicv3_timer;

#[allow(dead_code)]
#[path = "../crates/sex-arch-aarch64/src/virtio_mmio.rs"]
mod virtio_mmio;

#[allow(dead_code)]
#[path = "../servers/patchwork/src/ota_delta_server.rs"]
mod ota_delta_server;

#[allow(dead_code)]
#[path = "../crates/sex-pkg/src/registry_mirror.rs"]
mod registry_mirror;

#[allow(dead_code)]
#[path = "../apps/store/src/sbom_store_ui.rs"]
mod sbom_store_ui;

#[allow(dead_code)]
#[path = "../apps/spindle/src/crash_dump_analyzer.rs"]
mod crash_dump_analyzer;

#[cfg(test)]
mod ga_e2e_proofs {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::crash_dump_analyzer::{
        sanitize_crash_report, walk_frame_pointers, CrashDump, CrashDumpError, FaultClassification,
        ModuleSymbol, X86_64RegisterFrame, MAX_FRAMES, PF_ERR_ID, PF_ERR_PK, PF_ERR_PRESENT,
        PF_ERR_USER, PF_ERR_WRITE, VECTOR_DIVIDE_ERROR, VECTOR_GENERAL_PROTECTION,
        VECTOR_KERNEL_PANIC, VECTOR_PAGE_FAULT,
    };
    use crate::dtb_boot::{Aarch64BootInfo, FdtBuilder, FdtTree, FDT_MAGIC};
    use crate::gicv3_timer::{
        ArchTimer, GicV3, Sgi1r, TimerFreqHz, VsyncPacer240Hz, INTID_NON_SECURE_PHYS_TIMER,
        INTID_SPURIOUS,
    };
    use crate::ota_delta_server::{
        sha256 as ota_sha256, BootOutcome, BootSlot, DeltaChunk, DeltaChunkPlan, OtaChannel,
        OtaError, OtaFeedClient, SignedOtaManifest, SlotState, TrustedOtaKey,
    };
    use crate::paging_mmu::{
        Aarch64AddressSpace, AccessPerms, Asid, MapError, MapFlags, MemoryAttrIdx, Shareability,
        TlbiOp,
    };
    use crate::registry_mirror::{
        hex_encode, sha256 as pkg_sha256, AirGapBundle, AirGapError, DependencySpec,
        MirrorAttemptOutcome, MirrorEndpoint, MirrorFetchError, MirrorStatus, PackageManifest,
        QuarantineReason, RegistryIndex, RegistryMirrorPool, SemVer,
    };
    use crate::sbom_store_ui::{
        AdvisorySeverity, CollarCapability, PackageListing, SbomBadge, SignatureStatus,
        StoreAction, StoreSbomUi, StoreUiError,
    };
    use crate::virtio_mmio::{
        MmioBus, SplitVirtqueue, VirtioBlkRequest, VirtioDeviceId, VirtioInitState,
        VirtioMmioTransport, VirtqPhysicalAddrs, IRQ_USED_BUFFER_NOTIFICATION, REG_CONFIG_GENERATION,
        REG_DEVICE_FEATURES, REG_DEVICE_FEATURES_SEL, REG_DEVICE_ID, REG_DRIVER_FEATURES,
        REG_DRIVER_FEATURES_SEL, REG_INTERRUPT_ACK, REG_INTERRUPT_STATUS, REG_MAGIC_VALUE,
        REG_QUEUE_DESC_HIGH, REG_QUEUE_DESC_LOW, REG_QUEUE_DEVICE_HIGH, REG_QUEUE_DEVICE_LOW,
        REG_QUEUE_DRIVER_HIGH, REG_QUEUE_DRIVER_LOW, REG_QUEUE_NOTIFY, REG_QUEUE_NUM,
        REG_QUEUE_NUM_MAX, REG_QUEUE_READY, REG_QUEUE_SEL, REG_STATUS, REG_VENDOR_ID, REG_VERSION,
        VIRTIO_BLK_SECTOR_SIZE, VIRTIO_F_VERSION_1, VIRTIO_MMIO_MAGIC, VIRTIO_MMIO_VERSION_MODERN,
    };

    // =========================================================================
    // Shared E2E Helpers
    // =========================================================================

    /// Minimal in-memory VirtIO MMIO v2 mock bus for E2E transport negotiation.
    struct MockVirtioMmioBus {
        device_id: u32,
        vendor_id: u32,
        device_features: u64,
        driver_features: u64,
        dev_feat_sel: u32,
        drv_feat_sel: u32,
        queue_sel: u32,
        queue_num_max: u32,
        queue_num: u32,
        queue_ready: u32,
        desc_lo: u32,
        desc_hi: u32,
        drv_lo: u32,
        drv_hi: u32,
        dev_lo: u32,
        dev_hi: u32,
        status: u32,
        irq_status: u32,
        notify_count: u32,
    }

    impl MockVirtioMmioBus {
        fn new_blk(device_features: u64) -> Self {
            Self {
                device_id: VirtioDeviceId::Block.as_u32(),
                vendor_id: 0x554D_4551, // "QEMU"
                device_features,
                driver_features: 0,
                dev_feat_sel: 0,
                drv_feat_sel: 0,
                queue_sel: 0,
                queue_num_max: 256,
                queue_num: 0,
                queue_ready: 0,
                desc_lo: 0,
                desc_hi: 0,
                drv_lo: 0,
                drv_hi: 0,
                dev_lo: 0,
                dev_hi: 0,
                status: 0,
                irq_status: 0,
                notify_count: 0,
            }
        }

        fn raise_used_irq(&mut self) {
            self.irq_status |= IRQ_USED_BUFFER_NOTIFICATION;
        }
    }

    impl MmioBus for MockVirtioMmioBus {
        fn read32(&self, offset: u32) -> u32 {
            match offset {
                REG_MAGIC_VALUE => VIRTIO_MMIO_MAGIC,
                REG_VERSION => VIRTIO_MMIO_VERSION_MODERN,
                REG_DEVICE_ID => self.device_id,
                REG_VENDOR_ID => self.vendor_id,
                REG_DEVICE_FEATURES => {
                    if self.dev_feat_sel == 0 {
                        self.device_features as u32
                    } else {
                        (self.device_features >> 32) as u32
                    }
                }
                REG_QUEUE_NUM_MAX => self.queue_num_max,
                REG_QUEUE_READY => self.queue_ready,
                REG_INTERRUPT_STATUS => self.irq_status,
                REG_STATUS => self.status,
                REG_CONFIG_GENERATION => 1,
                _ => 0,
            }
        }

        fn write32(&mut self, offset: u32, value: u32) {
            match offset {
                REG_DEVICE_FEATURES_SEL => self.dev_feat_sel = value,
                REG_DRIVER_FEATURES_SEL => self.drv_feat_sel = value,
                REG_DRIVER_FEATURES => {
                    if self.drv_feat_sel == 0 {
                        self.driver_features =
                            (self.driver_features & 0xFFFF_FFFF_0000_0000) | (value as u64);
                    } else {
                        self.driver_features =
                            (self.driver_features & 0x0000_0000_FFFF_FFFF) | ((value as u64) << 32);
                    }
                }
                REG_QUEUE_SEL => self.queue_sel = value,
                REG_QUEUE_NUM => self.queue_num = value,
                REG_QUEUE_READY => self.queue_ready = value,
                REG_QUEUE_NOTIFY => self.notify_count += 1,
                REG_INTERRUPT_ACK => self.irq_status &= !value,
                REG_STATUS => {
                    if value == 0 {
                        self.status = 0;
                        self.queue_ready = 0;
                        self.irq_status = 0;
                    } else {
                        self.status = value;
                    }
                }
                REG_QUEUE_DESC_LOW => self.desc_lo = value,
                REG_QUEUE_DESC_HIGH => self.desc_hi = value,
                REG_QUEUE_DRIVER_LOW => self.drv_lo = value,
                REG_QUEUE_DRIVER_HIGH => self.drv_hi = value,
                REG_QUEUE_DEVICE_LOW => self.dev_lo = value,
                REG_QUEUE_DEVICE_HIGH => self.dev_hi = value,
                _ => {}
            }
        }
    }

    /// Synthesizes a realistic QEMU `virt` AArch64 DTB with 4 CPUs, 2 GiB RAM,
    /// GICv3, PL011 UART, and 3 VirtIO MMIO slots (SPIs 48, 49, 50).
    fn build_qemu_virt_dtb() -> Vec<u8> {
        let mut b = FdtBuilder::new();
        b.boot_cpuid_phys(0);
        b.add_mem_reservation(0x4000_0000, 0x0001_0000);

        b.begin_node("")
            .prop_str("compatible", "linux,dummy-virt")
            .prop_u32("#address-cells", 2)
            .prop_u32("#size-cells", 2);

        b.begin_node("chosen")
            .prop_str("bootargs", "sexos.ga=1.0 console=ttyAMA0")
            .prop_str("stdout-path", "/pl011@9000000")
            .end_node();

        b.begin_node("memory@40000000")
            .prop_str("device_type", "memory")
            .prop_reg(&[(0x4000_0000, 0x8000_0000)], 2, 2)
            .end_node();

        b.begin_node("cpus")
            .prop_u32("#address-cells", 1)
            .prop_u32("#size-cells", 0);
        for id in 0u32..4 {
            let name = format!("cpu@{}", id);
            b.begin_node(&name)
                .prop_str("device_type", "cpu")
                .prop_str("compatible", "arm,cortex-a72")
                .prop_str("enable-method", "psci")
                .prop_u32("reg", id)
                .end_node();
        }
        b.end_node();

        b.begin_node("intc@8000000")
            .prop_str("compatible", "arm,gic-v3")
            .prop_u32("#interrupt-cells", 3)
            .prop_empty("interrupt-controller")
            .prop_reg(
                &[(0x0800_0000, 0x0001_0000), (0x080A_0000, 0x00F6_0000)],
                2,
                2,
            )
            .end_node();

        b.begin_node("pl011@9000000")
            .prop_str_list("compatible", &["arm,pl011", "arm,primecell"])
            .prop_reg(&[(0x0900_0000, 0x0000_1000)], 2, 2)
            .prop_u32_list("interrupts", &[0, 1, 4])
            .end_node();

        for slot in 0u64..3 {
            let base = 0x0A00_0000 + slot * 0x200;
            let name = format!("virtio_mmio@{:x}", base);
            b.begin_node(&name)
                .prop_str("compatible", "virtio,mmio")
                .prop_reg(&[(base, 0x200)], 2, 2)
                .prop_u32_list("interrupts", &[0, 16 + (slot as u32), 1])
                .end_node();
        }

        b.end_node();
        b.finish()
    }

    fn cap_set(caps: &[CollarCapability]) -> BTreeSet<CollarCapability> {
        caps.iter().copied().collect()
    }

    fn make_ota_client_2of3(
        initial_epoch: u64,
        slot_a_image: &[u8],
    ) -> (OtaFeedClient, [u8; 32], [u8; 32], [u8; 32]) {
        let k1 = [0x11u8; 32];
        let k2 = [0x22u8; 32];
        let k3 = [0x33u8; 32];

        let mut client =
            OtaFeedClient::new(OtaChannel::Stable, initial_epoch, ota_sha256(slot_a_image))
                .with_signature_threshold(2)
                .expect("2-of-3 threshold must be valid");
        client
            .add_trusted_key(TrustedOtaKey::active("rel-key-1", k1, Some(100)))
            .unwrap();
        client
            .add_trusted_key(TrustedOtaKey::active("rel-key-2", k2, Some(100)))
            .unwrap();
        client
            .add_trusted_key(TrustedOtaKey::active("rel-key-3", k3, Some(100)))
            .unwrap();
        (client, k1, k2, k3)
    }

    // =========================================================================
    // E2E Journey 1: ARM64 Boot-to-VirtIO End-to-End
    // =========================================================================

    #[test]
    fn e2e_01_arm64_boot_dtb_mmu_gicv3_timer_virtio_blk() {
        // 1. Build QEMU `virt` DTB and parse `Aarch64BootInfo`.
        let dtb = build_qemu_virt_dtb();
        let tree = FdtTree::parse(&dtb).expect("QEMU virt DTB must parse cleanly");
        assert_eq!(tree.header.magic, FDT_MAGIC);

        let boot_info = Aarch64BootInfo::from_fdt(&tree).expect("Aarch64BootInfo extraction");
        assert_eq!(boot_info.cpu_count, 4);
        assert_eq!(boot_info.total_memory_bytes, 0x8000_0000);
        assert_eq!(boot_info.bootargs.as_deref(), Some("sexos.ga=1.0 console=ttyAMA0"));

        let gic_info = boot_info.gicv3.expect("GICv3 node must be present");
        assert_eq!(gic_info.gicd_base, 0x0800_0000);
        assert_eq!(gic_info.gicr_base, 0x080A_0000);

        let uart_info = boot_info.pl011_uart.as_ref().expect("PL011 UART must be present");
        assert_eq!(uart_info.base, 0x0900_0000);

        assert_eq!(boot_info.virtio_mmio.len(), 3);
        let blk_slot = &boot_info.virtio_mmio[0];
        assert_eq!(blk_slot.base, 0x0A00_0000);
        let blk_irq = blk_slot.irq.expect("VirtIO-Blk SPI IRQ must be decoded");
        assert_eq!(blk_irq, 48);

        // 2. Map kernel W^X code/data, MMIO apertures, and user W^X pages in `Aarch64AddressSpace`.
        let mut mmu = Aarch64AddressSpace::new(Asid(1));
        let kcode_va = 0xFFFF_8000_0000_0000;
        let kdata_va = 0xFFFF_8000_0001_0000;
        let kmmio_virtio_va = 0xFFFF_9000_0A00_0000;
        let ucode_va = 0x0000_0000_0040_0000;
        let udata_va = 0x0000_0000_0040_1000;

        mmu.map_4k(kcode_va, 0x4010_0000, MapFlags::kernel_code())
            .expect("kernel code mapping");
        mmu.map_4k(kdata_va, 0x4011_0000, MapFlags::kernel_data())
            .expect("kernel data mapping");
        mmu.map_4k(kmmio_virtio_va, blk_slot.base, MapFlags::kernel_mmio())
            .expect("VirtIO MMIO mapping");
        mmu.map_4k(ucode_va, 0x5000_0000, MapFlags::user_code())
            .expect("user code mapping");
        mmu.map_4k(udata_va, 0x5000_1000, MapFlags::user_data())
            .expect("user data mapping");

        // Strict W^X enforcement: writable + executable must be refused.
        let wx_bad = MapFlags::new(
            AccessPerms::UserRw,
            true,
            MemoryAttrIdx::NormalWriteBack,
            Shareability::InnerShareable,
        );
        assert_eq!(
            mmu.map_4k(0x0000_0000_0050_0000, 0x5001_0000, wx_bad),
            Err(MapError::WxViolation)
        );

        let kcode_detail = mmu.translate_detailed(kcode_va + 0x40).unwrap();
        assert_eq!(kcode_detail.pa, 0x4010_0040);
        assert!(!kcode_detail.pxn && kcode_detail.uxn);

        let ucode_detail = mmu.translate_detailed(ucode_va + 0x10).unwrap();
        assert_eq!(ucode_detail.pa, 0x5000_0010);
        assert!(ucode_detail.pxn && !ucode_detail.uxn);
        assert!(ucode_detail.non_global);

        let mmio_detail = mmu.translate_detailed(kmmio_virtio_va).unwrap();
        assert_eq!(mmio_detail.pa, blk_slot.base);
        assert_eq!(mmio_detail.attr, Some(MemoryAttrIdx::DeviceNGnRnE));

        // 3. Configure GICv3 for 4 CPUs and arm 240 Hz Generic Timer firing PPI 30.
        let mut gic = GicV3::new(boot_info.cpu_count);
        gic.enable_irq(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();
        gic.set_priority(0, INTID_NON_SECURE_PHYS_TIMER, 0x20).unwrap();
        gic.route_spi(blk_irq, 0).unwrap();
        gic.enable_irq(0, blk_irq).unwrap();
        gic.set_priority(0, blk_irq, 0x60).unwrap();

        let freq = TimerFreqHz::QEMU_VIRT_62_5MHZ;
        let mut timer = ArchTimer::new(freq);
        let mut pacer = VsyncPacer240Hz::new(freq, 0);
        let deadline = pacer.arm_next(&mut timer);
        assert!(deadline > 0);
        assert_eq!(timer.poll_irq(&mut gic, 0).unwrap(), None);

        timer.advance_ticks(deadline);
        assert_eq!(
            timer.poll_irq(&mut gic, 0).unwrap(),
            Some(INTID_NON_SECURE_PHYS_TIMER)
        );
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_NON_SECURE_PHYS_TIMER);
        gic.write_eoir1(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();

        // 4. Negotiate VirtIO-Blk MMIO v2 and submit/complete a 3-descriptor block read chain.
        let mut bus = MockVirtioMmioBus::new_blk(VIRTIO_F_VERSION_1);
        let mut transport =
            VirtioMmioTransport::probe_and_reset(&mut bus, blk_slot.base).expect("probe virtio-blk");
        assert_eq!(transport.header().device_id, VirtioDeviceId::Block);
        assert_eq!(transport.state(), VirtioInitState::Reset);

        transport.acknowledge(&mut bus).unwrap();
        transport.driver(&mut bus).unwrap();
        let negotiated = transport
            .negotiate_features(&mut bus, VIRTIO_F_VERSION_1, VIRTIO_F_VERSION_1)
            .unwrap();
        assert_ne!(negotiated & VIRTIO_F_VERSION_1, 0);

        let queue_addrs = VirtqPhysicalAddrs {
            desc_addr: 0x4100_0000,
            driver_addr: 0x4100_1000,
            device_addr: 0x4100_2000,
        };
        transport.setup_queue(&mut bus, 0, 64, queue_addrs).unwrap();
        transport.driver_ok(&mut bus).unwrap();
        assert_eq!(transport.state(), VirtioInitState::DriverOk);

        let mut vq = SplitVirtqueue::new(64).unwrap();
        let req = VirtioBlkRequest::build_read(0x4200_0000, 0x4200_1000, 0, 1, 0x4200_2000)
            .expect("valid blk read chain");
        let head = vq.submit_chain(&req.buffers).expect("submit 3-desc chain");
        assert_eq!(vq.num_free(), 64 - 3);
        transport.notify_queue(&mut bus, 0).unwrap();
        assert_eq!(bus.notify_count, 1);

        // Device completes read (512 data bytes + 1 status byte) and raises SPI 48.
        vq.complete_chain(head, VIRTIO_BLK_SECTOR_SIZE + 1).unwrap();
        bus.raise_used_irq();
        gic.set_pending(0, blk_irq).unwrap();

        assert_eq!(gic.read_iar1(0).unwrap(), blk_irq);
        let irq_bits = transport.ack_interrupt(&mut bus);
        assert_eq!(irq_bits, IRQ_USED_BUFFER_NOTIFICATION);
        let used = vq.pop_used().unwrap().expect("completed used element");
        assert_eq!(used.id, head as u32);
        assert_eq!(used.len, VIRTIO_BLK_SECTOR_SIZE + 1);
        assert_eq!(vq.num_free(), 64);
        gic.write_eoir1(0, blk_irq).unwrap();
    }

    // =========================================================================
    // E2E Journey 2: ARM64 MMU TLBI Coalescing + GICv3 SMP Shootdown IPI
    // =========================================================================

    #[test]
    fn e2e_02_arm64_mmu_tlbi_coalesce_and_smp_ipi_shootdown() {
        let mut mmu = Aarch64AddressSpace::new(Asid(42));
        // Map a 2 MiB kernel block and 20 user 4 KiB pages (exceeds coalesce threshold 16).
        mmu.map_2m_block(0xFFFF_8000_0020_0000, 0x4020_0000, MapFlags::kernel_data())
            .unwrap();
        let base_user_va = 0x0000_0000_1000_0000u64;
        for i in 0u64..20 {
            mmu.map_4k(
                base_user_va + i * 4096,
                0x6000_0000 + i * 4096,
                MapFlags::user_data(),
            )
            .unwrap();
        }
        assert_eq!(
            mmu.translate(0xFFFF_8000_0020_0123),
            Some((0x4020_0123, AccessPerms::KernelRw))
        );

        for i in 0u64..20 {
            let unmapped_pa = mmu.unmap_4k(base_user_va + i * 4096).unwrap();
            assert_eq!(unmapped_pa, 0x6000_0000 + i * 4096);
        }

        let plan = mmu.take_pending_tlbi_plan();
        assert!(plan.requires_pre_dsb_ishst);
        assert!(plan.requires_post_dsb_ish_isb);
        assert_eq!(plan.ops(), &[TlbiOp::AsidE1Is(Asid(42))]);

        // Broadcast SGI 1 shootdown IPI from CPU 0 to CPUs 1..3 via GICv3.
        let mut gic = GicV3::new(4);
        for cpu in 0..4 {
            gic.enable_irq(cpu, 1).unwrap();
        }
        let sgi = Sgi1r::broadcast_others(1).unwrap();
        assert_eq!(gic.write_sgi1r(0, sgi).unwrap(), 3);
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);
        for cpu in 1..4 {
            assert_eq!(gic.read_iar1(cpu).unwrap(), 1);
            gic.write_eoir1(cpu, 1).unwrap();
        }
    }

    // =========================================================================
    // E2E Journey 3: Signed A/B `hotswap` OTA & 3-Boot Auto-Rollback
    // =========================================================================

    #[test]
    fn e2e_03_signed_ab_hotswap_ota_auto_rollback_and_epoch_promotion() {
        let mut slot_a_img = vec![0xA0u8; 16 * 1024];
        slot_a_img[0..8].copy_from_slice(b"SEXOS100");

        let (mut client, k1, k2, _k3) = make_ota_client_2of3(10, &slot_a_img);
        assert_eq!(client.health().active_slot(), BootSlot::SlotA);
        assert_eq!(client.current_epoch(), 10);

        // Stage signed epoch 11 delta to SlotB.
        let mut broken_epoch11_img = slot_a_img.clone();
        broken_epoch11_img[4096..4112].copy_from_slice(b"BROKEN_EPOCH_11!");
        let plan11 = DeltaChunkPlan::from_images(&slot_a_img, &broken_epoch11_img, 4096);
        let mut manifest11 =
            SignedOtaManifest::from_plan("1.0.1-rc1", OtaChannel::Stable, 11, &plan11);
        manifest11.sign_with("rel-key-1", &k1);
        manifest11.sign_with("rel-key-2", &k2);

        let staged11 = client
            .stage_hotswap_delta(&manifest11, &plan11, &slot_a_img)
            .expect("valid signed delta must stage to SlotB");
        assert_eq!(staged11.target_slot, BootSlot::SlotB);
        assert_eq!(staged11.image_bytes, broken_epoch11_img);
        assert_eq!(staged11.image_sha256, ota_sha256(&broken_epoch11_img));
        assert!(staged11.reboot_required);
        assert_eq!(client.health().active_slot(), BootSlot::SlotB);
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::StagedUnverified
        );

        // Simulate 3 failed boots -> automatic rollback to SlotA (epoch 10).
        assert_eq!(
            client.record_boot_failure().unwrap(),
            BootOutcome::BootAttemptRecorded {
                slot: BootSlot::SlotB,
                attempts: 1,
                max_attempts: 3,
            }
        );
        assert_eq!(
            client.record_boot_failure().unwrap(),
            BootOutcome::BootAttemptRecorded {
                slot: BootSlot::SlotB,
                attempts: 2,
                max_attempts: 3,
            }
        );
        assert_eq!(
            client.record_boot_failure().unwrap(),
            BootOutcome::RolledBack {
                failed_slot: BootSlot::SlotB,
                fallback_slot: BootSlot::SlotA,
                fallback_epoch: 10,
            }
        );
        assert_eq!(client.health().active_slot(), BootSlot::SlotA);
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::Unbootable
        );
        // Anti-rollback floor remains 10 because epoch 11 never passed health-check.
        assert_eq!(client.current_epoch(), 10);

        // Apply healthy epoch 12 (epoch+1) update and verify clean promotion.
        let mut healthy_epoch12_img = slot_a_img.clone();
        healthy_epoch12_img[8192..8208].copy_from_slice(b"HEALTHY_EPOCH_12");
        let plan12 = DeltaChunkPlan::from_images(&slot_a_img, &healthy_epoch12_img, 4096);
        let mut manifest12 =
            SignedOtaManifest::from_plan("1.0.1-ga", OtaChannel::Stable, 12, &plan12);
        manifest12.sign_with("rel-key-1", &k1);
        manifest12.sign_with("rel-key-2", &k2);

        let staged12 = client
            .stage_hotswap_delta(&manifest12, &plan12, &slot_a_img)
            .expect("healthy epoch 12 must stage to SlotB");
        assert_eq!(staged12.target_slot, BootSlot::SlotB);
        assert_eq!(staged12.image_sha256, ota_sha256(&healthy_epoch12_img));

        let promo = client.confirm_boot_health().expect("clean boot health");
        assert_eq!(
            promo,
            BootOutcome::PromotedHealthy {
                slot: BootSlot::SlotB,
                security_epoch: 12,
            }
        );
        assert_eq!(client.current_epoch(), 12);
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::Healthy
        );

        // Anti-rollback must now refuse any downgrade to epoch 11.
        assert_eq!(
            client.verify_manifest(&manifest11),
            Err(OtaError::RollbackEpochRefused {
                current_epoch: 12,
                manifest_epoch: 11,
            })
        );
    }

    // =========================================================================
    // E2E Journey 4: OTA Tampered Chunk, Revoked Key & Channel Isolation
    // =========================================================================

    #[test]
    fn e2e_04_ota_security_gates_tamper_revocation_and_channel_isolation() {
        let slot_a_img = vec![0x5Au8; 8192];
        let mut target_img = slot_a_img.clone();
        target_img[4096..4104].copy_from_slice(b"PATCHED!");

        let (mut client, k1, k2, _k3) = make_ota_client_2of3(20, &slot_a_img);

        // 1. Channel isolation: Canary manifest rejected on Stable client.
        let plan = DeltaChunkPlan::from_images(&slot_a_img, &target_img, 4096);
        let mut canary_manifest =
            SignedOtaManifest::from_plan("1.1.0-canary", OtaChannel::Canary, 21, &plan);
        canary_manifest.sign_with("rel-key-1", &k1);
        canary_manifest.sign_with("rel-key-2", &k2);
        assert_eq!(
            client.verify_manifest(&canary_manifest),
            Err(OtaError::ChannelMismatch {
                expected: OtaChannel::Stable,
                actual: OtaChannel::Canary,
            })
        );

        // 2. Tampered delta chunk rejected before standby slot is marked bootable.
        let mut tampered_plan = plan.clone();
        for chunk in &mut tampered_plan.chunks {
            if let DeltaChunk::PatchDeltaBytes { data, .. } = chunk {
                data[0] ^= 0xFF;
            }
        }
        let mut manifest_for_tampered =
            SignedOtaManifest::from_plan("1.0.2", OtaChannel::Stable, 21, &tampered_plan);
        manifest_for_tampered.sign_with("rel-key-1", &k1);
        manifest_for_tampered.sign_with("rel-key-2", &k2);
        let err = client
            .stage_hotswap_delta(&manifest_for_tampered, &tampered_plan, &slot_a_img)
            .unwrap_err();
        assert!(matches!(err, OtaError::ChunkHashMismatch { .. }));
        assert_eq!(client.health().active_slot(), BootSlot::SlotA);
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::Unbootable
        );

        // 3. Revoked signing key rejected cleanly.
        client.revoke_key("rel-key-2").unwrap();
        let mut valid_manifest =
            SignedOtaManifest::from_plan("1.0.2", OtaChannel::Stable, 21, &plan);
        valid_manifest.sign_with("rel-key-1", &k1);
        valid_manifest.sign_with("rel-key-2", &k2);
        assert_eq!(
            client.verify_manifest(&valid_manifest),
            Err(OtaError::KeyRevoked {
                key_id: String::from("rel-key-2"),
            })
        );
    }

    // =========================================================================
    // E2E Journey 5: Multi-Mirror Quarantine -> AirGapBundle -> Store `graft`/`prune`
    // =========================================================================

    #[test]
    fn e2e_05_multi_mirror_failover_airgap_bundle_and_store_graft_prune() {
        // 1. Prepare authentic package blobs and SemVer registry index.
        let core_blob = b"SEXPKG:tls-core:1.4.2:payload-verified".to_vec();
        let loom_blob = b"SEXPKG:loom:2.4.0:hardware-accelerated-browser".to_vec();
        let core_sha = pkg_sha256(&core_blob);
        let loom_sha = pkg_sha256(&loom_blob);

        let mut index = RegistryIndex::new();
        index.publish(PackageManifest::new("tls-core", SemVer::new(1, 4, 2), core_sha));
        index.publish(
            PackageManifest::new("tls-core", SemVer::new(1, 5, 0), pkg_sha256(b"yanked"))
                .with_yanked(true),
        );
        index.publish(
            PackageManifest::new("loom", SemVer::new(2, 4, 0), loom_sha)
                .with_dep(DependencySpec::parse("tls-core", "^1.4.0").unwrap()),
        );

        let lockfile = index
            .resolve(&[DependencySpec::parse("loom", "^2.0.0").unwrap()])
            .expect("deterministic SemVer resolution must succeed");
        assert!(lockfile.verify_integrity());
        assert_eq!(lockfile.get("loom").unwrap().version, SemVer::new(2, 4, 0));
        assert_eq!(lockfile.get("tls-core").unwrap().version, SemVer::new(1, 4, 2));

        // 2. Corrupt primary mirror -> automatic quarantine & failover to healthy secondary mirror.
        let mut pool = RegistryMirrorPool::new();
        pool.add_mirror(MirrorEndpoint::new("mirror-us-east", "https://m1.sexos.org", 0));
        pool.add_mirror(MirrorEndpoint::new("mirror-eu-west", "https://m2.sexos.org", 10));

        let mut fetched_blobs = BTreeMap::new();
        for pkg in &lockfile.packages {
            let verified = pool
                .fetch_verified_blob(&pkg.artifact_path, pkg.sha256, |mirror, path| {
                    if mirror.id == "mirror-us-east" {
                        // Primary mirror serves corrupted bytes!
                        return Ok(b"CORRUPTED_SUPPLY_CHAIN_PAYLOAD".to_vec());
                    }
                    if path.contains("loom") {
                        Ok(loom_blob.clone())
                    } else if path.contains("tls-core") {
                        Ok(core_blob.clone())
                    } else {
                        Err(MirrorFetchError::NotFound)
                    }
                })
                .expect("secondary mirror failover must succeed");
            assert_eq!(verified.mirror_id, "mirror-eu-west");
            if pkg.name == "loom" {
                assert!(matches!(
                    verified.attempts[0].outcome,
                    MirrorAttemptOutcome::DigestMismatch { .. }
                ));
            }
            fetched_blobs.insert(pkg.name.clone(), verified.payload);
        }

        // Primary mirror must now be quarantined with DigestMismatch.
        let primary = pool.get("mirror-us-east").unwrap();
        assert!(primary.is_quarantined());
        assert!(matches!(
            primary.status,
            MirrorStatus::Quarantined {
                reason: QuarantineReason::DigestMismatch { .. }
            }
        ));

        // 3. Export & verify offline `AirGapBundle`.
        let bundle = AirGapBundle::export(lockfile.clone(), &fetched_blobs)
            .expect("AirGapBundle export must verify all digests");
        let wire_bytes = bundle.to_bytes();
        let imported = AirGapBundle::from_bytes(&wire_bytes)
            .expect("offline AirGapBundle import must verify bundle & blob SHA-256");
        imported.verify().expect("re-verification must pass");
        assert_eq!(imported.lockfile, lockfile);

        // 4. Load verified package into `StoreSbomUi`, preview/approve Collar, `graft`, then `prune`.
        let loom_locked = imported.lockfile.get("loom").unwrap();
        let loom_sha_prefix = hex_encode(&loom_locked.sha256[..4]);
        let listing = PackageListing {
            id: String::from("loom"),
            name: String::from("Loom"),
            category: String::from("Productivity"),
            summary: String::from("SexOS native web browser"),
            version: loom_locked.version.to_string(),
            installed_version: None,
            publisher: String::from("SexOS Core"),
            signer_key_id: String::from("ed25519:sexos-ga-1.0"),
            signature_status: SignatureStatus::Verified,
            sbom: SbomBadge::new(
                "GPL-3.0-only",
                24,
                0,
                AdvisorySeverity::None,
                "SPDX-2.3",
                loom_sha_prefix,
            ),
            requested_capabilities: cap_set(&[
                CollarCapability::Network,
                CollarCapability::Storage,
                CollarCapability::X9Display,
            ]),
            raw_size_bytes: 12 * 1024 * 1024,
            bytes_saved_by_dedup: 5 * 1024 * 1024,
            requires_reboot: false,
        };

        let mut store = StoreSbomUi::new(vec![listing]);
        // Direct graft without Collar approval is refused.
        assert_eq!(
            store.dispatch(StoreAction::Graft {
                package_id: String::from("loom"),
            }),
            Err(StoreUiError::CollarPreviewNotApproved {
                package_id: String::from("loom"),
            })
        );

        // Preview -> least-privilege approve (+net, +x9; omit +storage) -> graft.
        store
            .dispatch(StoreAction::PreviewCollarPermissions {
                package_id: String::from("loom"),
            })
            .unwrap();
        let granted = cap_set(&[CollarCapability::Network, CollarCapability::X9Display]);
        store
            .dispatch(StoreAction::ApproveCollarPermissions {
                package_id: String::from("loom"),
                granted: granted.clone(),
            })
            .unwrap();

        let graft_receipt = store
            .dispatch(StoreAction::Graft {
                package_id: String::from("loom"),
            })
            .expect("approved graft must succeed");
        assert_eq!(graft_receipt.verb, "graft");
        assert_eq!(graft_receipt.active_capabilities, granted);
        assert_eq!(store.bytes_saved_by_dedup(), 5 * 1024 * 1024);
        assert_eq!(store.granted_capabilities("loom"), Some(&granted));

        // Prune must revoke all granted Collar capabilities and record revocation log.
        let prune_receipt = store
            .dispatch(StoreAction::Prune {
                package_id: String::from("loom"),
            })
            .expect("prune must succeed");
        assert_eq!(prune_receipt.verb, "prune");
        assert_eq!(prune_receipt.revoked_capabilities, granted);
        assert!(store.granted_capabilities("loom").is_none());
        assert_eq!(store.revocation_log().len(), 1);
        assert_eq!(store.revocation_log()[0].0, "loom");
        assert_eq!(store.revocation_log()[0].1, granted);
    }

    // =========================================================================
    // E2E Journey 6: Store Tampered Package Refusal & AirGap Tamper Detection
    // =========================================================================

    #[test]
    fn e2e_06_store_tampered_refusal_hotswap_caps_and_airgap_integrity() {
        let blob = b"SEXPKG:studio:1.0.0".to_vec();
        let mut index = RegistryIndex::new();
        index.publish(PackageManifest::new(
            "studio",
            SemVer::new(1, 0, 0),
            pkg_sha256(&blob),
        ));
        let lockfile = index
            .resolve(&[DependencySpec::parse("studio", "=1.0.0").unwrap()])
            .unwrap();
        let mut blobs = BTreeMap::new();
        blobs.insert(String::from("studio"), blob);
        let bundle = AirGapBundle::export(lockfile, &blobs).unwrap();
        let mut corrupted_wire = bundle.to_bytes();
        corrupted_wire[12] ^= 0x01;
        assert!(matches!(
            AirGapBundle::from_bytes(&corrupted_wire),
            Err(AirGapError::BundleDigestMismatch { .. })
        ));

        let tampered_pkg = PackageListing {
            id: String::from("evil-cam"),
            name: String::from("EvilCam"),
            category: String::from("Creative"),
            summary: String::from("Tampered binary"),
            version: String::from("1.0.0"),
            installed_version: None,
            publisher: String::from("Unknown"),
            signer_key_id: String::from("ed25519:bad-sig"),
            signature_status: SignatureStatus::Tampered,
            sbom: SbomBadge::new("MIT", 3, 2, AdvisorySeverity::Critical, "SPDX-2.3", "deadbeef"),
            requested_capabilities: cap_set(&[CollarCapability::Camera]),
            raw_size_bytes: 1024 * 1024,
            bytes_saved_by_dedup: 0,
            requires_reboot: false,
        };
        let upgrade_pkg = PackageListing {
            id: String::from("qupid"),
            name: String::from("Qupid"),
            category: String::from("Creative"),
            summary: String::from("Audio player"),
            version: String::from("2.0.0"),
            installed_version: Some(String::from("1.9.0")),
            publisher: String::from("SexOS Audio"),
            signer_key_id: String::from("ed25519:sexos-ga-1.0"),
            signature_status: SignatureStatus::Verified,
            sbom: SbomBadge::new("GPL-3.0-only", 10, 0, AdvisorySeverity::None, "SPDX-2.3", "11223344"),
            requested_capabilities: cap_set(&[CollarCapability::X9Display, CollarCapability::Microphone]),
            raw_size_bytes: 4 * 1024 * 1024,
            bytes_saved_by_dedup: 2 * 1024 * 1024,
            requires_reboot: false,
        };

        let mut store = StoreSbomUi::new(vec![tampered_pkg, upgrade_pkg]);
        assert!(matches!(
            store.dispatch(StoreAction::Graft {
                package_id: String::from("evil-cam"),
            }),
            Err(StoreUiError::TamperedSignatureRefused { .. })
        ));

        // Hotswap with newly requested capability (+mic) requires explicit approval if not already granted.
        // Narrowing approval (dropping +mic, keeping +x9) revokes dropped capabilities cleanly.
        store
            .dispatch(StoreAction::ApproveCollarPermissions {
                package_id: String::from("qupid"),
                granted: cap_set(&[CollarCapability::X9Display]),
            })
            .unwrap();
        let swap_receipt = store
            .dispatch(StoreAction::Hotswap {
                package_id: String::from("qupid"),
            })
            .unwrap();
        assert_eq!(swap_receipt.verb, "hotswap");
        assert_eq!(swap_receipt.active_capabilities, cap_set(&[CollarCapability::X9Display]));
        assert_eq!(swap_receipt.revoked_capabilities, cap_set(&[CollarCapability::Microphone]));
    }

    // =========================================================================
    // E2E Journey 7: Crash-to-Sanitized-Report (SXCD v1 + PKU + Redaction)
    // =========================================================================

    #[test]
    fn e2e_07_crash_dump_pku_violation_crc32_and_privacy_sanitization() {
        // Simulate a 3-frame stack in memory and unwind via `walk_frame_pointers`.
        let mut stack_mem: BTreeMap<u64, u64> = BTreeMap::new();
        let rbp0 = 0x7FFF_0000_1000u64;
        let rbp1 = 0x7FFF_0000_1040u64;
        let rbp2 = 0x7FFF_0000_1080u64;
        stack_mem.insert(rbp0, rbp1);
        stack_mem.insert(rbp0 + 8, 0x0040_2040);
        stack_mem.insert(rbp1, rbp2);
        stack_mem.insert(rbp1 + 8, 0x0040_1020);
        stack_mem.insert(rbp2, 0);
        stack_mem.insert(rbp2 + 8, 0);

        let frames = walk_frame_pointers(0x0040_3018, rbp0, rbp0 - 0x20, |addr| {
            stack_mem.get(&addr).copied()
        });
        assert_eq!(frames.len(), 3);

        let dump = CrashDump {
            pid: 1337,
            pd_id: 9,
            organ_name: String::from("loom-renderer"),
            is_kernel: false,
            vector: VECTOR_PAGE_FAULT,
            timestamp_ns: 1_796_256_000_000_000_000,
            stack_guard_low: 0x7FFF_0000_0000,
            stack_guard_high: 0x7FFF_0000_0800,
            registers: X86_64RegisterFrame {
                rip: 0x0040_3018,
                rsp: rbp0 - 0x20,
                rbp: rbp0,
                cr2: 0x0000_7000_0010_0040,
                error_code: PF_ERR_PRESENT | PF_ERR_WRITE | PF_ERR_USER | PF_ERR_PK,
                pkru: 0x5555_5554,
                rflags: 0x0000_0246,
            },
            frames,
            symbols: vec![
                ModuleSymbol {
                    module_name: String::from("loom"),
                    symbol_name: String::from("js_jit_write_barrier"),
                    base_addr: 0x0040_3000,
                    size: 0x200,
                },
                ModuleSymbol {
                    module_name: String::from("loom"),
                    symbol_name: String::from("dom_layout_commit"),
                    base_addr: 0x0040_2000,
                    size: 0x200,
                },
                ModuleSymbol {
                    module_name: String::from("libc"),
                    symbol_name: String::from("thread_entry"),
                    base_addr: 0x0040_1000,
                    size: 0x200,
                },
            ],
            raw_stack_bytes: b"RAW_STACK /home/alice/wallet.dat Bearer sx_live_topsecret_999".to_vec(),
            diagnostic_note: String::from(
                "Fault while reading /home/alice/private/config.toml with header Authorization: Bearer sx_live_secret_token_42",
            ),
        };

        // Encode to SXCD v1 binary and verify CRC-32 tamper detection.
        let encoded = dump.encode().expect("SXCD v1 encode must succeed");
        let mut corrupted = encoded.clone();
        corrupted[20] ^= 0x80;
        assert!(matches!(
            CrashDump::decode(&corrupted),
            Err(CrashDumpError::ChecksumMismatch { .. })
        ));

        // Decode clean SXCD v1 binary and classify fault.
        let decoded = CrashDump::decode(&encoded).expect("SXCD v1 decode must verify CRC-32");
        assert_eq!(decoded, dump);
        assert_eq!(
            decoded.classify_fault(),
            FaultClassification::PkuProtectionKeyViolation
        );

        // Emit privacy-sanitized report and prove `/home/<user>` and `Bearer <token>` are stripped.
        let report = sanitize_crash_report(&decoded);
        assert_eq!(report.fault, FaultClassification::PkuProtectionKeyViolation);
        assert_eq!(report.raw_stack_bytes_stripped, dump.raw_stack_bytes.len());
        assert!(report.redactions_applied >= 2);
        assert_eq!(
            report.backtrace[0].symbol_name.as_deref(),
            Some("js_jit_write_barrier")
        );

        let rendered = report.format_report();
        assert!(rendered.contains("Fault: PkuProtectionKeyViolation"));
        assert!(rendered.contains("loom!js_jit_write_barrier+0x18"));
        assert!(rendered.contains("/home/<REDACTED>/private/config.toml"));
        assert!(rendered.contains("Bearer <REDACTED>"));
        assert!(!rendered.contains("alice"));
        assert!(!rendered.contains("sx_live_secret_token_42"));
        assert!(!rendered.contains("sx_live_topsecret_999"));
        assert!(!rendered.contains("wallet.dat"));
    }

    // =========================================================================
    // E2E Journey 8: Fault Classification Matrix & Cycle-Safe Unwinding
    // =========================================================================

    #[test]
    fn e2e_08_crash_fault_matrix_and_cycle_safe_unwind() {
        let cases = [
            (
                VECTOR_PAGE_FAULT,
                X86_64RegisterFrame {
                    cr2: 0x0028,
                    error_code: PF_ERR_USER,
                    ..Default::default()
                },
                FaultClassification::NullPointerDeref,
            ),
            (
                VECTOR_PAGE_FAULT,
                X86_64RegisterFrame {
                    cr2: 0x7FFF_0000_0100,
                    error_code: PF_ERR_WRITE | PF_ERR_USER,
                    ..Default::default()
                },
                FaultClassification::StackGuardOverflow,
            ),
            (
                VECTOR_PAGE_FAULT,
                X86_64RegisterFrame {
                    cr2: 0x5000_0000,
                    error_code: PF_ERR_PRESENT | PF_ERR_ID | PF_ERR_USER,
                    ..Default::default()
                },
                FaultClassification::NxExecutionFault,
            ),
            (
                VECTOR_PAGE_FAULT,
                X86_64RegisterFrame {
                    cr2: 0x5000_0000,
                    error_code: PF_ERR_PRESENT | PF_ERR_WRITE | PF_ERR_USER,
                    ..Default::default()
                },
                FaultClassification::WriteToReadOnly,
            ),
            (
                VECTOR_DIVIDE_ERROR,
                X86_64RegisterFrame::default(),
                FaultClassification::DivideByZero,
            ),
            (
                VECTOR_GENERAL_PROTECTION,
                X86_64RegisterFrame::default(),
                FaultClassification::GeneralProtection,
            ),
            (
                VECTOR_KERNEL_PANIC,
                X86_64RegisterFrame::default(),
                FaultClassification::KernelPanic,
            ),
        ];

        for (vec_id, regs, expected) in cases {
            let dump = CrashDump {
                pid: 42,
                pd_id: 1,
                organ_name: String::from("kernel-test"),
                is_kernel: vec_id == VECTOR_KERNEL_PANIC,
                vector: vec_id,
                timestamp_ns: 1000,
                stack_guard_low: 0x7FFF_0000_0000,
                stack_guard_high: 0x7FFF_0000_1000,
                registers: regs,
                frames: Vec::new(),
                symbols: Vec::new(),
                raw_stack_bytes: Vec::new(),
                diagnostic_note: String::new(),
            };
            let bytes = dump.encode().unwrap();
            let decoded = CrashDump::decode(&bytes).unwrap();
            assert_eq!(decoded.classify_fault(), expected);
        }

        // Cyclic frame pointer must terminate safely without exceeding MAX_FRAMES.
        let cyclic_frames = walk_frame_pointers(0x4000, 0x8000, 0x7FF0, |addr| match addr {
            0x8000 => Some(0x8000), // self-cycle!
            0x8008 => Some(0x4010),
            _ => None,
        });
        assert!(cyclic_frames.len() <= MAX_FRAMES);
        assert_eq!(cyclic_frames.len(), 2);
    }

    // =========================================================================
    // E2E Journey 9: Closed-Loop Incident Recovery (OTA + VirtIO-Blk + Spindle)
    // =========================================================================

    #[test]
    fn e2e_09_closed_loop_ota_crash_persistence_triggers_auto_rollback() {
        let slot_a_img = vec![0x10u8; 8192];
        let mut bad_slot_b = slot_a_img.clone();
        bad_slot_b[0..8].copy_from_slice(b"BAD_KERN");

        let (mut ota, k1, k2, _k3) = make_ota_client_2of3(19, &slot_a_img);
        let plan = DeltaChunkPlan::from_images(&slot_a_img, &bad_slot_b, 4096);
        let mut manifest = SignedOtaManifest::from_plan("1.0.9-bad", OtaChannel::Stable, 20, &plan);
        manifest.sign_with("rel-key-1", &k1);
        manifest.sign_with("rel-key-2", &k2);
        ota.stage_hotswap_delta(&manifest, &plan, &slot_a_img).unwrap();

        let mut vq = SplitVirtqueue::new(16).unwrap();
        let mut sanitized_reports = Vec::new();

        for attempt in 1u64..=3 {
            // Capture crash dump, persist via VirtIO-Blk write chain, decode & sanitize.
            let dump = CrashDump {
                pid: 1,
                pd_id: 0,
                organ_name: String::from("patchwork-init"),
                is_kernel: true,
                vector: VECTOR_PAGE_FAULT,
                timestamp_ns: attempt * 1_000_000,
                stack_guard_low: 0,
                stack_guard_high: 0,
                registers: X86_64RegisterFrame {
                    rip: 0xFFFF_8000_0000_1234,
                    cr2: 0xFFFF_8000_DEAD_0000,
                    error_code: PF_ERR_PRESENT | PF_ERR_PK,
                    ..Default::default()
                },
                frames: Vec::new(),
                symbols: Vec::new(),
                raw_stack_bytes: vec![0xDE, 0xAD, 0xBE, 0xEF],
                diagnostic_note: format!(
                    "Boot attempt {} failed loading /home/root/ota.key Bearer tok_{}",
                    attempt, attempt
                ),
            };
            let encoded = dump.encode().unwrap();
            let sectors = (encoded.len() as u32).div_ceil(VIRTIO_BLK_SECTOR_SIZE);
            let write_req =
                VirtioBlkRequest::build_write(0x4300_0000, 0x4300_1000, attempt * 8, sectors, 0x4300_2000)
                    .unwrap();
            let head = vq.submit_chain(&write_req.buffers).unwrap();
            vq.complete_chain(head, 1).unwrap();
            assert!(vq.pop_used().unwrap().is_some());

            let decoded = CrashDump::decode(&encoded).unwrap();
            let report = sanitize_crash_report(&decoded);
            assert_eq!(report.fault, FaultClassification::PkuProtectionKeyViolation);
            assert!(!report.sanitized_note.contains("root"));
            assert!(!report.sanitized_note.contains(&format!("tok_{}", attempt)));
            sanitized_reports.push(report);

            let outcome = ota.record_boot_failure().unwrap();
            if attempt < 3 {
                assert!(matches!(outcome, BootOutcome::BootAttemptRecorded { .. }));
            } else {
                assert_eq!(
                    outcome,
                    BootOutcome::RolledBack {
                        failed_slot: BootSlot::SlotB,
                        fallback_slot: BootSlot::SlotA,
                        fallback_epoch: 19,
                    }
                );
            }
        }

        assert_eq!(sanitized_reports.len(), 3);
        assert_eq!(ota.health().active_slot(), BootSlot::SlotA);
        assert_eq!(vq.num_free(), 16);
    }

    // =========================================================================
    // E2E Journey 10: Complete SexOS 1.0 GA Full-Stack Lifecycle Proof
    // =========================================================================

    #[test]
    fn e2e_10_complete_sexos_1_0_ga_full_stack_lifecycle() {
        // Phase 1: ARM64 Boot (DTB -> MMU -> GICv3 240 Hz Timer -> VirtIO-Blk).
        let dtb = build_qemu_virt_dtb();
        let boot = Aarch64BootInfo::from_dtb(&dtb).unwrap();
        let mut mmu = Aarch64AddressSpace::new(Asid(1));
        mmu.map_4k(0xFFFF_8000_0000_0000, 0x4000_0000, MapFlags::kernel_code())
            .unwrap();
        let mut gic = GicV3::new(boot.cpu_count);
        gic.enable_irq(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();
        let mut timer = ArchTimer::new(TimerFreqHz::APPLE_SILICON_24MHZ);
        let mut pacer = VsyncPacer240Hz::new(TimerFreqHz::APPLE_SILICON_24MHZ, 0);
        // Run 240 frames and verify exact 1.000000 s (24_000_000 ticks) zero drift.
        for _ in 0..240 {
            let dl = pacer.arm_next(&mut timer);
            timer.set_counter(dl);
            assert_eq!(
                timer.poll_irq(&mut gic, 0).unwrap(),
                Some(INTID_NON_SECURE_PHYS_TIMER)
            );
            assert_eq!(gic.read_iar1(0).unwrap(), INTID_NON_SECURE_PHYS_TIMER);
            gic.write_eoir1(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();
        }
        assert_eq!(timer.counter(), 24_000_000);

        let mut bus = MockVirtioMmioBus::new_blk(VIRTIO_F_VERSION_1);
        let mut virtio = VirtioMmioTransport::probe_and_reset(&mut bus, boot.virtio_mmio[0].base)
            .unwrap();
        virtio.acknowledge(&mut bus).unwrap();
        virtio.driver(&mut bus).unwrap();
        virtio
            .negotiate_features(&mut bus, VIRTIO_F_VERSION_1, VIRTIO_F_VERSION_1)
            .unwrap();
        virtio
            .setup_queue(
                &mut bus,
                0,
                32,
                VirtqPhysicalAddrs {
                    desc_addr: 0x4100_0000,
                    driver_addr: 0x4100_1000,
                    device_addr: 0x4100_2000,
                },
            )
            .unwrap();
        virtio.driver_ok(&mut bus).unwrap();

        // Phase 2: Supply-Chain (Mirror Failover -> SemVer Lockfile -> AirGapBundle -> Store graft).
        let app_blob = b"SEXPKG:spindle-pro:1.0.0:ga-signed".to_vec();
        let app_sha = pkg_sha256(&app_blob);
        let mut reg = RegistryIndex::new();
        reg.publish(PackageManifest::new(
            "spindle-pro",
            SemVer::new(1, 0, 0),
            app_sha,
        ));
        let lock = reg
            .resolve(&[DependencySpec::parse("spindle-pro", "^1.0.0").unwrap()])
            .unwrap();

        let mut pool = RegistryMirrorPool::new();
        pool.add_mirror(MirrorEndpoint::new("m-primary", "https://p.sexos.org", 0));
        pool.add_mirror(MirrorEndpoint::new("m-backup", "https://b.sexos.org", 5));
        let fetched = pool
            .fetch_verified_blob(
                &lock.packages[0].artifact_path,
                lock.packages[0].sha256,
                |m, _| {
                    if m.id == "m-primary" {
                        Err(MirrorFetchError::Timeout)
                    } else {
                        Ok(app_blob.clone())
                    }
                },
            )
            .unwrap();
        assert_eq!(fetched.mirror_id, "m-backup");

        let mut blobs = BTreeMap::new();
        blobs.insert(String::from("spindle-pro"), fetched.payload);
        let bundle = AirGapBundle::export(lock, &blobs).unwrap();
        let imported = AirGapBundle::from_bytes(&bundle.to_bytes()).unwrap();
        imported.verify().unwrap();

        let mut store = StoreSbomUi::new(vec![PackageListing {
            id: String::from("spindle-pro"),
            name: String::from("Spindle Pro"),
            category: String::from("Developer"),
            summary: String::from("GA diagnostics"),
            version: String::from("1.0.0"),
            installed_version: None,
            publisher: String::from("SexOS Core"),
            signer_key_id: String::from("ed25519:sexos-ga-1.0"),
            signature_status: SignatureStatus::Verified,
            sbom: SbomBadge::new("GPL-3.0-only", 6, 0, AdvisorySeverity::None, "SPDX-2.3", "abcd1234"),
            requested_capabilities: cap_set(&[CollarCapability::Storage, CollarCapability::X9Display]),
            raw_size_bytes: 2 * 1024 * 1024,
            bytes_saved_by_dedup: 1024 * 1024,
            requires_reboot: false,
        }]);
        store
            .dispatch(StoreAction::ApproveCollarPermissions {
                package_id: String::from("spindle-pro"),
                granted: cap_set(&[CollarCapability::Storage, CollarCapability::X9Display]),
            })
            .unwrap();
        store
            .dispatch(StoreAction::Graft {
                package_id: String::from("spindle-pro"),
            })
            .unwrap();

        // Phase 3: Signed A/B `hotswap` OTA to SexOS 1.0.0 GA & clean promotion.
        let slot_a = vec![0x01u8; 8192];
        let mut slot_b = slot_a.clone();
        slot_b[0..12].copy_from_slice(b"SEXOS_1_0_GA");
        let (mut ota, k1, k2, _k3) = make_ota_client_2of3(1, &slot_a);
        let plan = DeltaChunkPlan::from_images(&slot_a, &slot_b, 4096);
        let mut manifest = SignedOtaManifest::from_plan("1.0.0", OtaChannel::Stable, 2, &plan);
        manifest.sign_with("rel-key-1", &k1);
        manifest.sign_with("rel-key-2", &k2);
        ota.stage_hotswap_delta(&manifest, &plan, &slot_a).unwrap();
        assert_eq!(
            ota.confirm_boot_health().unwrap(),
            BootOutcome::PromotedHealthy {
                slot: BootSlot::SlotB,
                security_epoch: 2,
            }
        );

        // Phase 4: Spindle Crash Analyzer readiness check on GA system.
        let probe_dump = CrashDump {
            pid: 9001,
            pd_id: 4,
            organ_name: String::from("spindle-pro"),
            is_kernel: false,
            vector: VECTOR_PAGE_FAULT,
            timestamp_ns: 9_999_999,
            stack_guard_low: 0,
            stack_guard_high: 0,
            registers: X86_64RegisterFrame {
                cr2: 0x10000,
                error_code: PF_ERR_PRESENT | PF_ERR_PK | PF_ERR_USER,
                ..Default::default()
            },
            frames: Vec::new(),
            symbols: Vec::new(),
            raw_stack_bytes: b"secret-stack".to_vec(),
            diagnostic_note: String::from("Path /home/bob/data Bearer secret_ga_tok"),
        };
        let decoded = CrashDump::decode(&probe_dump.encode().unwrap()).unwrap();
        let report = sanitize_crash_report(&decoded);
        assert_eq!(report.fault, FaultClassification::PkuProtectionKeyViolation);
        assert!(!report.sanitized_note.contains("bob"));
        assert!(!report.sanitized_note.contains("secret_ga_tok"));
    }
}
