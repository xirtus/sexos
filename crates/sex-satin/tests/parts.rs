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
    assert_eq!(q.get(qmd::SASS_VERSION), 0);
    assert_eq!(q.get(qmd::CTA_RASTER_WIDTH), 100);
    assert_eq!(q.get(qmd::CTA_RASTER_HEIGHT), 3);
    assert_eq!(q.get(qmd::CTA_THREAD_DIMENSION0), 64);
    assert_eq!(q.get(qmd::CTA_THREAD_DIMENSION1), 2);
    assert_eq!(q.get(qmd::REGISTER_COUNT_V), 24);
    assert_eq!(q.get(qmd::SHARED_MEMORY_SIZE), 0x1400);
    assert_eq!(q.get(qmd::TARGET_SM_CONFIG_SHARED_MEM_SIZE), 8 / 4 + 1);
    assert_eq!(q.get(qmd::MIN_SM_CONFIG_SHARED_MEM_SIZE), 8 / 4 + 1);
    assert_eq!(q.get(qmd::MAX_SM_CONFIG_SHARED_MEM_SIZE), 64 / 4 + 1);
    assert_eq!(q.get(qmd::PROGRAM_ADDRESS_LOWER), 0x1000);
    assert_eq!(q.get(qmd::PROGRAM_ADDRESS_UPPER), 2);
    assert_eq!(q.get(qmd::cb_size_shifted4(0)), 0x28);
    assert_eq!(q.get(qmd::RELEASE0_ENABLE), 1);
    assert_eq!(q.get(qmd::RELEASE0_PAYLOAD_LOWER), 7);
    // NAK starts QMD_GROUP_ID at zero and enables global caching only.
    assert_eq!(q.0[4] & 0x7f, 0x40);
    assert_eq!(q.get(qmd::SAMPLER_INDEX), 0);
    assert_eq!(q.get(qmd::INVALIDATE_INSTRUCTION_CACHE), 0);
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
    let mut l = launch();
    l.shared_bytes = 48 * 1024 + 1;
    assert_eq!(qmd::build(&l), Err(qmd::Error::Overflow("SHARED_MEMORY_SIZE")));
}

#[test]
fn qmd_smem_configuration_tracks_nvk_requested_size() {
    let mut l = launch();
    l.shared_bytes = 40 * 1024;
    let q = qmd::build(&l).unwrap();
    assert_eq!(q.get(qmd::MIN_SM_CONFIG_SHARED_MEM_SIZE), 64 / 4 + 1);
    assert_eq!(q.get(qmd::TARGET_SM_CONFIG_SHARED_MEM_SIZE), 64 / 4 + 1);
    assert_eq!(q.get(qmd::MAX_SM_CONFIG_SHARED_MEM_SIZE), 64 / 4 + 1);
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

#[test]
fn copy_engine_linear_packet_and_fence() {
    // Decode the method stream against clc7b5.h for an already-bound CE object.
    let words = push::copy_linear(0x12_0000_1000, 0x34_0000_2000, 64, 0x56_0000_3000, 7).unwrap();
    assert_eq!(words, [
        0x2003_8090, 0x56, 0x3000, 7, // SET_SEMAPHORE_A, B, PAYLOAD
        0x2004_8100, 0x12, 0x1000, 0x34, 0x2000, // OFFSET_IN and OFFSET_OUT
        0x2001_8106, 64, // LINE_LENGTH_IN
        0x2001_80c0, 0x0400_018e, // LAUNCH_DMA
    ]);
    let limit = 1 << 49;
    assert!(push::copy_linear(limit - 64, 0, 64, 64, 1).is_some());
    for (src, dst, bytes, fence) in [
        (limit - 63, 0, 64, 64), (0, u64::MAX, 1, 64), (0, 64, 0, 128),
        (0, 63, 64, 128), (64, 0, 64, 124), (0, 64, 64, 124),
        (0, 64, 64, 129), (0, 64, 64, limit),
    ] {
        assert!(push::copy_linear(src, dst, bytes, fence, 1).is_none());
    }
}

#[test]
fn copy_engine_r535_terminal_sys_fence() {
    assert_eq!(
        push::copy_terminal_sys_fence(0x1_2345_89ab_cdec, 0x1234_abcd),
        Some([
            0x2003_8090, 0x1_2345, 0x89ab_cdec, 0x1234_abcd,
            0x2001_80c0, 0x0400_000c,
        ]),
    );
    let irq = push::copy_terminal_sys_fence_irq(0x1_2345_89ab_cdec, 0x1234_abcd, true).unwrap();
    assert_eq!(&irq[..5], &push::copy_terminal_sys_fence(0x1_2345_89ab_cdec, 0x1234_abcd).unwrap()[..5]);
    assert_eq!(irq[5], 0x0400_004c);

    let limit = 1u64 << 49;
    assert!(push::copy_terminal_sys_fence(limit - 4, 1).is_some());
    for fence in [limit - 3, limit, u64::MAX, 0x1002] {
        assert_eq!(push::copy_terminal_sys_fence(fence, 1), None);
    }
}

#[test]
fn checked_copy_packet_submission() {
    use sex_satin::ring::{self, Channel, Ring};

    #[derive(Debug, PartialEq)]
    enum Event { Entry(u32, u64), Barrier, Put(usize, u32), Doorbell(u32) }
    struct Recorder(Vec<Event>);
    impl Channel for Recorder {
        fn write_entry(&mut self, slot: u32, entry: u64) { self.0.push(Event::Entry(slot, entry)); }
        fn write_userd(&mut self, offset: usize, value: u32) { self.0.push(Event::Put(offset, value)); }
        fn read_userd(&mut self, _: usize) -> Result<u32, ring::Error> { Ok(0) }
        fn barrier(&mut self) { self.0.push(Event::Barrier); }
        fn doorbell(&mut self, token: u32) { self.0.push(Event::Doorbell(token)); }
    }

    let mut ring = Ring::new(8, 0x77).unwrap();
    let mut ch = Recorder(Vec::new());
    let limit = 1u64 << 40;
    for (addr, words) in [(1, 13), (limit, 13), (limit - 48, 13), (0, 1 << 21), (0, 0)] {
        assert_eq!(ring.submit_push(&mut ch, addr, words), Err(ring::Error::InvalidSegment));
    }
    assert_eq!(ring.put(), 0);
    assert!(ch.0.is_empty());

    let packet = push::copy_linear(0x1000, 0x2000, 64, 0x3000, 1).unwrap();
    ring.submit_push(&mut ch, limit - 52, packet.len() as u32).unwrap();
    assert_eq!(ch.0, [Event::Entry(0, 0x0000_34ff_ffff_ffcc), Event::Barrier,
        Event::Put(ring::USERD_GP_PUT, 1), Event::Barrier, Event::Doorbell(0x77)]);
}

#[test]
fn unreadable_or_invalid_gp_get_never_reuses_a_ring_slot() {
    use sex_satin::ring::{Channel, Error, Ring};

    struct Recorder {
        get: Result<u32, Error>,
        writes: usize,
        doorbells: usize,
    }
    impl Channel for Recorder {
        fn write_entry(&mut self, _: u32, _: u64) { self.writes += 1; }
        fn write_userd(&mut self, _: usize, _: u32) {}
        fn read_userd(&mut self, _: usize) -> Result<u32, Error> { self.get }
        fn barrier(&mut self) {}
        fn doorbell(&mut self, _: u32) { self.doorbells += 1; }
    }

    let mut ring = Ring::new(2, 7).unwrap();
    let mut channel = Recorder { get: Ok(0), writes: 0, doorbells: 0 };
    ring.submit(&mut channel, &[0]).unwrap();
    for read in [Err(Error::ReadFailed), Ok(2)] {
        channel.get = read;
        assert_eq!(ring.submit(&mut channel, &[0]), Err(Error::ReadFailed));
        assert_eq!((ring.put(), channel.writes, channel.doorbells), (1, 1, 1));
    }
    channel.get = Ok(1);
    ring.submit(&mut channel, &[0]).unwrap();
    assert_eq!((ring.put(), channel.writes, channel.doorbells), (0, 2, 2));
}
