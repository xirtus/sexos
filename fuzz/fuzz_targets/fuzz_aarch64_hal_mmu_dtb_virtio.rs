// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

// ---------------------------------------------------------------------------
// Wave 38 AArch64 HAL: MMU, GICv3/ArchTimer, VirtIO MMIO, and FDT/DTB Boot
// ---------------------------------------------------------------------------
#[allow(dead_code, unused_imports)]
#[path = "../../crates/sex-arch-aarch64/src/paging_mmu.rs"]
mod paging_mmu;

#[allow(dead_code, unused_imports)]
#[path = "../../crates/sex-arch-aarch64/src/gicv3_timer.rs"]
mod gicv3_timer;

#[allow(dead_code, unused_imports)]
#[path = "../../crates/sex-arch-aarch64/src/virtio_mmio.rs"]
mod virtio_mmio;

#[allow(dead_code, unused_imports)]
#[path = "../../crates/sex-arch-aarch64/src/dtb_boot.rs"]
mod dtb_boot;

use dtb_boot::{Aarch64BootInfo, FdtBuilder, FdtHeader, FdtTree};
use gicv3_timer::{
    classify_intid, ArchTimer, GicV3, Sgi1r, TimerFreqHz, VsyncPacer240Hz,
    INTID_NON_SECURE_PHYS_TIMER, INTID_SPURIOUS, SPI_MAX, SPI_MIN, VSYNC_240HZ_RATE_HZ,
};
use paging_mmu::{
    classify_va, Aarch64AddressSpace, AccessPerms, Asid, IpsSize, MairEl1Config, MapError,
    MapFlags, MemoryAttrIdx, PageTableEntry, Shareability, TcrEl1Config, TlbiShootdownPlan,
    VaRegion, BLOCK_SIZE_2M, PAGE_SIZE_4K, TTBR1_MIN_VA,
};
use virtio_mmio::{
    MmioBus, SplitVirtqueue, VirtioBlkRequest, VirtioDeviceId, VirtioError, VirtioGpuFormat,
    VirtioGpuResourceCreate2d, VirtioInitState, VirtioMmioHeader, VirtioMmioTransport,
    VirtioNetHdr, VirtqBuffer, VirtqPhysicalAddrs, VirtqUsedElem, REG_CONFIG_GENERATION,
    REG_DEVICE_FEATURES, REG_DEVICE_FEATURES_SEL, REG_DEVICE_ID, REG_DRIVER_FEATURES,
    REG_DRIVER_FEATURES_SEL, REG_INTERRUPT_ACK, REG_INTERRUPT_STATUS, REG_MAGIC_VALUE,
    REG_QUEUE_DESC_HIGH, REG_QUEUE_DESC_LOW, REG_QUEUE_DEVICE_HIGH, REG_QUEUE_DEVICE_LOW,
    REG_QUEUE_DRIVER_HIGH, REG_QUEUE_DRIVER_LOW, REG_QUEUE_NOTIFY, REG_QUEUE_NUM,
    REG_QUEUE_NUM_MAX, REG_QUEUE_READY, REG_QUEUE_SEL, REG_STATUS, REG_VENDOR_ID, REG_VERSION,
    STATUS_FEATURES_OK, VIRTIO_F_VERSION_1, VIRTIO_MMIO_MAGIC, VIRTIO_MMIO_VERSION_MODERN,
    VRING_DESC_F_INDIRECT, VRING_DESC_F_NEXT,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_u64(&mut self) -> u64 {
        u64::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (self.next_u8() as usize).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }
}

fn pick_perms(b: u8) -> AccessPerms {
    match b & 0b11 {
        0 => AccessPerms::KernelRw,
        1 => AccessPerms::UserRw,
        2 => AccessPerms::KernelRo,
        _ => AccessPerms::UserRo,
    }
}

fn pick_attr(b: u8) -> MemoryAttrIdx {
    match b % 3 {
        0 => MemoryAttrIdx::DeviceNGnRnE,
        1 => MemoryAttrIdx::NormalWriteBack,
        _ => MemoryAttrIdx::NormalNonCacheable,
    }
}

fn pick_shareability(b: u8) -> Shareability {
    match b % 3 {
        0 => Shareability::NonShareable,
        1 => Shareability::OuterShareable,
        _ => Shareability::InnerShareable,
    }
}

/// Mode 0: AArch64 4-level MMU — strict W^X impossibility & automatic PXN on all user pages.
fn fuzz_paging_mmu_wx_and_pxn(c: &mut ByteCursor<'_>) {
    let asid = Asid(c.next_u16());
    let mut mair = MairEl1Config::standard();
    let _ = mair.set_slot(c.next_u8() % 10, c.next_u8());
    let _ = mair.encode();

    let mut tcr = TcrEl1Config::standard_48bit_4k();
    tcr.ips = match c.next_u8() % 6 {
        0 => IpsSize::Bits32,
        1 => IpsSize::Bits36,
        2 => IpsSize::Bits40,
        3 => IpsSize::Bits42,
        4 => IpsSize::Bits44,
        _ => IpsSize::Bits48,
    };
    tcr.tbi0 = c.next_bool();
    tcr.tbi1 = c.next_bool();
    let _ = tcr.encode();

    let mut space = Aarch64AddressSpace::with_config(asid, tcr, mair, 0x4000_0000);
    let _ = space.ttbr0_el1();
    let _ = space.ttbr1_el1();

    // 1. Strict W^X impossibility: writable + executable MUST ALWAYS return Err(MapError::WxViolation).
    let pa_4k = (u64::from(c.next_u16()) + 1) * PAGE_SIZE_4K;
    let pa_2m = (u64::from(c.next_u8()) + 1) * BLOCK_SIZE_2M;
    let user_va_4k = (u64::from(c.next_u16()) + 1) * PAGE_SIZE_4K;
    let user_va_2m = (u64::from(c.next_u8()) + 1) * BLOCK_SIZE_2M;
    let kern_va_4k = TTBR1_MIN_VA | user_va_4k;
    let kern_va_2m = TTBR1_MIN_VA | user_va_2m;

    for writable_perm in [AccessPerms::KernelRw, AccessPerms::UserRw] {
        let wx_flags = MapFlags::new(
            writable_perm,
            true,
            pick_attr(c.next_u8()),
            pick_shareability(c.next_u8()),
        );
        assert_eq!(
            PageTableEntry::new_page_4k(pa_4k, wx_flags, true),
            Err(MapError::WxViolation),
            "4K leaf encoder must refuse W+X for {writable_perm:?}"
        );
        assert_eq!(
            PageTableEntry::new_block_2m(pa_2m, wx_flags, true),
            Err(MapError::WxViolation),
            "2M block encoder must refuse W+X for {writable_perm:?}"
        );
        let va4 = if writable_perm.is_user_accessible() {
            user_va_4k
        } else {
            kern_va_4k
        };
        let va2 = if writable_perm.is_user_accessible() {
            user_va_2m
        } else {
            kern_va_2m
        };
        assert_eq!(
            space.map_4k(va4, pa_4k, wx_flags),
            Err(MapError::WxViolation),
            "map_4k must refuse W+X"
        );
        assert_eq!(
            space.map_2m_block(va2, pa_2m, wx_flags),
            Err(MapError::WxViolation),
            "map_2m_block must refuse W+X"
        );
    }

    // 2. User-accessible pages in TTBR1 kernel high half must always be refused.
    for user_perm in [AccessPerms::UserRw, AccessPerms::UserRo] {
        let flags = MapFlags::new(
            user_perm,
            false,
            MemoryAttrIdx::NormalWriteBack,
            Shareability::InnerShareable,
        );
        assert_eq!(
            space.map_4k(kern_va_4k, pa_4k, flags),
            Err(MapError::UserMappingInKernelHalf)
        );
        assert_eq!(
            space.map_2m_block(kern_va_2m, pa_2m, flags),
            Err(MapError::UserMappingInKernelHalf)
        );
    }

    // 3. Non-canonical VA must always be refused.
    let non_canon_va = ((u64::from(c.next_u16().clamp(1, 0xFFFE))) << 48) | user_va_4k;
    assert_eq!(classify_va(non_canon_va), None);
    assert_eq!(
        space.map_4k(non_canon_va, pa_4k, MapFlags::kernel_data()),
        Err(MapError::NonCanonicalAddress)
    );

    // 4. Raw PageTableEntry::validate_wx fuzzing.
    for _ in 0..8 {
        let raw = c.next_u64();
        let pte = PageTableEntry::from_raw(raw);
        let res = pte.validate_wx();
        if pte.is_valid() {
            let perms = pte.access_perms();
            if perms.is_writable() && (!pte.is_pxn() || !pte.is_uxn()) {
                assert_eq!(res, Err(MapError::WxViolation));
            } else if perms.is_user_accessible() && !pte.is_pxn() {
                assert_eq!(res, Err(MapError::WxViolation));
            } else {
                assert_eq!(res, Ok(()));
            }
        } else {
            assert_eq!(res, Ok(()));
        }
    }

    // 5. Fuzzed sequence of 4 KiB and 2 MiB mappings/unmappings + invariant checks.
    let ops = usize::from(c.next_u8() % 20) + 4;
    for _ in 0..ops {
        let op = c.next_u8() % 5;
        let is_kernel_half = c.next_bool();
        let page_idx = u64::from(c.next_u8() % 32);
        let block_idx = u64::from(c.next_u8() % 8);
        let va_4k = if is_kernel_half {
            TTBR1_MIN_VA | (0x0001_0000_0000 + page_idx * PAGE_SIZE_4K)
        } else {
            0x0000_0010_0000 + page_idx * PAGE_SIZE_4K
        };
        let va_2m = if is_kernel_half {
            TTBR1_MIN_VA | (0x0002_0000_0000 + block_idx * BLOCK_SIZE_2M)
        } else {
            0x0000_2000_0000 + block_idx * BLOCK_SIZE_2M
        };
        let pa4 = 0x8000_0000 + u64::from(c.next_u16()) * PAGE_SIZE_4K;
        let pa2 = 0x8000_0000 + u64::from(c.next_u8()) * BLOCK_SIZE_2M;
        let perms = pick_perms(c.next_u8());
        let executable = c.next_bool();
        let flags = MapFlags::new(
            perms,
            executable,
            pick_attr(c.next_u8()),
            pick_shareability(c.next_u8()),
        );

        match op {
            0 => match space.map_4k(va_4k, pa4, flags) {
                Ok(entry) => {
                    assert!(
                        !(flags.perms.is_writable() && flags.executable),
                        "W^X violation must never succeed in map_4k"
                    );
                    assert_eq!(entry.validate_wx(), Ok(()));
                    if flags.perms.is_user_accessible() {
                        assert!(entry.is_pxn(), "all user 4K pages must set PXN=1");
                        assert!(entry.is_non_global(), "user TTBR0 pages must set nG=1");
                    }
                    let offset = u64::from(c.next_u16()) & 0xFFF;
                    let detail = space
                        .translate_detailed(va_4k + offset)
                        .expect("just-mapped 4K page must translate");
                    assert_eq!(detail.pa, pa4 + offset);
                    assert_eq!(detail.perms, flags.perms);
                    assert!(!detail.is_block_2m);
                    if flags.perms.is_user_accessible() {
                        assert!(detail.pxn, "translated user 4K page must report pxn=true");
                        assert_eq!(detail.region, VaRegion::UserLow);
                    }
                }
                Err(_) => {}
            },
            1 => match space.map_2m_block(va_2m, pa2, flags) {
                Ok(entry) => {
                    assert!(
                        !(flags.perms.is_writable() && flags.executable),
                        "W^X violation must never succeed in map_2m_block"
                    );
                    assert_eq!(entry.validate_wx(), Ok(()));
                    if flags.perms.is_user_accessible() {
                        assert!(entry.is_pxn(), "all user 2M blocks must set PXN=1");
                    }
                    let offset = u64::from(c.next_u16()) & 0xFFFF;
                    let detail = space
                        .translate_detailed(va_2m + offset)
                        .expect("just-mapped 2M block must translate");
                    assert_eq!(detail.pa, pa2 + offset);
                    assert!(detail.is_block_2m);
                    if flags.perms.is_user_accessible() {
                        assert!(detail.pxn, "translated user 2M block must report pxn=true");
                    }
                }
                Err(_) => {}
            },
            2 => {
                let _ = space.unmap_4k(va_4k);
            }
            3 => {
                let _ = space.unmap_2m_block(va_2m);
            }
            _ => {
                let _ = space.translate(va_4k);
                let _ = space.translate(va_2m);
            }
        }
    }

    // 6. Exercise TLBI shootdown plan coalescing.
    let page_count = usize::from(c.next_u8() % 40);
    let plan = TlbiShootdownPlan::for_va_range(asid, user_va_4k, page_count, c.next_bool(), 16);
    for op in plan.ops() {
        let _ = op.encode_operand();
    }
}

/// Mode 1: GICv3 distributor/redistributor/ICC & ARMv8 Generic Timer + 240 Hz VSync pacer.
fn fuzz_gicv3_and_arch_timer(c: &mut ByteCursor<'_>) {
    let num_cpus = usize::from(c.next_u8() % 4) + 1;
    let mut gic = GicV3::new(num_cpus);

    let freq_hz = match c.next_u8() % 4 {
        0 => TimerFreqHz::APPLE_SILICON_24MHZ,
        1 => TimerFreqHz::QEMU_VIRT_62_5MHZ,
        2 => TimerFreqHz::REF_100MHZ,
        _ => TimerFreqHz::new(u64::from(c.next_u32()).max(240)).unwrap(),
    };
    let mut timer = ArchTimer::new(freq_hz);

    // Overflow-safe conversions must never panic even at u64::MAX.
    let extreme = c.next_u64();
    let _ = freq_hz.ticks_to_ns(extreme);
    let _ = freq_hz.ns_to_ticks(extreme);
    let _ = freq_hz.ticks_to_us(extreme);
    let _ = freq_hz.us_to_ticks(extreme);
    let _ = freq_hz.ticks_to_ns(u64::MAX);
    let _ = freq_hz.ns_to_ticks(u64::MAX);

    // Zero-drift 240 Hz VSync pacer invariant: 240 frames sum to exact freq_hz.hz() ticks.
    let mut pacer = VsyncPacer240Hz::new(freq_hz, 0);
    let mut total_ticks = 0u64;
    for _ in 0..VSYNC_240HZ_RATE_HZ {
        total_ticks = total_ticks.saturating_add(pacer.next_frame_ticks());
    }
    assert_eq!(
        total_ticks,
        freq_hz.hz(),
        "240 Hz VSync pacer must accumulate exact CNTFRQ_EL0 ticks over 240 frames"
    );

    let steps = usize::from(c.next_u8() % 24) + 4;
    for _ in 0..steps {
        let cpu = usize::from(c.next_u8()) % (num_cpus + 1); // intentionally include OOB cpu
        let intid = u32::from(c.next_u16() % 1030);
        let _ = classify_intid(intid);
        match c.next_u8() % 10 {
            0 => {
                let _ = gic.enable_irq(cpu, intid);
            }
            1 => {
                let _ = gic.disable_irq(cpu, intid);
            }
            2 => {
                let _ = gic.set_priority(cpu, intid, c.next_u8());
            }
            3 => {
                let spi = SPI_MIN + (u32::from(c.next_u16()) % (SPI_MAX - SPI_MIN + 1));
                let _ = gic.route_spi(spi, cpu);
            }
            4 => {
                let _ = gic.set_pending(cpu, intid);
            }
            5 => {
                let _ = gic.set_pmr(cpu, c.next_u8());
            }
            6 => {
                let raw_sgi = c.next_u64();
                let decoded = Sgi1r::from_raw(raw_sgi);
                let reencoded = Sgi1r::from_raw(decoded.to_raw());
                assert_eq!(decoded, reencoded);
                let _ = gic.write_sgi1r(cpu, decoded);
            }
            7 => {
                if let Ok(acked) = gic.read_iar1(cpu) {
                    if acked != INTID_SPURIOUS {
                        assert!(acked <= SPI_MAX);
                        let _ = gic.write_eoir1(cpu, acked);
                    }
                }
            }
            8 => {
                let _ = gic.write_eoir1(cpu, intid);
            }
            _ => {
                let delta_us = u64::from(c.next_u16());
                timer.set_countdown_us(delta_us);
                timer.set_masked(c.next_bool());
                timer.advance_us(u64::from(c.next_u16()));
                let _ = timer.cntp_ctl_el0();
                if cpu < num_cpus {
                    let polled = timer.poll_irq(&mut gic, cpu).unwrap();
                    if timer.irq_asserted() {
                        assert_eq!(polled, Some(INTID_NON_SECURE_PHYS_TIMER));
                    } else {
                        assert_eq!(polled, None);
                    }
                }
            }
        }
    }
}

struct MockMmioBus {
    magic: u32,
    version: u32,
    device_id: u32,
    vendor_id: u32,
    config_gen: u32,
    device_features: u64,
    driver_features: u64,
    dev_feat_sel: u32,
    drv_feat_sel: u32,
    queue_sel: u32,
    queue_num_max: u32,
    queue_ready: [u32; 4],
    status: u32,
    accept_features_ok: bool,
    irq_status: u32,
}

impl MmioBus for MockMmioBus {
    fn read32(&self, offset: u32) -> u32 {
        match offset {
            REG_MAGIC_VALUE => self.magic,
            REG_VERSION => self.version,
            REG_DEVICE_ID => self.device_id,
            REG_VENDOR_ID => self.vendor_id,
            REG_CONFIG_GENERATION => self.config_gen,
            REG_DEVICE_FEATURES => {
                if self.dev_feat_sel == 0 {
                    self.device_features as u32
                } else {
                    (self.device_features >> 32) as u32
                }
            }
            REG_QUEUE_NUM_MAX => self.queue_num_max,
            REG_QUEUE_READY => self
                .queue_ready
                .get(self.queue_sel as usize)
                .copied()
                .unwrap_or(0),
            REG_INTERRUPT_STATUS => self.irq_status,
            REG_STATUS => self.status,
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
                        (self.driver_features & 0xFFFF_FFFF_0000_0000) | u64::from(value);
                } else {
                    self.driver_features =
                        (self.driver_features & 0x0000_0000_FFFF_FFFF) | (u64::from(value) << 32);
                }
            }
            REG_QUEUE_SEL => self.queue_sel = value,
            REG_QUEUE_READY => {
                if let Some(slot) = self.queue_ready.get_mut(self.queue_sel as usize) {
                    *slot = value;
                }
            }
            REG_STATUS => {
                if value == 0 {
                    self.status = 0;
                } else if !self.accept_features_ok && (value & STATUS_FEATURES_OK) != 0 {
                    self.status = value & !STATUS_FEATURES_OK;
                } else {
                    self.status = value;
                }
            }
            REG_INTERRUPT_ACK => self.irq_status &= !value,
            REG_QUEUE_NUM
            | REG_QUEUE_NOTIFY
            | REG_QUEUE_DESC_LOW
            | REG_QUEUE_DESC_HIGH
            | REG_QUEUE_DRIVER_LOW
            | REG_QUEUE_DRIVER_HIGH
            | REG_QUEUE_DEVICE_LOW
            | REG_QUEUE_DEVICE_HIGH => {}
            _ => {}
        }
    }
}

/// Mode 2: VirtIO 1.2 MMIO transport & Split Virtqueue — descriptor-chain cycle refusal.
fn fuzz_virtio_mmio_and_split_virtqueue(c: &mut ByteCursor<'_>) {
    // 1. Fuzz raw VirtioMmioHeader parsing.
    let _ = VirtioMmioHeader::parse(
        c.next_u64(),
        c.next_u32(),
        c.next_u32(),
        c.next_u32(),
        c.next_u32(),
        c.next_u32(),
    );

    // 2. Drive VirtIO 1.2 §3.1.1 init state machine over a fuzzed MockMmioBus.
    let dev_id = match c.next_u8() % 7 {
        0 => VirtioDeviceId::Net.as_u32(),
        1 => VirtioDeviceId::Block.as_u32(),
        2 => VirtioDeviceId::Console.as_u32(),
        3 => VirtioDeviceId::Rng.as_u32(),
        4 => VirtioDeviceId::Gpu.as_u32(),
        5 => VirtioDeviceId::Input.as_u32(),
        _ => VirtioDeviceId::Sound.as_u32(),
    };
    let offer_v1 = c.next_bool();
    let mut dev_feats = c.next_u64();
    if offer_v1 {
        dev_feats |= VIRTIO_F_VERSION_1;
    } else {
        dev_feats &= !VIRTIO_F_VERSION_1;
    }
    let mut bus = MockMmioBus {
        magic: VIRTIO_MMIO_MAGIC,
        version: VIRTIO_MMIO_VERSION_MODERN,
        device_id: dev_id,
        vendor_id: 0x554D_4551,
        config_gen: 0,
        device_features: dev_feats,
        driver_features: 0,
        dev_feat_sel: 0,
        drv_feat_sel: 0,
        queue_sel: 0,
        queue_num_max: 256,
        queue_ready: [0; 4],
        status: 0,
        accept_features_ok: c.next_bool(),
        irq_status: u32::from(c.next_u8() & 0x3),
    };

    if let Ok(mut transport) = VirtioMmioTransport::probe_and_reset(&mut bus, 0x0A00_0000) {
        let _ = transport.acknowledge(&mut bus);
        let _ = transport.driver(&mut bus);
        let neg = transport.negotiate_features(&mut bus, dev_feats, 0);
        if !offer_v1 {
            assert_eq!(neg, Err(VirtioError::MissingVersion1Feature));
            assert_eq!(transport.state(), VirtioInitState::Failed);
        } else if neg.is_ok() {
            let addrs = VirtqPhysicalAddrs {
                desc_addr: 0x4100_0000,
                driver_addr: 0x4100_1000,
                device_addr: 0x4100_2000,
            };
            let qsize = 1u16 << (3 + (c.next_u8() % 5)); // 8..=128
            let _ = transport.setup_queue(&mut bus, 0, qsize, addrs);
            let _ = transport.driver_ok(&mut bus);
            let _ = transport.notify_queue(&mut bus, 0);
            let _ = transport.ack_interrupt(&mut bus);
        }
    }

    // 3. SplitVirtqueue: strict descriptor-chain cycle refusal invariant.
    let qsize = 1u16 << (3 + (c.next_u8() % 5)); // 8, 16, 32, 64, 128
    let mut vq = SplitVirtqueue::new(qsize).expect("valid power-of-two queue size");

    let chain_len = usize::from(c.next_u8() % 4) + 2; // 2..=5
    let mut bufs = Vec::with_capacity(chain_len);
    for i in 0..chain_len {
        bufs.push(VirtqBuffer {
            addr: 0x4200_0000 + (i as u64) * 4096,
            len: u32::from(c.next_u16().max(1)),
            device_writable: c.next_bool(),
        });
    }

    let head = vq.submit_chain(&bufs).expect("valid chain must submit");
    assert_eq!(vq.validate_chain(head), Ok(chain_len));

    // Walk chain to find tail index and inject a malicious cycle back to head (or mid).
    let mut chain_nodes = Vec::with_capacity(chain_len);
    let mut cur = head;
    for _ in 0..chain_len {
        chain_nodes.push(cur);
        cur = vq.desc(cur).unwrap().next;
    }
    let tail = *chain_nodes.last().unwrap();
    let cycle_target = chain_nodes[usize::from(c.next_u8()) % chain_nodes.len()];
    {
        let tail_desc = vq.desc_mut(tail).unwrap();
        tail_desc.flags |= VRING_DESC_F_NEXT;
        tail_desc.next = cycle_target;
    }

    assert_eq!(
        vq.validate_chain(head),
        Err(VirtioError::DescriptorCycleDetected(cycle_target)),
        "SplitVirtqueue::validate_chain must refuse cyclic descriptor chains"
    );
    assert_eq!(
        vq.complete_chain(head, 64),
        Err(VirtioError::DescriptorCycleDetected(cycle_target)),
        "SplitVirtqueue::complete_chain must refuse cyclic descriptor chains"
    );
    vq.push_raw_used_elem(VirtqUsedElem {
        id: u32::from(head),
        len: 64,
    })
    .unwrap();
    assert_eq!(
        vq.pop_used(),
        Err(VirtioError::DescriptorCycleDetected(cycle_target)),
        "SplitVirtqueue::pop_used must refuse cyclic descriptor chains without mutating free-list"
    );

    // 4. Out-of-bounds descriptor next & unsupported indirect descriptor refusal.
    let mut vq2 = SplitVirtqueue::new(16).unwrap();
    let h2 = vq2.submit_chain(&bufs[..2]).unwrap();
    vq2.desc_mut(h2).unwrap().next = 16 + u16::from(c.next_u8());
    assert!(matches!(
        vq2.validate_chain(h2),
        Err(VirtioError::DescriptorOutOfBounds(_))
    ));
    vq2.desc_mut(h2).unwrap().flags |= VRING_DESC_F_INDIRECT;
    assert_eq!(
        vq2.validate_chain(h2),
        Err(VirtioError::UnsupportedIndirectDescriptor(h2))
    );

    // 5. Device command builders (Blk, Net, GPU 2D).
    let _ = VirtioBlkRequest::build_read(
        c.next_u64(),
        c.next_u64(),
        c.next_u64(),
        u32::from(c.next_u8()),
        c.next_u64(),
    );
    let _ = VirtioBlkRequest::build_write(
        c.next_u64(),
        c.next_u64(),
        c.next_u64(),
        u32::from(c.next_u8()),
        c.next_u64(),
    );
    let _ = VirtioNetHdr::build_tx_chain(c.next_u64(), c.next_u64(), u32::from(c.next_u16()));
    let _ = VirtioNetHdr::build_rx_chain(c.next_u64(), c.next_u64(), u32::from(c.next_u16()));
    if let Ok(cmd) = VirtioGpuResourceCreate2d::new(
        u32::from(c.next_u8()),
        VirtioGpuFormat::B8G8R8A8Unorm,
        u32::from(c.next_u16()),
        u32::from(c.next_u16()),
        c.next_u64(),
    ) {
        let _ = cmd.to_le_bytes();
    }
}

/// Mode 3: Devicetree Spec v0.4 FDT/DTB parser — zero-panic parsing + round-trip mutation.
fn fuzz_dtb_boot_zero_panic(c: &mut ByteCursor<'_>) {
    // 1. Direct raw fuzzing of arbitrary bytes into FdtHeader, FdtTree, and Aarch64BootInfo.
    let raw = c.remaining();
    let _ = FdtHeader::parse(raw);
    let _ = FdtTree::parse(raw);
    let _ = Aarch64BootInfo::from_dtb(raw);

    // 2. Synthesize a valid ARM64 QEMU virt-like DTB, verify clean parse, then mutate & re-parse.
    let mut b = FdtBuilder::new();
    b.boot_cpuid_phys(u32::from(c.next_u8() % 4));
    if c.next_bool() {
        b.add_mem_reservation(0x4000_0000, 0x0010_0000);
    }
    b.begin_node("")
        .prop_u32("#address-cells", 2)
        .prop_u32("#size-cells", 2)
        .begin_node("chosen")
        .prop_str("bootargs", "console=ttyAMA0 quiet")
        .prop_str("stdout-path", "/pl011@9000000")
        .end_node()
        .begin_node("memory@40000000")
        .prop_str("device_type", "memory")
        .prop_reg(&[(0x4000_0000, 0x4000_0000)], 2, 2)
        .end_node()
        .begin_node("cpus")
        .prop_u32("#address-cells", 1)
        .prop_u32("#size-cells", 0)
        .begin_node("cpu@0")
        .prop_str("device_type", "cpu")
        .prop_str("compatible", "arm,cortex-a76")
        .prop_str("enable-method", "psci")
        .prop_u32("reg", 0)
        .end_node()
        .end_node()
        .begin_node("intc@8000000")
        .prop_str("compatible", "arm,gic-v3")
        .prop_reg(&[(0x0800_0000, 0x1_0000), (0x080A_0000, 0xF6_0000)], 2, 2)
        .end_node()
        .begin_node("pl011@9000000")
        .prop_str_list("compatible", &["arm,pl011", "arm,primecell"])
        .prop_reg(&[(0x0900_0000, 0x1000)], 2, 2)
        .end_node()
        .begin_node("virtio_mmio@a000000")
        .prop_str("compatible", "virtio,mmio")
        .prop_reg(&[(0x0A00_0000, 0x200)], 2, 2)
        .prop_u32_list("interrupts", &[0, 16, 1])
        .end_node()
        .end_node();

    let mut dtb = b.finish();
    let info = Aarch64BootInfo::from_dtb(&dtb).expect("synthetic ARM64 DTB must parse cleanly");
    assert_eq!(info.cpu_count, 1);
    assert!(info.gicv3.is_some());
    assert!(info.pl011_uart.is_some());
    assert_eq!(info.virtio_mmio.len(), 1);

    // Mutate fuzzed offsets/bytes in the valid DTB to hit deep parser error paths without panicking.
    let mutations = c.next_bytes(32);
    if !dtb.is_empty() {
        for (i, &m) in mutations.iter().enumerate() {
            let idx = (usize::from(m) + i * 7) % dtb.len();
            dtb[idx] ^= m | 1;
        }
        let _ = Aarch64BootInfo::from_dtb(&dtb);
        let trunc_len = usize::from(c.next_u16()) % dtb.len();
        let _ = Aarch64BootInfo::from_dtb(&dtb[..trunc_len]);
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let mut cursor = ByteCursor::new(&data[1..]);

    match mode % 5 {
        0 => fuzz_paging_mmu_wx_and_pxn(&mut cursor),
        1 => fuzz_gicv3_and_arch_timer(&mut cursor),
        2 => fuzz_virtio_mmio_and_split_virtqueue(&mut cursor),
        3 => fuzz_dtb_boot_zero_panic(&mut cursor),
        _ => {
            fuzz_paging_mmu_wx_and_pxn(&mut cursor);
            fuzz_gicv3_and_arch_timer(&mut cursor);
            fuzz_virtio_mmio_and_split_virtqueue(&mut cursor);
            fuzz_dtb_boot_zero_panic(&mut cursor);
        }
    }
});
