// SPDX-License-Identifier: GPL-3.0-only
//! Formal verification & concurrency proof suite for Silk's zero-copy SPSC ring
//! transport (`zc_transport`) and wire-frame batch codec (`batch_codec`).
//!
//! Standalone host-runnable (including macOS aarch64 without x86_64 `sex-pdx` asm):
//!   `rustc --edition=2021 --test tests/formal_zc_transport.rs -o /tmp/t_formal_zc && /tmp/t_formal_zc`

#[allow(dead_code)]
#[path = "../crates/silk-client/src/zc_transport.rs"]
pub mod zc_transport;

#[allow(dead_code)]
#[path = "../crates/silk-client/src/batch_codec.rs"]
pub mod batch_codec;

use batch_codec::{
    crc32, BatchDecoder, BatchEncoder, CodecError, IpcMsgHeader, BATCH_HEADER_SIZE,
    MAX_BATCH_FRAMES, MSG_HEADER_SIZE, SHM_PAGE_SIZE,
};
use std::mem::{align_of, size_of};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use zc_transport::{
    BackpressureState, ZcChannel, ZcDescriptor, ZcError, ZcSlice, ZcSlot, CACHE_LINE_SIZE,
    DESC_FLAG_BATCH_FRAME, DESC_FLAG_SCATTER_GATHER, DESC_FLAG_URGENT, MAX_BATCH_SIZE,
    MAX_SG_SEGMENTS,
};

/// Deterministic SplitMix64 PRNG for reproducible fuzz/stress proofs without external crates.
#[derive(Clone, Copy)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[inline]
    fn gen_range(&mut self, upper_exclusive: usize) -> usize {
        (self.next_u64() as usize) % upper_exclusive
    }
}

/// Deterministic descriptor factory encoding `seq` across every field so any
/// tearing, reordering, duplication, or ABA corruption is detected immediately.
fn make_descriptor(seq: u64) -> ZcDescriptor {
    let urgent = if seq % 97 == 0 { DESC_FLAG_URGENT } else { 0 };
    if seq % 5 == 0 {
        // Multi-segment scatter/gather descriptor (2..=4 segments).
        let seg_count = 2 + ((seq as usize) % (MAX_SG_SEGMENTS - 1));
        let mut slices = [ZcSlice::ZERO; MAX_SG_SEGMENTS];
        for (i, slot) in slices[..seg_count].iter_mut().enumerate() {
            let off = ((seq as u32).wrapping_mul(64)).wrapping_add((i as u32) * 16);
            let len = (((seq + i as u64) % 128) as u32) + 8;
            *slot = ZcSlice::new(off, len);
        }
        ZcDescriptor::scatter_gather(
            &slices[..seg_count],
            (seq & 0x0FFF) as u16,
            ((seq >> 4) & 0xFFFF) as u16,
            urgent,
            seq,
        )
        .expect("valid scatter/gather descriptor")
    } else {
        let off = (seq as u32).wrapping_mul(32);
        let len = ((seq % 512) as u32) + 1;
        ZcDescriptor::single(
            off,
            len,
            (seq & 0x0FFF) as u16,
            ((seq >> 4) & 0xFFFF) as u16,
            urgent | DESC_FLAG_BATCH_FRAME,
            seq,
        )
    }
}

/// Proof 1: 64-byte cache-line alignment and false-sharing isolation across ring capacities.
#[test]
fn proof_cache_line_alignment_invariants() {
    assert_eq!(CACHE_LINE_SIZE, 64);
    assert_eq!(align_of::<ZcSlot>(), CACHE_LINE_SIZE);
    assert_eq!(size_of::<ZcSlot>(), CACHE_LINE_SIZE);
    assert_eq!(size_of::<ZcDescriptor>(), 56);
    assert_eq!(size_of::<ZcSlice>(), 8);

    // Every ZcChannel instantiation must be 64-byte aligned, a multiple of 64 bytes,
    // and reserve at least 5 isolated control/counter cache lines before the SLOTS array.
    assert_eq!(align_of::<ZcChannel<2>>(), CACHE_LINE_SIZE);
    assert_eq!(size_of::<ZcChannel<2>>() % CACHE_LINE_SIZE, 0);
    assert!(size_of::<ZcChannel<2>>() >= (5 + 2) * CACHE_LINE_SIZE);

    assert_eq!(align_of::<ZcChannel<64>>(), CACHE_LINE_SIZE);
    assert_eq!(size_of::<ZcChannel<64>>() % CACHE_LINE_SIZE, 0);
    assert!(size_of::<ZcChannel<64>>() >= (5 + 64) * CACHE_LINE_SIZE);

    assert_eq!(align_of::<ZcChannel<256>>(), CACHE_LINE_SIZE);
    assert_eq!(size_of::<ZcChannel<256>>() % CACHE_LINE_SIZE, 0);
    assert!(size_of::<ZcChannel<256>>() >= (5 + 256) * CACHE_LINE_SIZE);

    // Verify runtime pointer alignment on heap-allocated channel.
    let ch = Box::new(ZcChannel::<64>::new());
    let addr = (&*ch as *const ZcChannel<64>) as usize;
    assert_eq!(addr % CACHE_LINE_SIZE, 0);
}

/// Proof 2: SPSC Lock-Free Linearizability & ABA-Freedom over 100,000 frames.
///
/// Starts near `u32::MAX` so both `head` and `tail` wrap cleanly across `u32::MAX -> 0`
/// under concurrent contention while mixing single-shot `try_push`/`try_pop` and random
/// `1..=16` vectored `push_batch`/`pop_batch` operations.
#[test]
fn proof_spsc_linearizability_and_aba_freedom_100k() {
    const TOTAL_FRAMES: u64 = 100_000;
    const RING_SLOTS: usize = 64;
    const HIGH_WM: usize = 48;
    const LOW_WM: usize = 16;

    // Start 40,000 slots before u32::MAX so the 100,000-frame stream crosses u32::MAX -> 0
    // mid-flight on both producer and consumer indices.
    let ch = Arc::new(ZcChannel::<RING_SLOTS>::with_offset_and_watermarks(
        u32::MAX - 40_000,
        HIGH_WM,
        LOW_WM,
    ));
    assert_eq!(ch.watermarks(), (HIGH_WM, LOW_WM));
    assert!(ch.is_empty());

    let expected_bytes = Arc::new(AtomicU64::new(0));
    let observed_backpressure = Arc::new(AtomicBool::new(false));
    let observed_producer_wake = Arc::new(AtomicBool::new(false));
    let observed_doorbell = Arc::new(AtomicBool::new(false));

    let prod_ch = Arc::clone(&ch);
    let prod_bytes = Arc::clone(&expected_bytes);
    let prod_bp = Arc::clone(&observed_backpressure);
    let prod_wake = Arc::clone(&observed_producer_wake);

    let producer = thread::spawn(move || {
        let mut rng = SplitMix64::new(0x51C0_0022_0001);
        let mut sent: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut single_pushes: u64 = 0;
        let mut batch_ops: u64 = 0;
        let mut batch_buf = [ZcDescriptor::ZERO; MAX_BATCH_SIZE];

        while sent < TOTAL_FRAMES {
            // Mix ~25% single-shot try_push and ~75% random 1..=16 vectored push_batch.
            if rng.gen_range(4) == 0 {
                let desc = make_descriptor(sent);
                match prod_ch.try_push(desc) {
                    Ok(()) => {
                        total_bytes += desc.total_len as u64;
                        sent += 1;
                        single_pushes += 1;
                    }
                    Err(ZcError::Full) => {
                        if prod_ch.is_backpressured() {
                            prod_bp.store(true, Ordering::Relaxed);
                        }
                        thread::yield_now();
                    }
                    Err(other) => panic!("unexpected try_push error: {other:?}"),
                }
            } else {
                let req = 1 + rng.gen_range(MAX_BATCH_SIZE);
                let n = req.min((TOTAL_FRAMES - sent) as usize);
                for (i, slot) in batch_buf[..n].iter_mut().enumerate() {
                    *slot = make_descriptor(sent + i as u64);
                }
                let pushed = prod_ch.push_batch(&batch_buf[..n]);
                assert!(pushed <= n && pushed <= MAX_BATCH_SIZE);
                if pushed == 0 {
                    if prod_ch.is_backpressured() {
                        prod_bp.store(true, Ordering::Relaxed);
                    }
                    thread::yield_now();
                } else {
                    for d in &batch_buf[..pushed] {
                        total_bytes += d.total_len as u64;
                    }
                    sent += pushed as u64;
                    batch_ops += 1;
                }
            }

            if prod_ch.take_producer_wake() {
                prod_wake.store(true, Ordering::Relaxed);
            }
        }

        prod_bytes.store(total_bytes, Ordering::Release);
        (single_pushes, batch_ops)
    });

    let cons_ch = Arc::clone(&ch);
    let cons_db = Arc::clone(&observed_doorbell);

    let consumer = thread::spawn(move || {
        let mut rng = SplitMix64::new(0x51C0_0022_0002);
        let mut recvd: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut single_pops: u64 = 0;
        let mut batch_ops: u64 = 0;
        let mut out_buf = [ZcDescriptor::ZERO; MAX_BATCH_SIZE];

        while recvd < TOTAL_FRAMES {
            if cons_ch.needs_doorbell() {
                cons_db.store(true, Ordering::Relaxed);
            }

            // Mix ~25% single-shot try_pop and ~75% random 1..=16 vectored pop_batch.
            if rng.gen_range(4) == 0 {
                if let Some(desc) = cons_ch.try_pop() {
                    let expected = make_descriptor(recvd);
                    assert_eq!(
                        desc, expected,
                        "FIFO/corruption mismatch on try_pop at seq {recvd}"
                    );
                    if recvd % 5 == 0 {
                        assert_ne!(desc.flags & DESC_FLAG_SCATTER_GATHER, 0);
                    }
                    total_bytes += desc.total_len as u64;
                    recvd += 1;
                    single_pops += 1;
                } else {
                    thread::yield_now();
                }
            } else {
                let req = 1 + rng.gen_range(MAX_BATCH_SIZE);
                let popped = cons_ch.pop_batch(&mut out_buf[..req]);
                assert!(popped <= req && popped <= MAX_BATCH_SIZE);
                if popped == 0 {
                    thread::yield_now();
                } else {
                    for &desc in &out_buf[..popped] {
                        let expected = make_descriptor(recvd);
                        assert_eq!(
                            desc, expected,
                            "FIFO/corruption mismatch on pop_batch at seq {recvd}"
                        );
                        total_bytes += desc.total_len as u64;
                        recvd += 1;
                    }
                    batch_ops += 1;
                }
            }
        }

        (total_bytes, single_pops, batch_ops)
    });

    let (single_pushes, batch_pushes) = producer.join().expect("producer thread panicked");
    let (cons_bytes, single_pops, batch_pops) = consumer.join().expect("consumer thread panicked");

    // Strict conservation & linearizability invariants.
    assert!(ch.is_empty());
    assert_eq!(ch.len(), 0);
    assert_eq!(ch.free_space(), RING_SLOTS);
    assert_eq!(ch.backpressure_state(), BackpressureState::Normal);
    assert!(!ch.is_backpressured());

    let prod_bytes_val = expected_bytes.load(Ordering::Acquire);
    assert_eq!(cons_bytes, prod_bytes_val);
    assert!(single_pushes > 0 && batch_pushes > 0);
    assert!(single_pops > 0 && batch_pops > 0);
    assert!(observed_doorbell.load(Ordering::Relaxed));

    let stats = ch.stats();
    assert_eq!(stats.pushed_msgs, TOTAL_FRAMES);
    assert_eq!(stats.popped_msgs, TOTAL_FRAMES);
    assert_eq!(stats.pushed_bytes, prod_bytes_val);
    assert_eq!(stats.popped_bytes, prod_bytes_val);
    assert_eq!(stats.batch_pushes, batch_pushes);
    assert_eq!(stats.batch_pops, batch_pops);
    assert!(stats.doorbell_signals >= 1);

    // Silence unused flags while still validating watermark transitions if contention occurred.
    if observed_backpressure.load(Ordering::Relaxed) {
        assert!(stats.backpressure_events >= 1);
        let _ = observed_producer_wake.load(Ordering::Relaxed);
    }
}

/// Proof 3: Exhaustive deterministic watermark backpressure hysteresis & bounds invariants.
#[test]
fn proof_watermark_backpressure_hysteresis_invariants() {
    let ch = ZcChannel::<16>::with_watermarks(12, 4);
    assert_eq!(ch.watermarks(), (12, 4));
    assert_eq!(ch.backpressure_state(), BackpressureState::Normal);
    assert!(!ch.is_backpressured());

    // Push 1..=11 -> must remain Normal and never latch backpressure.
    for seq in 0..11u64 {
        assert_eq!(ch.try_push(make_descriptor(seq)), Ok(()));
        assert_eq!(ch.len(), (seq + 1) as usize);
        assert_eq!(ch.backpressure_state(), BackpressureState::Normal);
        assert!(!ch.is_backpressured());
    }

    // 12th frame reaches high_watermark (12) -> latches HighWatermark.
    assert_eq!(ch.try_push(make_descriptor(11)), Ok(()));
    assert_eq!(ch.len(), 12);
    assert!(ch.is_backpressured());
    assert_eq!(ch.backpressure_state(), BackpressureState::HighWatermark);

    // Fill 13..=16 -> transitions to Full; extra pushes rejected without corrupting ring.
    let tail_batch = [
        make_descriptor(12),
        make_descriptor(13),
        make_descriptor(14),
        make_descriptor(15),
    ];
    assert_eq!(ch.push_batch(&tail_batch), 4);
    assert!(ch.is_full());
    assert_eq!(ch.backpressure_state(), BackpressureState::Full);
    assert_eq!(ch.try_push(make_descriptor(999)), Err(ZcError::Full));
    assert_eq!(ch.push_batch(&tail_batch), 0);

    // Pop 11 items (remaining = 5 > low_watermark 4) -> hysteresis MUST remain latched.
    let mut out = [ZcDescriptor::ZERO; 16];
    assert_eq!(ch.pop_batch(&mut out[..11]), 11);
    for (i, &d) in out[..11].iter().enumerate() {
        assert_eq!(d, make_descriptor(i as u64));
    }
    assert_eq!(ch.len(), 5);
    assert!(ch.is_backpressured());
    assert_eq!(ch.backpressure_state(), BackpressureState::HighWatermark);
    assert!(!ch.take_producer_wake());

    // Pop 1 more (remaining = 4 <= low_watermark 4) -> hysteresis clears & producer wake fires.
    assert_eq!(ch.try_pop(), Some(make_descriptor(11)));
    assert_eq!(ch.len(), 4);
    assert!(!ch.is_backpressured());
    assert_eq!(ch.backpressure_state(), BackpressureState::Normal);
    assert!(ch.take_producer_wake());
    assert!(!ch.take_producer_wake());

    // Drain remaining 4 and confirm FIFO integrity.
    assert_eq!(ch.pop_batch(&mut out[..4]), 4);
    for (i, &d) in out[..4].iter().enumerate() {
        assert_eq!(d, make_descriptor(12 + i as u64));
    }
    assert!(ch.is_empty());
    assert_eq!(ch.stats().full_rejections, 2);
    assert_eq!(ch.stats().backpressure_events, 1);
}

/// Proof 4: BatchCodec round-trip property across 500 random 1..=16-frame heterogeneous batches.
#[test]
fn proof_batch_codec_500_random_heterogeneous_roundtrips() {
    const NUM_BATCHES: usize = 500;
    let mut rng = SplitMix64::new(0xBA7C_4C0D_EC00_0500);
    let mut page = [0u8; SHM_PAGE_SIZE];

    struct ExpectedFrame {
        msg_id: u64,
        opcode: u16,
        flags: u16,
        cap_slot: u16,
        payload: Vec<u8>,
    }

    for batch_idx in 0..NUM_BATCHES {
        // Fill page with non-zero noise to prove encoder never relies on zeroed memory.
        for byte in &mut page {
            *byte = 0xAA;
        }

        let batch_seq = rng.next_u64();
        let frame_count = 1 + rng.gen_range(MAX_BATCH_FRAMES);
        let mut expected = Vec::with_capacity(frame_count);

        let mut enc = BatchEncoder::new(&mut page, batch_seq).expect("encoder init");

        // Compute conservative per-frame payload budget so all 1..=16 frames fit in 4 KiB.
        let max_payload_per_frame =
            (SHM_PAGE_SIZE - BATCH_HEADER_SIZE - frame_count * MSG_HEADER_SIZE) / frame_count;

        for f in 0..frame_count {
            let msg_id = rng.next_u64();
            let opcode = (rng.next_u64() & 0xFFFF) as u16;
            let flags = (rng.next_u64() & 0xFFFF) as u16;
            let cap_slot = (rng.next_u64() & 0xFFFF) as u16;

            // Exercise edge sizes (0, 1, odd, full budget) alongside uniform random sizes.
            let payload_len = match (batch_idx + f) % 7 {
                0 => 0,
                1 => 1,
                2 => max_payload_per_frame.min(255),
                _ => rng.gen_range(max_payload_per_frame + 1),
            };
            let mut payload = vec![0u8; payload_len];
            for b in &mut payload {
                *b = (rng.next_u64() & 0xFF) as u8;
            }

            enc.push_frame(msg_id, opcode, flags, cap_slot, &payload)
                .expect("frame fits within 4 KiB page");
            expected.push(ExpectedFrame {
                msg_id,
                opcode,
                flags,
                cap_slot,
                payload,
            });
        }

        assert_eq!(enc.frame_count(), frame_count);
        let encoded_len = enc.finish();
        assert!(encoded_len >= BATCH_HEADER_SIZE && encoded_len <= SHM_PAGE_SIZE);

        // Decode and verify exact metadata, payloads, CRCs, and zero-copy slice provenance.
        let dec = BatchDecoder::decode(&page[..encoded_len])
            .expect("valid encoded batch must always decode");
        assert_eq!(dec.batch_seq(), batch_seq);
        assert_eq!(dec.frame_count(), frame_count);
        assert_eq!(dec.total_bytes(), encoded_len);

        let base_ptr = page.as_ptr() as usize;
        let end_ptr = base_ptr + encoded_len;

        let iter = dec.iter();
        assert_eq!(iter.len(), frame_count);

        let mut seen = 0usize;
        for (i, frame) in iter.enumerate() {
            let exp = &expected[i];
            let expected_hdr = IpcMsgHeader::new(
                exp.msg_id,
                exp.opcode,
                exp.flags,
                exp.cap_slot,
                exp.payload.len() as u32,
                crc32(&exp.payload),
            );
            assert_eq!(frame.header, expected_hdr);
            assert_eq!(frame.payload, exp.payload.as_slice());

            // Zero-copy provenance: slice must borrow directly from `page[..encoded_len]`.
            let p_start = frame.payload.as_ptr() as usize;
            let p_end = p_start + frame.payload.len();
            assert!(p_start >= base_ptr + BATCH_HEADER_SIZE + MSG_HEADER_SIZE);
            assert!(p_end <= end_ptr);
            seen += 1;
        }
        assert_eq!(seen, frame_count);
    }
}

/// Proof 5: Exhaustive single-bit-flip tamper rejection over EVERY byte and EVERY bit
/// of a multi-frame encoded batch.
#[test]
fn proof_batch_codec_exhaustive_single_bit_flip_rejection() {
    let mut page = [0u8; SHM_PAGE_SIZE];
    let mut enc = BatchEncoder::new(&mut page, 0xDEAD_BEEF_CAFE_BABE).unwrap();

    let payloads: [&[u8]; 6] = [
        b"",
        b"X",
        b"silk.surface.commit",
        &[0x00, 0xFF, 0x55, 0xAA, 0x01, 0x80, 0x7F, 0xFE],
        b"pointer.axis.discrete:delta=-120",
        b"zero-copy-batch-integrity-proof-payload-64-bytes-0123456789abcdef",
    ];
    for (i, p) in payloads.iter().enumerate() {
        enc.push_frame(
            0x1000 + i as u64,
            0x0100 + i as u16,
            (i as u16) << 1,
            i as u16,
            p,
        )
        .unwrap();
    }
    let total_len = enc.finish();
    assert!(BatchDecoder::decode(&page[..total_len]).is_ok());

    let mut mutated = [0u8; SHM_PAGE_SIZE];
    let mut flips_tested: usize = 0;

    for byte_idx in 0..total_len {
        for bit in 0..8u8 {
            mutated[..total_len].copy_from_slice(&page[..total_len]);
            mutated[byte_idx] ^= 1u8 << bit;

            let res = BatchDecoder::decode(&mutated[..total_len]);
            assert!(
                res.is_err(),
                "single-bit flip at byte {byte_idx} bit {bit} MUST be rejected"
            );

            // For any flip inside the checksum field (12..16), batch_seq (16..24), or any
            // frame header/payload (24..total_len), whole-batch IEEE CRC32 runs before
            // per-frame parsing and must reject with ChecksumMismatch.
            if byte_idx >= 12 {
                assert_eq!(
                    res.unwrap_err(),
                    CodecError::ChecksumMismatch,
                    "byte {byte_idx} bit {bit} should fail whole-batch CRC32"
                );
            }
            flips_tested += 1;
        }
    }

    assert_eq!(flips_tested, total_len * 8);
    assert!(flips_tested > 2000);
}

/// Proof 6: Exhaustive truncation fuzz-boundary test across every prefix length `0..encoded.len()`.
#[test]
fn proof_batch_codec_exhaustive_truncation_no_panic() {
    let mut page = [0u8; SHM_PAGE_SIZE];
    let mut enc = BatchEncoder::new(&mut page, 0x0022_0006).unwrap();

    for i in 0..MAX_BATCH_FRAMES {
        let mut payload = [0u8; 32];
        let len = (i * 2) % 33;
        for (j, b) in payload[..len].iter_mut().enumerate() {
            *b = ((i * 31 + j * 17) & 0xFF) as u8;
        }
        enc.push_frame(i as u64, (i as u16) + 1, 0, i as u16, &payload[..len])
            .unwrap();
    }
    let total_len = enc.finish();
    assert!(BatchDecoder::decode(&page[..total_len]).is_ok());

    for prefix_len in 0..total_len {
        let res = BatchDecoder::decode(&page[..prefix_len]);
        let err = res.expect_err("every strict prefix must be rejected");
        if prefix_len < BATCH_HEADER_SIZE {
            assert_eq!(
                err,
                CodecError::TruncatedHeader,
                "prefix {prefix_len} < BATCH_HEADER_SIZE must return TruncatedHeader"
            );
        } else {
            assert_eq!(
                err,
                CodecError::TruncatedPayload,
                "prefix {prefix_len} in header..total must return TruncatedPayload"
            );
        }
    }
}

/// Proof 7: Integrated end-to-end zero-copy transport + batch codec concurrency proof.
///
/// Uses a canonical paired SPSC ring protocol (`tx_ch` for encoded batches, `free_ch` for
/// buffer-ownership return) so every shared-memory page has strict Acquire/Release exclusive
/// ownership with zero data races under arbitrary preemption.
#[test]
fn proof_integrated_zc_channel_batch_codec_pipeline() {
    const RING_SLOTS: usize = 32;
    const NUM_BATCHES: u64 = 1_000;

    let tx_ch = Arc::new(ZcChannel::<RING_SLOTS>::new());
    let free_ch = Arc::new(ZcChannel::<RING_SLOTS>::new());

    // Pre-populate `free_ch` with ownership tokens for all 32 shared-memory pages.
    for slot_idx in 0..RING_SLOTS {
        free_ch
            .try_push(ZcDescriptor::single(
                (slot_idx * SHM_PAGE_SIZE) as u32,
                SHM_PAGE_SIZE as u32,
                slot_idx as u16,
                0,
                0,
                slot_idx as u64,
            ))
            .unwrap();
    }

    struct ShmPool(Arc<Vec<std::cell::UnsafeCell<[u8; SHM_PAGE_SIZE]>>>);
    // SAFETY: Each page `slot_idx` is exclusively owned by whichever side holds its
    // token via Acquire/Release handoff through `tx_ch` and `free_ch`.
    unsafe impl Send for ShmPool {}
    unsafe impl Sync for ShmPool {}

    impl ShmPool {
        #[inline]
        fn page_ptr(&self, idx: usize) -> *mut [u8; SHM_PAGE_SIZE] {
            self.0[idx].get()
        }
    }

    let shm_pages = Arc::new(
        (0..RING_SLOTS)
            .map(|_| std::cell::UnsafeCell::new([0u8; SHM_PAGE_SIZE]))
            .collect::<Vec<_>>(),
    );

    let prod_tx = Arc::clone(&tx_ch);
    let prod_free = Arc::clone(&free_ch);
    let prod_shm = ShmPool(Arc::clone(&shm_pages));

    let producer = thread::spawn(move || {
        for batch_seq in 0..NUM_BATCHES {
            // Acquire exclusive ownership of a free shared-memory page.
            let token = loop {
                if let Some(tok) = prod_free.try_pop() {
                    break tok;
                }
                thread::yield_now();
            };
            let slot_idx = token.cap_slot as usize;

            // SAFETY: Token acquired from `free_ch` grants exclusive mutable access.
            let encoded_len = unsafe {
                let page = &mut *prod_shm.page_ptr(slot_idx);
                let mut enc = BatchEncoder::new(page, batch_seq).unwrap();
                let frames = 1 + ((batch_seq as usize) % 4);
                for f in 0..frames {
                    let msg = format!("batch={batch_seq}:frame={f}");
                    enc.push_frame(
                        batch_seq * 16 + f as u64,
                        0x40 + f as u16,
                        0,
                        slot_idx as u16,
                        msg.as_bytes(),
                    )
                    .unwrap();
                }
                enc.finish()
            };

            let desc = ZcDescriptor::single(
                0,
                encoded_len as u32,
                slot_idx as u16,
                0xBEEF,
                DESC_FLAG_BATCH_FRAME,
                batch_seq,
            );
            while prod_tx.try_push(desc).is_err() {
                thread::yield_now();
            }
        }
    });

    let cons_tx = Arc::clone(&tx_ch);
    let cons_free = Arc::clone(&free_ch);
    let cons_shm = ShmPool(Arc::clone(&shm_pages));

    let consumer = thread::spawn(move || {
        let mut expected_seq = 0u64;
        while expected_seq < NUM_BATCHES {
            if let Some(desc) = cons_tx.try_pop() {
                assert_eq!(desc.cookie, expected_seq);
                assert_ne!(desc.flags & DESC_FLAG_BATCH_FRAME, 0);
                let slot_idx = desc.cap_slot as usize;

                // SAFETY: Descriptor acquired from `tx_ch` grants exclusive read access
                // until we return `slot_idx` to `free_ch` via Release store.
                unsafe {
                    let page = &*cons_shm.page_ptr(slot_idx);
                    let slice = desc.segments[0].resolve(page).expect("valid ZcSlice");
                    let dec = BatchDecoder::decode(slice).expect("valid wire batch");
                    let expected_frames = 1 + ((expected_seq as usize) % 4);
                    assert_eq!(dec.batch_seq(), expected_seq);
                    assert_eq!(dec.frame_count(), expected_frames);
                    for (f, frame) in dec.iter().enumerate() {
                        assert_eq!(frame.header.msg_id, expected_seq * 16 + f as u64);
                        assert_eq!(frame.header.opcode, 0x40 + f as u16);
                        assert_eq!(frame.header.cap_slot, slot_idx as u16);
                        let expected_msg = format!("batch={expected_seq}:frame={f}");
                        assert_eq!(frame.payload, expected_msg.as_bytes());
                    }
                }

                // Release page ownership back to producer.
                let ret = ZcDescriptor::single(
                    (slot_idx * SHM_PAGE_SIZE) as u32,
                    SHM_PAGE_SIZE as u32,
                    slot_idx as u16,
                    0,
                    0,
                    expected_seq,
                );
                while cons_free.try_push(ret).is_err() {
                    thread::yield_now();
                }
                expected_seq += 1;
            } else {
                thread::yield_now();
            }
        }
    });

    producer.join().expect("producer panicked");
    consumer.join().expect("consumer panicked");
    assert!(tx_ch.is_empty());
    assert_eq!(free_ch.len(), RING_SLOTS);
    assert_eq!(tx_ch.stats().pushed_msgs, NUM_BATCHES);
    assert_eq!(tx_ch.stats().popped_msgs, NUM_BATCHES);
}
