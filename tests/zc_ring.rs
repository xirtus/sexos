// SPDX-License-Identifier: GPL-3.0-only
//! Host unit tests for the kernel zero-copy SPSC capability transport ring (`zc_ring`).

#[path = "../kernel/src/zc_ring.rs"]
mod zc_ring;
use std::mem::{align_of, size_of};
use std::sync::Arc;
use std::thread;
use zc_ring::{ZcDesc, ZcRing};

fn make_desc(seq: u64) -> ZcDesc {
    ZcDesc::new(
        (seq as u32).wrapping_mul(4096),
        ((seq & 0xFFF) as u32) + 64,
        (seq & 0xFFFF) as u16,
        ((seq >> 16) & 0xFFFF) as u16,
        (seq as u32) ^ 0xA5A5_5A5A,
        seq.wrapping_mul(0x9E37_79B9_7F4A_7C15),
    )
}

#[test]
fn layout_and_cache_alignment() {
    assert_eq!(size_of::<ZcDesc>(), 24);
    assert_eq!(align_of::<ZcDesc>(), 8);
    assert_eq!(align_of::<ZcRing<16>>(), 64);
    assert_eq!(align_of::<ZcRing<256>>(), 64);
    assert_eq!(ZcDesc::default(), ZcDesc::ZERO);

    let ring: ZcRing<8> = ZcRing::default();
    assert_eq!(ring.capacity(), 8);
    assert_eq!(ring.len(), 0);
    assert_eq!(ring.free_space(), 8);
    assert!(ring.is_empty());
    assert!(!ring.is_full());
    assert!(!ring.needs_doorbell());
}

#[test]
fn full_empty_backpressure_and_fifo() {
    let ring: ZcRing<4> = ZcRing::new();
    assert_eq!(ring.try_pop(), None);

    for i in 0..4u64 {
        assert!(ring.try_push(make_desc(i)));
        assert_eq!(ring.len(), (i + 1) as usize);
        assert_eq!(ring.free_space(), 4 - (i + 1) as usize);
    }
    assert!(ring.is_full());
    assert!(!ring.is_empty());

    // Backpressure: ring is full, further pushes must fail without corrupting existing entries.
    assert!(!ring.try_push(make_desc(999)));
    assert_eq!(ring.push_batch(&[make_desc(1000), make_desc(1001)]), 0);
    assert_eq!(ring.len(), 4);
    assert_eq!(ring.free_space(), 0);

    for i in 0..4u64 {
        assert_eq!(ring.try_pop(), Some(make_desc(i)));
        assert_eq!(ring.len(), 3 - i as usize);
        assert_eq!(ring.free_space(), i as usize + 1);
    }
    assert!(ring.is_empty());
    assert_eq!(ring.try_pop(), None);
}

#[test]
fn batch_submit_reap_and_partial_fills() {
    let ring: ZcRing<8> = ZcRing::new();
    assert_eq!(ring.push_batch(&[]), 0);
    let mut empty_out = [];
    assert_eq!(ring.pop_batch(&mut empty_out), 0);

    let batch1: Vec<ZcDesc> = (0..5).map(make_desc).collect();
    assert_eq!(ring.push_batch(&batch1), 5);
    assert_eq!(ring.len(), 5);
    assert_eq!(ring.free_space(), 3);

    // Attempt to push 6 when only 3 slots remain -> partial submit of 3.
    let batch2: Vec<ZcDesc> = (5..11).map(make_desc).collect();
    assert_eq!(ring.push_batch(&batch2), 3);
    assert!(ring.is_full());
    assert_eq!(ring.free_space(), 0);

    // Reap 3, then reap remaining 5 (asking for 10 -> gets 5).
    let mut out = [ZcDesc::ZERO; 10];
    assert_eq!(ring.pop_batch(&mut out[..3]), 3);
    for i in 0..3 {
        assert_eq!(out[i], make_desc(i as u64));
    }
    assert_eq!(ring.len(), 5);

    assert_eq!(ring.pop_batch(&mut out), 5);
    for i in 0..5 {
        assert_eq!(out[i], make_desc((i + 3) as u64));
    }
    assert!(ring.is_empty());
    assert_eq!(ring.pop_batch(&mut out), 0);
}

#[test]
fn slot_and_u32_counter_wraparound() {
    // 1) Multi-cycle slot wraparound on a tiny ring (N = 4).
    let ring: ZcRing<4> = ZcRing::new();
    let mut next_push = 0u64;
    let mut next_pop = 0u64;
    for _round in 0..64 {
        let mut chunk = [ZcDesc::ZERO; 3];
        for item in &mut chunk {
            *item = make_desc(next_push);
            next_push += 1;
        }
        assert_eq!(ring.push_batch(&chunk), 3);
        let mut out = [ZcDesc::ZERO; 3];
        assert_eq!(ring.pop_batch(&mut out), 3);
        for item in out {
            assert_eq!(item, make_desc(next_pop));
            next_pop += 1;
        }
    }
    assert!(ring.is_empty());

    // 2) Explicit u32::MAX -> 0 counter wraparound via with_offset().
    let wrap_ring: ZcRing<8> = ZcRing::with_offset(u32::MAX - 3);
    assert!(wrap_ring.is_empty());
    assert_eq!(wrap_ring.free_space(), 8);

    // Push 6 descriptors crossing u32::MAX -> 0 (indices MAX-3, MAX-2, MAX-1, MAX, 0, 1).
    let cross: Vec<ZcDesc> = (100..106).map(make_desc).collect();
    assert_eq!(wrap_ring.push_batch(&cross), 6);
    assert_eq!(wrap_ring.len(), 6);
    assert_eq!(wrap_ring.free_space(), 2);
    assert!(wrap_ring.needs_doorbell());

    // Fill the remaining 2 slots via try_push (indices 2, 3).
    assert!(wrap_ring.try_push(make_desc(106)));
    assert!(wrap_ring.try_push(make_desc(107)));
    assert!(wrap_ring.is_full());
    assert!(!wrap_ring.try_push(make_desc(108)));

    // Drain 5 via pop_batch (crossing u32::MAX -> 0 on the consumer side too), then 3 via try_pop.
    let mut reaped = [ZcDesc::ZERO; 5];
    assert_eq!(wrap_ring.pop_batch(&mut reaped), 5);
    for (i, &d) in reaped.iter().enumerate() {
        assert_eq!(d, make_desc(100 + i as u64));
    }
    for i in 5..8u64 {
        assert_eq!(wrap_ring.try_pop(), Some(make_desc(100 + i)));
    }
    assert!(wrap_ring.is_empty());
    assert_eq!(wrap_ring.try_pop(), None);
}

#[test]
fn single_doorbell_coalescing() {
    let ring: ZcRing<8> = ZcRing::new();
    assert!(!ring.needs_doorbell());

    // Empty batch on empty ring must not arm doorbell.
    assert_eq!(ring.push_batch(&[]), 0);
    assert!(!ring.needs_doorbell());

    // First push (empty -> non-empty) arms doorbell; second push coalesces.
    assert!(ring.try_push(make_desc(1)));
    assert!(ring.try_push(make_desc(2)));
    assert!(ring.needs_doorbell(), "empty -> non-empty must trigger doorbell once");
    assert!(!ring.needs_doorbell(), "doorbell must clear after read");

    // Additional pushes while ring is still non-empty must NOT re-arm doorbell.
    assert!(ring.try_push(make_desc(3)));
    assert_eq!(ring.push_batch(&[make_desc(4), make_desc(5)]), 2);
    assert!(!ring.needs_doorbell(), "non-empty pushes must coalesce without extra doorbell");

    // Partial drain leaves ring non-empty -> subsequent push must still NOT re-arm doorbell.
    assert_eq!(ring.try_pop(), Some(make_desc(1)));
    assert_eq!(ring.try_pop(), Some(make_desc(2)));
    assert!(ring.try_push(make_desc(6)));
    assert!(!ring.needs_doorbell());

    // Fill to capacity and verify rejected push does not arm doorbell.
    let filler: Vec<ZcDesc> = (7..11).map(make_desc).collect();
    assert_eq!(ring.push_batch(&filler), 4);
    assert!(ring.is_full());
    assert!(!ring.try_push(make_desc(99)));
    assert!(!ring.needs_doorbell());

    // Drain completely back to empty.
    let mut drain = [ZcDesc::ZERO; 8];
    assert_eq!(ring.pop_batch(&mut drain), 8);
    assert!(ring.is_empty());
    assert!(!ring.needs_doorbell());

    // Next batch on empty ring transitions empty -> non-empty -> single doorbell again!
    assert_eq!(ring.push_batch(&[make_desc(20), make_desc(21), make_desc(22)]), 3);
    assert!(ring.needs_doorbell(), "batch empty -> non-empty must arm doorbell once");
    assert!(!ring.needs_doorbell());
}

#[test]
fn multithreaded_spsc_stress_100k_fifo() {
    const TOTAL: u64 = 100_000;
    let ring = Arc::new(ZcRing::<64>::new());
    let producer_ring = Arc::clone(&ring);

    let producer = thread::spawn(move || {
        let mut sent = 0u64;
        let mut doorbells = 0u64;
        let mut batch = [ZcDesc::ZERO; 16];
        while sent < TOTAL {
            if sent % 32 == 0 {
                // Exercise single-item try_push path periodically.
                while !producer_ring.try_push(make_desc(sent)) {
                    thread::yield_now();
                }
                sent += 1;
            } else {
                let n = ((TOTAL - sent).min(batch.len() as u64)) as usize;
                for (i, slot) in batch[..n].iter_mut().enumerate() {
                    *slot = make_desc(sent + i as u64);
                }
                let pushed = producer_ring.push_batch(&batch[..n]);
                if pushed == 0 {
                    thread::yield_now();
                } else {
                    sent += pushed as u64;
                }
            }
            if producer_ring.needs_doorbell() {
                doorbells += 1;
            }
        }
        doorbells
    });

    let mut received = 0u64;
    let mut out = [ZcDesc::ZERO; 13]; // non-power-of-two batch size to stress wrap boundaries
    while received < TOTAL {
        if received % 29 == 0 {
            if let Some(desc) = ring.try_pop() {
                assert_eq!(desc, make_desc(received), "FIFO mismatch at seq {received}");
                received += 1;
            } else {
                thread::yield_now();
            }
        } else {
            let n = ring.pop_batch(&mut out);
            if n == 0 {
                thread::yield_now();
            } else {
                for &desc in &out[..n] {
                    assert_eq!(desc, make_desc(received), "FIFO mismatch at seq {received}");
                    received += 1;
                }
            }
        }
    }

    let doorbells = producer.join().expect("producer thread panicked");
    assert_eq!(received, TOTAL);
    assert!(doorbells >= 1, "at least one empty -> non-empty doorbell expected");
    assert!(ring.is_empty());
    assert_eq!(ring.free_space(), ring.capacity());
}
