// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! QMD construction, push-buffer words and the heap allocator.
use sex_satin::heap::{Error as HeapError, Heap, Kind};
use sex_satin::push::{self, Push};
use sex_satin::qmd::{self, Launch};

fn launch() -> Launch {
    Launch {
        program: 0x2_0000_1000,
        regs: 24,
        local_size: [64, 2, 1],
        groups: [100, 3, 1],
        shared_bytes: 5000,
        barriers: 1,
        root: 0x2_0000_2000,
        root_bytes: 0x280,
        release: Some((0x2_0000_3000, 7)),
    }
}

#[test]
fn qmd_fields_land_where_nvidia_says() {
    let q = qmd::build(&launch()).unwrap();
    assert_eq!(q.get(qmd::QMD_MAJOR_VERSION), 3);
    assert_eq!(q.get(qmd::QMD_VERSION), 0);
    assert_eq!(q.get(qmd::SASS_VERSION), 0x86);
    assert_eq!(q.get(qmd::CTA_RASTER_WIDTH), 100);
    assert_eq!(q.get(qmd::CTA_RASTER_HEIGHT), 3);
    assert_eq!(q.get(qmd::CTA_THREAD_DIMENSION0), 64);
    assert_eq!(q.get(qmd::CTA_THREAD_DIMENSION1), 2);
    assert_eq!(q.get(qmd::REGISTER_COUNT_V), 24);
    assert_eq!(q.get(qmd::SHARED_MEMORY_SIZE), 0x1400);
    assert_eq!(q.get(qmd::TARGET_SM_CONFIG_SHARED_MEM_SIZE), 8 / 4 + 1);
    assert_eq!(q.get(qmd::MAX_SM_CONFIG_SHARED_MEM_SIZE), 100 / 4 + 1);
    assert_eq!(q.get(qmd::PROGRAM_ADDRESS_LOWER), 0x1000);
    assert_eq!(q.get(qmd::PROGRAM_ADDRESS_UPPER), 2);
    assert_eq!(q.get(qmd::cb_size_shifted4(0)), 0x28);
    assert_eq!(q.get(qmd::RELEASE0_ENABLE), 1);
    assert_eq!(q.get(qmd::RELEASE0_PAYLOAD_LOWER), 7);
    // Word 4 holds QMD_GROUP_ID (bits 133:128) and SM_GLOBAL_CACHING_ENABLE (134).
    assert_eq!(q.0[4] & 0x7f, 0x7f);
    // Constant buffer 0 starts at bit 1024, word 32.
    assert_eq!(q.0[32], 0x2000);
    assert_eq!(q.bytes().len(), 256);
}

#[test]
fn qmd_refuses_bad_launches() {
    let mut l = launch();
    l.program += 4;
    assert_eq!(qmd::build(&l), Err(qmd::Error::Align("program")));
    let mut l = launch();
    l.local_size = [1024, 2, 1];
    assert_eq!(qmd::build(&l), Err(qmd::Error::Overflow("CTA_THREAD_DIMENSION")));
    let mut l = launch();
    l.shared_bytes = 200 * 1024;
    assert_eq!(qmd::build(&l), Err(qmd::Error::Overflow("SHARED_MEMORY_SIZE")));
    let mut l = launch();
    l.groups = [1, 1 << 16, 1];
    assert_eq!(qmd::build(&l), Err(qmd::Error::Overflow("CTA_RASTER_HEIGHT")));
}

#[test]
fn method_headers() {
    // SET_OBJECT on subchannel 1, one argument: SEC_OP 1, count 1, subc 1, addr 0.
    assert_eq!(push::header(1, 1, 0, 1), 0x2001_2000);
    let mut w = [0u32; 8];
    let mut p = Push::new(&mut w);
    p.inc(push::SUBC_COMPUTE, push::method::SEND_PCAS_A, &[0x1234]).unwrap();
    p.immd(push::SUBC_COMPUTE, push::method::SEND_SIGNALING_PCAS2_B, 3).unwrap();
    assert_eq!(p.words(), &[0x2001_20ad, 0x1234, 0x8003_20b0]);
    let mut tiny = [0u32; 1];
    assert_eq!(Push::new(&mut tiny).inc(1, 0, &[1]), Err(push::Error::Full));
}

#[test]
fn gpfifo_entry() {
    let e = push::gp_entry(0x12_3456_7890, 100);
    assert_eq!(e as u32, 0x3456_7890);
    assert_eq!((e >> 32) as u32 & 0xff, 0x12);
    assert_eq!((e >> 42) as u32, 100);
}

#[test]
fn heap_allocates_frees_and_merges() {
    let mut h = Heap::new(Kind::Vram, 0x1000_0000, 1 << 20);
    let a = h.alloc(1000, 256).unwrap();
    let b = h.alloc(4096, 4096).unwrap();
    let c = h.alloc(256, 256).unwrap();
    assert_eq!(a, 0x1000_0000);
    assert_eq!(b % 4096, 0);
    assert!(c > a && c != b);
    h.free(b, 4096).unwrap();
    assert_eq!(h.free(b, 4096), Err(HeapError::NotAllocated));
    h.free(a, 1000).unwrap();
    h.free(c, 256).unwrap();
    assert_eq!(h.used(), 0);
    // Everything merged back: the whole heap is one block again.
    assert_eq!(h.alloc(1 << 20, 256).unwrap(), 0x1000_0000);
    assert_eq!(h.alloc(256, 256), Err(HeapError::OutOfMemory));
    assert_eq!(Kind::VramMapped.vk_flags(), 0x7);
}

#[test]
fn heap_full_free_list_fails_without_losing_memory() {
    // 127 holes plus the tail fill all 128 free-list slots.
    let mut h = Heap::new(Kind::Vram, 0, 1 << 20);
    let blocks: Vec<u64> = (0..254).map(|_| h.alloc(256, 256).unwrap()).collect();
    for b in blocks.iter().step_by(2) {
        h.free(*b, 256).unwrap();
    }
    let used = h.used();
    // Only the tail fits, and only by splitting it: there is no slot for that.
    assert_eq!(h.alloc(512, 4096), Err(HeapError::TooFragmented));
    assert_eq!(h.used(), used);
    // Nothing was lost: the tail still serves an allocation that needs no split.
    assert!(h.alloc(128 * 1024, 256).is_ok());
}
