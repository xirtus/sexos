// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_gpu_nv::rm::{StaticInfo, STATIC_INFO_SIZE};

fn reply(regions: &[(u64, u64, u64, bool, bool)]) -> [u8; STATIC_INFO_SIZE] {
    let mut info = [0; STATIC_INFO_SIZE];
    info[840..844].copy_from_slice(&(regions.len() as u32).to_le_bytes());
    for (row, &(base, limit, reserved, iso, protected)) in info[848..].chunks_exact_mut(48).zip(regions) {
        row[..8].copy_from_slice(&base.to_le_bytes());
        row[8..16].copy_from_slice(&limit.to_le_bytes());
        row[16..24].copy_from_slice(&reserved.to_le_bytes());
        row[29] = iso as u8;
        row[30] = protected as u8;
    }
    info
}

#[test]
fn inventory_keeps_addresses_and_rm_restrictions() {
    let bytes = reply(&[(10, 19, 3, false, false), (0, 9, 0, true, false),
                        (20, 39, 0, true, true), (u64::MAX, u64::MAX, 0, false, false)]);
    let info = StaticInfo::parse(&bytes).unwrap();
    assert_eq!((info.fb_regions, info.fb_usable), (4, 11));
    assert_eq!(info.regions()[0].reserved, 3);
    assert!(info.regions()[2].protected);
    let usable: Vec<_> = info.usable_regions().map(|r| (r.base, r.limit, r.supports_iso)).collect();
    assert_eq!(usable, [(0, 9, true), (u64::MAX, u64::MAX, false)]);
    assert!(StaticInfo::parse(&reply(&[])).unwrap().regions().is_empty());
}

#[test]
fn malformed_inventory_is_rejected() {
    for bytes in [
        reply(&[(0, 0, 0, false, false); 17]),
        reply(&[(5, 4, 0, false, false)]),
        reply(&[(0, u64::MAX, 0, false, false)]),
        reply(&[(0, 0, 0, false, false), (1, u64::MAX, 0, false, false)]),
        reply(&[(1, 4, 5, false, false)]),
        reply(&[(8, 12, 0, false, false), (6, 8, 1, false, true)]),
    ] {
        assert!(StaticInfo::parse(&bytes).is_err());
    }
}

#[test]
fn display_heap_requires_both_capabilities_and_no_rm_restrictions() {
    for compressed in [false, true] {
        for iso in [false, true] {
            for protected in [false, true] {
                for reserved in [0, 1] {
                    let mut bytes = reply(&[(0, 65535, reserved, iso, protected)]);
                    bytes[848 + 28] = u8::from(compressed);
                    let info = StaticInfo::parse(&bytes).unwrap();
                    let region = &info.regions()[0];
                    let unrestricted = !protected && reserved == 0;
                    assert_eq!(region.supports_compressed, compressed);
                    assert_eq!(region.display_heap_eligible(), unrestricted && iso && compressed);
                    assert_eq!(info.fb_usable, if unrestricted { 65536 } else { 0 });
                }
            }
        }
    }
}

#[test]
fn display_slot_excludes_live_extents_and_survives_the_borrow() {
    use sex_gpu_nv::{display_vram::DisplayVram, layout::Range};
    let mut bytes = reply(&[(1, 0x7ffff, 0, true, false)]);
    bytes[848 + 28] = 1;
    let info = StaticInfo::parse(&bytes).unwrap();
    let mut owner = DisplayVram::default();
    let live = [Range { addr: 0x1ffff, size: 0x10002 }, Range { addr: 0x18000, size: 0x10000 }];
    assert!(owner.reserve_instance(&info, 0x50000, None).is_err());
    assert!(owner.reserve_instance(&info, 0x4ffff, Some(&live)).is_err());
    assert!(owner.instance().is_none());
    let instance = owner.reserve_instance(&info, 0x50000, Some(&live)).unwrap();
    assert_eq!(instance.extent(), Range { addr: 0x40000, size: 0x10000 });
    assert!(owner.reserve_instance(&info, 0x80000, Some(&[])).is_err());
    assert_eq!(owner.instance().unwrap().address(), 0x40000);
}

#[test]
fn display_slot_never_combines_fragments_or_uses_restricted_regions() {
    use sex_gpu_nv::{display_vram::DisplayVram, layout::Range};
    let mut bytes = reply(&[(0, 0x7fff, 0, true, false), (0x8000, 0xffff, 0, true, false),
                            (0x10000, 0x1ffff, 1, true, false), (0x20000, 0x2ffff, 0, false, false),
                            (0x40000, 0x4ffff, 0, true, false)]);
    for i in 0..5 { bytes[848 + i * 48 + 28] = 1; }
    let info = StaticInfo::parse(&bytes).unwrap();
    let mut owner = DisplayVram::default();
    for invalid in [Range { addr: 0, size: 0 }, Range { addr: u64::MAX, size: 1 }] {
        assert!(owner.reserve_instance(&info, 0x50000, Some(&[invalid])).is_err());
    }
    assert!(owner.reserve_instance(&info, 0x40000, Some(&[])).is_err());
    assert_eq!(owner.reserve_instance(&info, 0x50000, Some(&[])).unwrap().address(), 0x40000);
}

#[path = "../../../servers/sexgpu-nv/src/inventory.rs"]
mod inventory_receipts;

#[test]
fn native_receipts_fit_serial_records_and_cover_every_firmware_interval() {
    let mut descriptors = [(0, 0, 0, true, false); 16];
    for (i, desc) in descriptors.iter_mut().enumerate() {
        let base = (i as u64 + 1) << 56;
        *desc = (base, base + 0xffff, 0x10000, true, true);
    }
    let mut bytes = reply(&descriptors);
    for i in 0..16 { bytes[848 + i * 48 + 28] = 1; }
    let info = StaticInfo::parse(&bytes).unwrap();
    let layout = sex_gpu_nv::layout::FbLayout::compute(8 << 30, None, 1 << 20, 36 << 20).unwrap();
    let mut lines = Vec::new();
    inventory_receipts::emit(&info, &layout, |args| lines.push(args.to_string()));
    assert_eq!(lines.len(), 17);
    assert_eq!(lines[0], format!("[nvidia.rm.vram] regions=16 firmware_start={:#x} fb_bytes=0x200000000", layout.non_wpr_heap.addr));
    for (i, &(base, limit, _, _, _)) in descriptors.iter().enumerate() {
        assert_eq!(lines[i+1], format!("[nvidia.rm.vram.region] index={i} base={base:#x} limit_inclusive={limit:#x} reserved_bytes=0x10000 protected=1 iso=1 compressed=1"));
        assert!(lines[i+1].len() < 256);
    }
}

#[test]
fn copy_batch_and_display_share_one_owner_in_either_order() {
    use sex_gpu_nv::{display_vram::{DisplayVram, COPY_BATCH_BYTES}, layout::Range};
    let mut bytes = reply(&[(0, 0x3ffff, 0, true, false)]);
    bytes[848 + 28] = 1;
    bytes[1752..1760].copy_from_slice(&0x40000u64.to_le_bytes());
    let info = StaticInfo::parse(&bytes).unwrap();
    let scanout = [Range { addr: 0, size: 0xff01 }];
    for copy_first in [false, true] {
        let mut owner = DisplayVram::default();
        assert!(owner.reserve_copy_batch(&info, 0x40000, None).is_err());
        assert!(owner.reserve_copy_batch(&info, 0x17fff, Some(&scanout)).is_err());
        let batch = copy_first.then(|| owner.reserve_copy_batch(&info, 0x40000, Some(&scanout)).unwrap());
        let display = owner.reserve_instance(&info, 0x40000, Some(&scanout)).unwrap().extent();
        let batch = batch.unwrap_or_else(|| owner.reserve_copy_batch(&info, 0x40000, Some(&scanout)).unwrap());
        assert_eq!(batch.size, COPY_BATCH_BYTES);
        assert!(batch.end() <= display.addr || display.end() <= batch.addr);
        assert!(batch.addr >= scanout[0].end() && batch.addr % 4096 == 0);
        assert!(owner.reserve_copy_batch(&info, 0x40000, Some(&[])).is_err());
    }
}

#[test]
fn copy_batch_requires_one_complete_region_below_fb_and_firmware() {
    use sex_gpu_nv::display_vram::DisplayVram;
    let mut bytes = reply(&[(0, 0x3fff, 0, true, false), (0x4000, 0x7fff, 0, true, false),
                            (0x8000, 0xffff, 1, true, false), (0x10000, 0x17fff, 0, true, true),
                            (0x20000, 0x27fff, 0, true, false)]);
    for i in 0..5 { bytes[848 + i * 48 + 28] = 1; }
    bytes[1752..1760].copy_from_slice(&0x27fffu64.to_le_bytes());
    let mut owner = DisplayVram::default();
    assert!(owner.reserve_copy_batch(&StaticInfo::parse(&bytes).unwrap(), 0x28000, Some(&[])).is_err());
    bytes[1752..1760].copy_from_slice(&0x28000u64.to_le_bytes());
    let info = StaticInfo::parse(&bytes).unwrap();
    assert!(owner.reserve_copy_batch(&info, 0x27fff, Some(&[])).is_err());
    assert_eq!(owner.reserve_copy_batch(&info, 0x28000, Some(&[])).unwrap().addr, 0x20000);
}

#[test]
fn reserves_and_binds_scanout_without_overlapping_copy_or_inherited_buffers() {
    use sex_gpu_nv::{display_ramht::{linear_window_binding, SLOTS}, display_vram::DisplayVram, layout::Range};
    // Region map reported by the x17's v75 native R535 boot.
    let mut bytes = reply(&[
        (0, 0x207ffff, 0x2080000, false, false),
        (0x2080000, 0x1f28dffff, 0, true, false),
        (0x1f28e0000, 0x1f598ffff, 0x30b0000, true, false),
        (0x1f5990000, 0x1f59fffff, 0x70000, false, false),
        (0x1f5a00000, 0x1ffffffff, 0xa600000, false, false),
    ]);
    for index in [1, 2] { bytes[848 + index * 48 + 28] = 1; }
    bytes[1752..1760].copy_from_slice(&(8u64 << 30).to_le_bytes());
    let info = StaticInfo::parse(&bytes).unwrap();
    let inherited = [Range { addr: 0x2080000, size: 0x18000 }];
    let live = Some(inherited.as_slice());
    let firmware = 0x1f5a00000;
    for scanout_first in [false, true] {
        let mut owner = DisplayVram::default();
        let reserve_scanout = |owner: &mut DisplayVram| {
            let surface = owner.reserve_linear_scanout(&info, firmware, live, 1920, 1080).unwrap();
            let extent = surface.extent();
            let image = surface.image(0xbeef);
            assert_eq!((image.context, image.offset, image.pitch_bytes), (0xbeef, 0, 7680));
            assert_eq!(image.allocation_bytes, 0x7f0000);
            let r535 = surface.r535_absolute_image(0xbeef);
            assert_eq!((r535.context, r535.offset, r535.pitch_bytes),
                       (0xbeef, extent.addr, 7680));
            assert_eq!(r535.allocation_bytes, extent.size);
            let binding = linear_window_binding(&[[0; 2]; SLOTS], 2, 0xbeef, 1, 0x2000, extent, info.fb_length).unwrap();
            assert_eq!(binding.descriptor[1], (extent.addr >> 8) as u32);
            assert_eq!(binding.descriptor[3], ((extent.end() - 1) >> 8) as u32);
            extent
        };
        assert!(owner.reserve_linear_scanout(&info, firmware, None, 1920, 1080).is_err());
        let scanout = scanout_first.then(|| reserve_scanout(&mut owner));
        let sync = owner.reserve_sync_page(&info, firmware, live).unwrap().extent();
        let inst = owner.reserve_instance(&info, firmware, live).unwrap().extent();
        let copy = owner.reserve_copy_batch(&info, firmware, live).unwrap();
        let scanout = scanout.unwrap_or_else(|| reserve_scanout(&mut owner));
        assert!(owner.reserve_linear_scanout(&info, firmware, live, 1920, 1080).is_err());
        for exclusion in [inherited[0], inst, copy, sync] {
            assert!(scanout.end() <= exclusion.addr || exclusion.end() <= scanout.addr);
        }
    }
}

#[test]
fn stages_scanout_bars_and_padding_across_pramin_windows() {
    use sex_gpu_nv::{display_vram::DisplayVram, Error, Mmio};
    use std::collections::{BTreeMap, BTreeSet};

    struct Aperture {
        selector: u32,
        windows: BTreeSet<u32>,
        words: BTreeMap<u64, u32>,
        fault: Option<u64>,
    }

    impl Aperture {
        fn address(&self, register: u32) -> u64 {
            assert!((0x700000..0x800000).contains(&register));
            (u64::from(self.selector) << 16) + u64::from(register - 0x700000)
        }
    }

    impl Mmio for Aperture {
        fn write(&mut self, register: u32, word: u32) {
            if register == 0x1700 {
                self.selector = word;
            } else {
                self.windows.insert(self.selector);
                assert_eq!(self.words.insert(self.address(register), word), None);
            }
        }

        fn read(&mut self, register: u32) -> u32 {
            if register == 0x1700 { return self.selector; }
            let address = self.address(register);
            self.words[&address] ^ u32::from(self.fault == Some(address))
        }
    }

    let start = 0xf0000;
    let limit = 0x120000;
    let mut bytes = reply(&[(start, limit - 1, 0, true, false)]);
    bytes[848 + 28] = 1;
    bytes[1752..1760].copy_from_slice(&limit.to_le_bytes());
    let info = StaticInfo::parse(&bytes).unwrap();
    let width = 17;
    let height = 543;
    let active_row = [
        0xffff_ffff, 0xffff_ffff, 0xffff_ffff, 0xffff_ff00, 0xffff_ff00,
        0xff00_ffff, 0xff00_ffff, 0xff00_ff00, 0xff00_ff00, 0xffff_00ff,
        0xffff_00ff, 0xffff_0000, 0xffff_0000, 0xff00_00ff, 0xff00_00ff,
        0xff00_0000, 0xff00_0000,
    ];
    let mut scratch = [0xff; 4096];
    for fault in [None, Some(0x100000)] {
        let mut owner = DisplayVram::default();
        let mut device = Aperture {
            selector: 0x80, windows: BTreeSet::new(), words: BTreeMap::new(), fault,
        };
        assert_eq!(unsafe { owner.stage_scanout_test_pattern(&mut device, &mut scratch) },
                   Err(Error::Gsp("missing linear scanout reservation")));
        assert!(device.words.is_empty());

        let surface = owner.reserve_linear_scanout(&info, limit, Some(&[]), width, height).unwrap();
        let extent = surface.extent();
        let pitch = u64::from(surface.pitch_bytes());
        assert_eq!((extent.addr, extent.end(), pitch), (start, 0x110000, 128));

        let result = unsafe { owner.stage_scanout_test_pattern(&mut device, &mut scratch) };
        assert_eq!(device.selector, 0x80);
        assert_eq!(device.windows.iter().copied().collect::<Vec<_>>(), [0, 0x10]);
        let written_end = if let Some(failing_page) = fault {
            assert_eq!(result, Err(Error::Gsp("PRAMIN page readback mismatch")));
            failing_page + 4096
        } else {
            assert_eq!(result, Ok(()));
            extent.end()
        };
        assert_eq!(device.words.keys().copied().collect::<Vec<_>>(),
                   (start..written_end).step_by(4).collect::<Vec<_>>());
        for (&address, &actual) in &device.words {
            let offset = address - start;
            let x = (offset % pitch / 4) as usize;
            let expected = if offset / pitch < u64::from(height) {
                active_row.get(x).copied().unwrap_or(0)
            } else {
                0
            };
            assert_eq!(actual, expected, "VRAM address {address:#x}");
        }

        assert_eq!(unsafe { owner.stage_scanout_test_pattern(&mut device, &mut scratch) },
                   Err(Error::Gsp("scanout test pattern already attempted")));
        if fault.is_some() {
            let error = Error::Gsp("incomplete scanout surface");
            assert_eq!(unsafe { owner.bind_linear_scanout(&mut device, &mut scratch, 0, 1) }.unwrap_err(), error);
            assert_eq!(unsafe { owner.bind_scanout_and_sync(&mut device, &mut scratch, 0, 1, 2) }.unwrap_err(), error);
            assert_eq!(device.words.len(), ((written_end - start) / 4) as usize);
        }
        assert!(owner.reserve_linear_scanout(&info, limit, Some(&[]), width, height).is_err());
        assert_eq!(owner.reserve_sync_page(&info, limit, Some(&[])).unwrap().extent().addr, extent.end());
    }
}

#[test]
fn headless_copy_requires_correlated_evidence_and_reserves_past_inherited_vram() {
    use sex_gpu_nv::{boot::Report, display_vram::{DisplayVram, COPY_BATCH_BYTES},
                     head_state::HeadModes, layout::{FbLayout, Range}};
    let fb = 8u64 << 30;
    let mut bytes = reply(&[(0x2080000, 0x1f28dffff, 0, true, false)]);
    bytes[848 + 28] = 1;
    bytes[1752..1760].copy_from_slice(&fb.to_le_bytes());
    let info = StaticInfo::parse(&bytes).unwrap();
    let report = Report {
        chipset: 0x174, fb_size: fb, init_done: true, vga_workspace_raw: Some(0),
        layout: FbLayout::compute(fb, None, 1 << 20, 36 << 20).unwrap(),
        ..Report::default()
    };
    let sleeping = HeadModes { ip_version: 0x04010000, present: 15, sleep: 15, snooze: 0, awake: 0 };
    let awake = HeadModes { sleep: 14, awake: 1, ..sleeping };
    let inherited = [Range { addr: 0x2080000, size: 0x9000 }];
    let mut owner = DisplayVram::default();
    // These are fixture observations for the original exclusive simulated GPU epoch.
    unsafe {
        assert!(owner.reserve_headless_copy_batch(&info, &report, None, sleeping, &inherited).is_err());
        assert!(owner.reserve_headless_copy_batch(&info, &report, Some(false), sleeping, &inherited).is_err());
        assert!(owner.reserve_headless_copy_batch(&info, &report, Some(true), awake, &inherited).is_err());
        let mismatched = Report { fb_size: fb / 2, ..report };
        assert!(owner.reserve_headless_copy_batch(&info, &mismatched, Some(true), sleeping, &inherited).is_err());
        let zero_heap = Report { layout: FbLayout::default(), ..report };
        assert!(owner.reserve_headless_copy_batch(&info, &zero_heap, Some(true), sleeping, &inherited).is_err());
        let first = owner.reserve_headless_copy_batch(&info, &report, Some(true), sleeping, &inherited).unwrap();
        assert_eq!(first.extent(), Range { addr: 0x2089000, size: COPY_BATCH_BYTES });
        assert!(owner.reserve_headless_copy_batch(&info, &report, Some(true), sleeping, &inherited).is_err());
        let instance = owner.reserve_instance(&info, report.layout.non_wpr_heap.addr, Some(&inherited)).unwrap();
        assert!(first.extent().end() <= instance.extent().addr);
    }
}

#[test]
fn host_epoch_pins_one_copy_batch_and_skips_inherited_and_bar_roots() {
    use sex_gpu_nv::{boot::Report, display_vram::{DisplayVram, HostVramEpoch, COPY_BATCH_BYTES},
                     head_state::HeadModes, layout::{FbLayout, Range}};
    let fb = 8u64 << 30;
    let base = 0x2080000u64;
    let mut bytes = reply(&[(base, base + 0x2ffff, 0, true, false)]);
    bytes[848 + 28] = 1;
    bytes[1752..1760].copy_from_slice(&fb.to_le_bytes());
    bytes[2088..2096].copy_from_slice(&(base + 0x9000).to_le_bytes());
    let info = StaticInfo::parse(&bytes).unwrap();
    let report = Report { chipset: 0x174, fb_size: fb, init_done: true,
        vga_workspace_raw: Some(0), layout: FbLayout::compute(fb, None, 1 << 20, 36 << 20).unwrap(),
        ..Report::default() };
    let heads = HeadModes { ip_version: 0x04010000, present: 15, sleep: 15, snooze: 0, awake: 0 };
    let inherited = [Range { addr: base, size: 0x8000 }];
    let mut owner = DisplayVram::default();
    // Fixture represents a fresh, exclusively owned host GPU generation.
    let first = unsafe { HostVramEpoch::establish(&mut owner, &info, &report, Some(true), heads, &inherited) }
        .unwrap().reserve_copy_batch().unwrap();
    assert_eq!(first.extent(), Range { addr: base + 0xa000, size: COPY_BATCH_BYTES });
    drop(first);
    assert!(unsafe { HostVramEpoch::establish(&mut owner, &info, &report, Some(true), heads, &inherited) }
        .unwrap().reserve_copy_batch().is_err());

    for (reserved, protected) in [(1, false), (0, true)] {
        let mut restricted = reply(&[(base, base + 0x2ffff, reserved, true, protected)]);
        restricted[848 + 28] = 1;
        restricted[1752..1760].copy_from_slice(&fb.to_le_bytes());
        let restricted = StaticInfo::parse(&restricted).unwrap();
        let mut separate_owner = DisplayVram::default();
        assert!(unsafe { HostVramEpoch::establish(&mut separate_owner, &restricted, &report,
            Some(true), heads, &[]) }.unwrap().reserve_copy_batch().is_err());
    }
}

#[test]
fn fresh_headless_epoch_encodes_one_eight_page_memory_list_without_reusing_it() {
    use sex_gpu_nv::{boot::Report, display_vram::{DisplayVram, HostVramEpoch, COPY_BATCH_BYTES},
                     head_state::HeadModes, layout::FbLayout, memory_list::{self, Registration}, rm};
    let fb = 8u64 << 30;
    let base = 0x2080000u64;
    let mut bytes = reply(&[(base, base + 0x2ffff, 0, true, false)]);
    bytes[848 + 28] = 1;
    bytes[1752..1760].copy_from_slice(&fb.to_le_bytes());
    bytes[2088..2096].copy_from_slice(&(base + 0x9000).to_le_bytes());
    let info = StaticInfo::parse(&bytes).unwrap();
    let report = Report { chipset: 0x174, fb_size: fb, init_done: true,
        vga_workspace_raw: Some(0), layout: FbLayout::compute(fb, None, 1 << 20, 36 << 20).unwrap(),
        ..Report::default() };
    let heads = HeadModes { ip_version: 0x04010000, present: 15, sleep: 15, snooze: 0, awake: 0 };
    let mut owner = DisplayVram::default();
    // This fixture models the sole fresh host allocator. No host allocation
    // precedes it, so its inherited inventory is explicitly empty.
    assert!(unsafe { HostVramEpoch::establish(&mut owner, &info, &report, None, heads, &[]) }.is_err());
    let reservation = unsafe { HostVramEpoch::establish(&mut owner, &info, &report, Some(true), heads, &[]) }
        .unwrap().reserve_copy_batch().unwrap();
    let extent = reservation.extent();
    assert_eq!(extent.size, COPY_BATCH_BYTES);
    assert_ne!(extent.addr, info.bar1_pde_base);
    let registration = Registration { client: rm::CLIENT, device: rm::DEVICE,
        memory: 0x8200_c001, physical: extent.addr, bytes: extent.size };
    let mut body = [0u8; memory_list::MAX_BYTES];
    assert_eq!(registration.encode(&mut body), Ok(120));
    assert_eq!(u32::from_le_bytes(body[12..16].try_into().unwrap()), memory_list::CLASS);
    assert_eq!(u32::from_le_bytes(body[48..52].try_into().unwrap()), 8 << 16);
    for i in 0..8 {
        let at = 56 + 8 * i;
        assert_eq!(u64::from_le_bytes(body[at..at + 8].try_into().unwrap()), (extent.addr >> 12) + i as u64);
    }
    drop(reservation);
    assert!(unsafe { HostVramEpoch::establish(&mut owner, &info, &report, Some(true), heads, &[]) }
        .unwrap().reserve_copy_batch().is_err());
}

#[test]
fn inherited_firmware_exclusions_keep_the_raw_vga_floor_and_rm_bar1_page() {
    use sex_gpu_nv::{boot::Report, display_vram::{DisplayVram, FirmwareVramExclusions},
                     head_state::HeadModes, layout::{FbLayout, Range}};
    let fb = 8u64 << 30;
    let mut bytes = reply(&[(0x2080000, 0x1f28dffff, 0, true, false)]);
    bytes[848 + 28] = 1;
    bytes[1752..1760].copy_from_slice(&fb.to_le_bytes());
    bytes[2088..2096].copy_from_slice(&0x2089000u64.to_le_bytes());
    let info = StaticInfo::parse(&bytes).unwrap();
    let low_vga = 0x2090000u64;
    let raw = (low_vga >> 8) as u32 | 8;
    let report = Report {
        chipset: 0x174, fb_size: fb, init_done: true, vga_workspace_raw: Some(raw),
        layout: FbLayout::compute(fb, Some(raw), 1 << 20, 36 << 20).unwrap(),
        ..Report::default()
    };
    assert_eq!(report.layout.vga_workspace.addr, fb - 0x20000);
    let fixed = FirmwareVramExclusions::from_reports(&info, &report).unwrap();
    assert_eq!(fixed.ceiling, low_vga);
    assert_eq!(fixed.bar1_root, Range { addr: 0x2089000, size: 4096 });

    let heads = HeadModes { ip_version: 0x04010000, present: 15, sleep: 15, snooze: 0, awake: 0 };
    let inherited = [Range { addr: 0x2080000, size: 0x9000 }];
    let mut owner = DisplayVram::default();
    // Correlated native-boot fixtures and an explicit inherited allocation.
    assert!(unsafe { owner.reserve_headless_copy_batch(&info, &report, Some(true), heads, &inherited) }.is_err());
    let disabled = Report { vga_workspace_raw: Some(0), ..report };
    let extent = unsafe { owner.reserve_headless_copy_batch(&info, &disabled, Some(true), heads, &inherited) }
        .unwrap().extent();
    assert_eq!(extent.addr, fixed.bar1_root.end());

    for invalid_raw in [None, Some(u32::MAX), Some(8), Some((fb >> 8) as u32 | 8)] {
        let bad = Report { vga_workspace_raw: invalid_raw, ..report };
        assert!(FirmwareVramExclusions::from_reports(&info, &bad).is_err());
    }
    bytes[2088..2096].copy_from_slice(&(fb - 1).to_le_bytes());
    assert!(FirmwareVramExclusions::from_reports(&StaticInfo::parse(&bytes).unwrap(), &report).is_err());
    assert!(FbLayout::compute(fb, Some(u32::MAX), 1 << 20, 36 << 20).is_err());
}

#[test]
fn hdmi_candidates_fit_only_below_the_firmware_ceiling() {
    use sex_gpu_nv::{
        display_vram::{hdmi_vram_candidate, FirmwareVramExclusions, HdmiVramCandidate},
        layout::Range, scanout::HdmiMode,
    };

    let mut bytes = reply(&[(0x2080000, 0x1f28dffff, 0, true, false)]);
    bytes[848 + 28] = 1;
    bytes[1752..1760].copy_from_slice(&(8u64 << 30).to_le_bytes());
    let info = StaticInfo::parse(&bytes).unwrap();
    let mut firmware = FirmwareVramExclusions {
        ceiling: 0x2900000,
        bar1_root: Range { addr: 0x2089000, size: 4096 },
    };
    for (mode, size) in [(HdmiMode::P720p60, 0x390000), (HdmiMode::P1080p60, 0x7f0000)] {
        assert_eq!(hdmi_vram_candidate(&info, &firmware, mode).unwrap(), HdmiVramCandidate {
            instance: Range { addr: 0x2090000, size: 0x10000 },
            scanout: Range { addr: 0x20a0000, size },
            sync: Range { addr: 0x2080000, size: 4096 },
        });
    }
    firmware.ceiling = 0x2430000;
    assert!(hdmi_vram_candidate(&info, &firmware, HdmiMode::P720p60).is_ok());
    assert!(hdmi_vram_candidate(&info, &firmware, HdmiMode::P1080p60).is_err());
    firmware.ceiling = 0x242ffff;
    assert!(hdmi_vram_candidate(&info, &firmware, HdmiMode::P720p60).is_err());
}

#[test]
fn copy_pool_preflight_reads_only_the_current_pramin_selector_and_gpu_identity() {
    use sex_gpu_nv::{boot::Report, display_vram::{observe_headless_copy_pool, COPY_BATCH_BYTES},
                     head_state::HeadModes, layout::{FbLayout, Range}, regs, Error, Mmio};

    struct Registers { boot0: u32, selector: u32, reads: Vec<u32> }
    impl Mmio for Registers {
        fn read(&mut self, offset: u32) -> u32 {
            self.reads.push(offset);
            match offset {
                regs::PMC_BOOT_0 => self.boot0,
                0x1700 => self.selector,
                _ => panic!("unexpected PRAMIN preflight read"),
            }
        }
        fn write(&mut self, _: u32, _: u32) { panic!("preflight must never write"); }
    }

    let fb = 8u64 << 30;
    let mut bytes = reply(&[(0x2080000, 0x1f28dffff, 0, true, false)]);
    bytes[848 + 28] = 1;
    bytes[1752..1760].copy_from_slice(&fb.to_le_bytes());
    bytes[2088..2096].copy_from_slice(&0x2080000u64.to_le_bytes());
    let info = StaticInfo::parse(&bytes).unwrap();
    let boot0 = 0xb74000a1;
    let report = Report {
        boot0, chipset: 0x174, fb_size: fb, init_done: true, vga_workspace_raw: Some(0),
        layout: FbLayout::compute(fb, None, 1 << 20, 36 << 20).unwrap(),
        ..Report::default()
    };
    let heads = HeadModes { ip_version: 0x04010000, present: 15, sleep: 15, snooze: 0, awake: 0 };
    let mut dev = Registers { boot0, selector: 0x20, reads: Vec::new() };

    for (disjoint, generation, observed) in [
        (None, report, false),
        (Some(false), report, false),
        (Some(true), Report { unloaded_wpr2: true, ..report }, false),
        (Some(true), Report { boot_fault_seen: true, ..report }, false),
        (Some(true), report, true),
    ] {
        assert!(observe_headless_copy_pool(&mut dev, &info, &generation, disjoint, heads, observed).is_err());
    }
    assert!(dev.reads.is_empty());

    let sample = observe_headless_copy_pool(&mut dev, &info, &report, Some(true), heads, false).unwrap();
    assert_eq!(sample.current_pramin_base, 0x200000);
    assert_eq!(sample.firmware_pool_candidate, Range { addr: 0x2081000, size: COPY_BATCH_BYTES });
    assert_eq!(dev.reads, [regs::PMC_BOOT_0, 0x1700]);

    for (selector, reason) in [
        (u32::MAX, "PRAMIN selector unreadable"),
        (0x02000000, "PRAMIN window is not targeting local VRAM"),
        ((fb >> 16) as u32, "PRAMIN window outside local VRAM"),
    ] {
        dev.selector = selector;
        assert_eq!(observe_headless_copy_pool(&mut dev, &info, &report, Some(true), heads, false),
                   Err(Error::Gsp(reason)));
    }
    dev.boot0 ^= 1;
    assert_eq!(observe_headless_copy_pool(&mut dev, &info, &report, Some(true), heads, false),
               Err(Error::Gsp("unverified GA104 PRAMIN device")));
}

#[test]
fn boot_copy_pool_requires_the_complete_x17_partition() {
    use sex_gpu_nv::{
        boot::Report, display_vram::{qualify_boot_copy_pool, DisplayVram, HostVramEpoch},
        head_state::HeadModes, layout::{FbLayout, Range},
    };

    let fb = 8u64 << 30;
    let partition = [
        (0, 0x207ffff, 0x2080000, false, false),
        (0x2080000, 0x1f28dffff, 0, true, false),
        (0x1f28e0000, 0x1f598ffff, 0x30b0000, true, false),
        (0x1f5990000, 0x1f59fffff, 0x70000, false, false),
        (0x1f5a00000, 0x1ffffffff, 0xa600000, false, false),
    ];
    let encode = |regions: &[_], bar1: u64, bar2: u64| {
        let mut bytes = reply(regions);
        bytes[848 + 48 + 28] = 1;
        bytes[848 + 2 * 48 + 28] = 1;
        bytes[1752..1760].copy_from_slice(&fb.to_le_bytes());
        bytes[2088..2096].copy_from_slice(&bar1.to_le_bytes());
        bytes[2096..2104].copy_from_slice(&bar2.to_le_bytes());
        StaticInfo::parse(&bytes).unwrap()
    };
    let bar1 = 0x1f44a6000;
    let bar2 = 0x1f5993000;
    let report = Report {
        chipset: 0x174, fb_size: fb, init_done: true, vga_workspace_raw: Some(1),
        layout: FbLayout::compute(fb, Some(1), 1 << 20, 36 << 20).unwrap(),
        ..Report::default()
    };
    let info = encode(&partition, bar1, bar2);
    assert_eq!(qualify_boot_copy_pool(&info, &report),
        Ok(Range { addr: 0x2080000, size: 0x1f28e0000 - 0x2080000 }));
    let heads = HeadModes { ip_version: 0x04010000, present: 15, sleep: 15, snooze: 0, awake: 0 };
    let mut owner = DisplayVram::default();
    let mut epoch = unsafe { HostVramEpoch::establish(&mut owner, &info, &report, Some(true), heads, &[]) }.unwrap();
    assert_eq!(epoch.reserve_copy_batch().unwrap().extent(),
        Range { addr: 0x2080000, size: 0x8000 });

    let mut missing_page = partition;
    missing_page[1].0 += 4096;
    let mut partial_carveout = partition;
    partial_carveout[0].2 -= 4096;
    let mut second_host_region = partition;
    second_host_region[2].2 = 0;
    for bad in [
        encode(&missing_page, bar1, bar2),
        encode(&partial_carveout, bar1, bar2),
        encode(&second_host_region, bar1, bar2),
        encode(&partition[..4], bar1, bar2),
        encode(&partition, 0x2080000, bar2),
        encode(&partition, bar1, 0x2080000),
        encode(&partition, bar1, bar1),
        encode(&partition, bar1, 0),
    ] {
        assert!(qualify_boot_copy_pool(&bad, &report).is_err());
    }
    let vga_inside = Report { vga_workspace_raw: Some(0x20908), ..report };
    assert!(qualify_boot_copy_pool(&info, &vga_inside).is_err());
}
