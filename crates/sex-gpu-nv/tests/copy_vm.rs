// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_gpu_nv::copy_vm::{build, Mapping, PAGE_BYTES, TABLE_PAGES, WINDOW_BYTES};
use sex_gpu_nv::pte::{Access, Aperture};

fn entry(page: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(page[offset..offset + 8].try_into().unwrap())
}

#[test]
fn maps_system_and_vram_pages_with_one_ga104_small_page_walk() {
    let mut images = [[0xff; PAGE_BYTES]; TABLE_PAGES];
    let window = (3 << 47) | (4 << 38) | (5 << 29) | (6 << 21);
    let source = Mapping {
        va: window + 0x1000, aperture: Aperture::CoherentSystem,
        backing: 0x5000_0000..0x5000_2000, page: 0x5000_0000, access: Access::ReadOnly,
    };
    let vram = Mapping {
        va: window + 0x1ff000, aperture: Aperture::LocalVideo,
        backing: 0x1234_0000..0x1234_1000, page: 0x1234_0000, access: Access::ReadWrite,
    };
    let root = build(&mut images, window, 0x4000..0x9000, &[source, vram]).unwrap();
    assert_eq!(root, 0x8000);
    // Walk the root, both upper directories, the small-table half of PD0,
    // and the two selected leaves at opposite ends of the page table.
    assert_eq!(entry(&images[4], 3 * 8), 0x702);
    assert_eq!(entry(&images[3], 4 * 8), 0x602);
    assert_eq!(entry(&images[2], 5 * 8), 0x502);
    assert_eq!(entry(&images[1], 6 * 16), 0);
    assert_eq!(entry(&images[1], 6 * 16 + 8), 0x402);
    assert_eq!(entry(&images[0], 8), 0x0500_00cd);
    assert_eq!(entry(&images[0], 511 * 8), 0x0123_4081);
    assert_eq!(entry(&images[0], 0), 0);
    assert_eq!(entry(&images[4], 32), 0);
}

#[test]
fn rejects_unowned_and_aliased_inputs_before_writing() {
    let mut images = [[0xab; PAGE_BYTES]; TABLE_PAGES];
    let unchanged = images;
    let mapping = |va, page| Mapping {
        va, aperture: Aperture::LocalVideo, backing: 0x4000..0x20000,
        page, access: Access::ReadWrite,
    };
    let window = 0x40_0000;
    for pair in [
        [mapping(window, 0x8000), mapping(window + 4096, 0x9000)], // aliases root
        [mapping(window, 0xb000), mapping(window + 4096, 0xb000)], // aliases data
        [mapping(window, 0xb000), mapping(window, 0xc000)],      // duplicates VA
        [mapping(window, 0xb000), mapping(window + WINDOW_BYTES, 0xc000)],
        [mapping(window, 0xb000), mapping(window + 4096, 0x20000)],
    ] {
        assert!(build(&mut images, window, 0x4000..0x9000, &pair).is_err());
        assert_eq!(images, unchanged);
    }
}

#[test]
fn stages_verified_pages_across_aperture_windows_and_stops_on_bad_readback() {
    use sex_gpu_nv::{copy_vm::stage, Error, Mmio};
    use std::collections::BTreeMap;

    struct Device {
        selector: u32,
        read_fault: bool,
        memory: BTreeMap<u64, u32>,
        selected: Vec<u32>,
    }
    impl Device {
        fn address(&self, offset: u32) -> u64 {
            assert!((0x700000..0x800000).contains(&offset));
            (u64::from(self.selector) << 16) + u64::from(offset - 0x700000)
        }
    }
    impl Mmio for Device {
        fn write(&mut self, index: u32, word: u32) {
            if index == 0x1700 {
                self.selector = word;
                self.selected.push(word);
            } else {
                self.memory.insert(self.address(index), word);
            }
        }
        fn read(&mut self, index: u32) -> u32 {
            if index == 0x1700 { return self.selector; }
            self.memory[&self.address(index)] ^ u32::from(self.read_fault)
        }
    }

    let mut images = [[0; PAGE_BYTES]; TABLE_PAGES];
    let window = 0x40_0000;
    let table_start = 0x18fd000;
    let source = Mapping {
        va: window, aperture: Aperture::CoherentSystem, backing: 0x5000_0000..0x5000_1000,
        page: 0x5000_0000, access: Access::ReadOnly,
    };
    for fault in [false, true] {
        let mut dev = Device {
            selector: 0x80, read_fault: fault, memory: BTreeMap::new(), selected: Vec::new(),
        };
        let result = unsafe { stage(&mut dev, &mut images, window, table_start..table_start + 0x5000,
                                    core::slice::from_ref(&source)) };
        assert_eq!(dev.selector, 0x80);
        if fault {
            assert_eq!(result, Err(Error::Gsp("PRAMIN page readback mismatch")));
            assert_eq!(dev.selected, [0x180, 0x80]);
            assert_eq!(dev.memory.len(), PAGE_BYTES / 4);
        } else {
            assert_eq!(result, Ok(0x1901000));
            assert_eq!(dev.selected, [0x180, 0x80, 0x180, 0x80, 0x180, 0x80, 0x190, 0x80, 0x190, 0x80]);
            assert_eq!(dev.memory.len(), TABLE_PAGES * PAGE_BYTES / 4);
            for (i, image) in images.iter().enumerate() {
                for (word_index, word) in image.chunks_exact(4).enumerate() {
                    let address = table_start + (i * PAGE_BYTES + word_index * 4) as u64;
                    assert_eq!(dev.memory[&address], u32::from_le_bytes(word.try_into().unwrap()));
                }
            }
        }
    }
}

#[test]
fn stages_coherent_copy_tables_at_the_owned_iova_without_mmio() {
    use sex_gpu_nv::{copy_vm::stage_coherent, Dma};
    let mut tables = [0xab; (TABLE_PAGES + 1) * PAGE_BYTES];
    let base = 0x1234_5678_0000;
    let window = (3 << 47) | (4 << 38) | (5 << 29) | (6 << 21);
    let mappings = [
        Mapping {
            va: window, aperture: Aperture::CoherentSystem,
            backing: 0x5000_0000..0x5000_1000, page: 0x5000_0000, access: Access::ReadOnly,
        },
        Mapping {
            va: window + 0x1000, aperture: Aperture::CoherentSystem,
            backing: 0x5000_1000..0x5000_2000, page: 0x5000_1000, access: Access::ReadWrite,
        },
    ];
    let root = unsafe { stage_coherent(&mut Dma::new(&mut tables, base), window, &mappings) }.unwrap();
    assert_eq!(root, base + 0x4000);
    assert_eq!(entry(&tables, 4 * PAGE_BYTES + 3 * 8), ((base + 0x3000) >> 4) | 0xc);
    assert_eq!(entry(&tables, 3 * PAGE_BYTES + 4 * 8), ((base + 0x2000) >> 4) | 0xc);
    assert_eq!(entry(&tables, 2 * PAGE_BYTES + 5 * 8), ((base + 0x1000) >> 4) | 0xc);
    assert_eq!(entry(&tables, PAGE_BYTES + 6 * 16), 0);
    assert_eq!(entry(&tables, PAGE_BYTES + 6 * 16 + 8), (base >> 4) | 0xc);
    assert_eq!(entry(&tables, 0), 0x0500_00cd);
    assert_eq!(entry(&tables, 8), 0x0500_018d);
    assert!(tables[TABLE_PAGES * PAGE_BYTES..].iter().all(|&byte| byte == 0xab));
}

#[test]
fn coherent_copy_tables_refuse_aliased_and_unqualified_dma_backing() {
    use sex_gpu_nv::{copy_vm::stage_coherent, Dma};
    let mut tables = [0xab; TABLE_PAGES * PAGE_BYTES];
    let base = 0x8000;
    let window = 0x400000;
    let mapping = |page| Mapping {
        va: window, aperture: Aperture::CoherentSystem,
        backing: page..page + PAGE_BYTES as u64, page, access: Access::ReadWrite,
    };
    for bus in [0, base + 1, (1 << 47) - 0x4000, u64::MAX] {
        assert!(unsafe { stage_coherent(&mut Dma::new(&mut tables, bus), window, &[mapping(0x10000)]) }.is_err());
    }
    for page in [base, base + 0x4000] {
        assert!(unsafe { stage_coherent(&mut Dma::new(&mut tables, base), window, &[mapping(page)]) }.is_err());
    }
    let short = &mut tables[..(TABLE_PAGES - 1) * PAGE_BYTES];
    assert!(unsafe { stage_coherent(&mut Dma::new(short, base), window, &[mapping(0x10000)]) }.is_err());
    assert!(tables.iter().all(|&byte| byte == 0xab));
}
