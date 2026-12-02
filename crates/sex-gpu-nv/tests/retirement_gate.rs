// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Host-only tests for the graceful A -> B -> A GPU replacement admission gate.
//! Exercises consecutive A -> B -> A transitions, multi-batch and multi-channel
//! epochs, exact handle correlation, one-shot token consumption, plus every
//! failure mode named in `docs/handoff/X17_GA104_RETIREMENT_2026_12_01.md` and
//! Codex's `645766399` review.

use sex_gpu_nv::flush_page::Registers as FlushRegs;
use sex_gpu_nv::retirement_gate::*;
use sex_gpu_nv::rm::{self, FreeReply};

const GA104_BOOT0: u32 = 0x1740_00a1;
const X17_BARS: [u64; 3] = [0x9200_0000, 0x60_0000_0000, 0x62_0000_0000];
const VAS_HANDLE: u32 = 0x90f1_0001;
const MEMLIST_HANDLE: u32 = 0x8200_c001;

const CH0: ChannelBinding = ChannelBinding {
    channel_id: 0,
    copy_object_handle: 0xc7b5_0001,
    channel_handle: 0xc56f_0001,
};

const CH8: ChannelBinding = ChannelBinding {
    channel_id: 8,
    copy_object_handle: 0xc7b5_0008,
    channel_handle: 0xc56f_0008,
};

fn empty_channel() -> ChannelBinding {
    ChannelBinding { channel_id: 0, copy_object_handle: 0, channel_handle: 0 }
}

fn baseline_two_pass(epoch: u64, image_hash: [u8; 32], flush_word: u32, nonce: u64) -> GenerationBaseline {
    let mut channels = [empty_channel(); MAX_CHANNELS];
    channels[0] = CH0;
    channels[1] = CH8;
    GenerationBaseline {
        epoch,
        image_hash,
        expected_boot0: GA104_BOOT0,
        expected_bars: X17_BARS,
        vtd_faults: 0,
        vtd_overflows: 0,
        flush_word,
        expected_fence_nonce: nonce,
        expected_batches: 2,
        handles: EpochHandles {
            client: rm::CLIENT,
            device: rm::DEVICE,
            subdevice: rm::SUBDEVICE,
            vas: VAS_HANDLE,
            memlist: MEMLIST_HANDLE,
            channel_count: 2,
            channels,
        },
    }
}

fn ok_batch(batch_id: u32, nonce: u64) -> BatchDrainReceipt {
    BatchDrainReceipt {
        batch_id,
        gp_get: 1,
        gp_put: 1,
        copy_fence: nonce,
        terminal_fence: nonce,
        guards_ok: true,
        irq_masked_and_synced: true,
        unexpected_event: None,
    }
}

fn ok_channel(ch: ChannelBinding) -> ChannelRetirementReceipt {
    ChannelRetirementReceipt {
        channel_id: ch.channel_id,
        stop_ok: true,
        chram_idle: true,
        copy_object_free: FreeReply::Object { client: rm::CLIENT, object: ch.copy_object_handle },
        channel_free: FreeReply::Object { client: rm::CLIENT, object: ch.channel_handle },
        unexpected_event: None,
    }
}

fn ok_vas() -> VasTeardownReceipt {
    VasTeardownReceipt {
        unset_ok: true,
        vas_free: FreeReply::Object { client: rm::CLIENT, object: VAS_HANDLE },
        vtd_faults: 0,
        vtd_overflows: 0,
        unexpected_event: None,
    }
}

fn ok_memlist() -> MemListRetirementReceipt {
    MemListRetirementReceipt {
        free_reply: FreeReply::Object { client: rm::CLIENT, object: MEMLIST_HANDLE },
        host_extent_retained: true,
        unexpected_event: None,
    }
}

fn ok_unload(flush_word: u32) -> GspUnloadReceipt {
    GspUnloadReceipt {
        headless_qualified: true,
        subdevice_free: FreeReply::Object { client: rm::CLIENT, object: rm::SUBDEVICE },
        device_free: FreeReply::Object { client: rm::CLIENT, object: rm::DEVICE },
        client_free: FreeReply::Object { client: rm::CLIENT, object: rm::CLIENT },
        exit_rpc_status: 0,
        mailbox0_after_exit: GSP_MAILBOX0_SUSPENDED,
        pending_messages_after_exit: false,
        fwsec_sb_err: 0,
        wpr2_hi_after_unload: 0,
        boot0_after_unload: GA104_BOOT0,
        gsp_riscv_active: false,
        flush_regs_before_reset: FlushRegs { low: flush_word, high: 0 },
        vtd_faults: 0,
        vtd_overflows: 0,
        unexpected_event: None,
    }
}

fn ok_quiesce() -> PciQuiesceReceipt {
    PciQuiesceReceipt {
        config_command: 0x0002,
        transactions_pending: false,
        iotlb_invalidated: true,
        uncertain_iotlb_invalidations: 0,
        vtd_faults: 0,
        vtd_overflows: 0,
    }
}

fn ok_reset() -> ResetPostflightReceipt {
    ResetPostflightReceipt {
        timed_out: false,
        config_command: 0x0002,
        transactions_pending: false,
        boot0: GA104_BOOT0,
        bars: X17_BARS,
        wpr2_hi: 0,
        gsp_riscv_active: false,
        flush_regs: FlushRegs { low: 0, high: 0 },
        vtd_faults: 0,
        vtd_overflows: 0,
    }
}

fn run_to_channels_retired(flush_word: u32, nonce: u64) -> ReplacementGate {
    let mut gate = ReplacementGate::new(baseline_two_pass(1, [0xaa; 32], flush_word, nonce));
    gate.seal_admission(None).unwrap();
    gate.record_batch_drain(ok_batch(0, nonce)).unwrap();
    gate.record_batch_drain(ok_batch(1, nonce)).unwrap();
    gate.finish_batch_drain().unwrap();
    gate.record_channel_retirement(ok_channel(CH0)).unwrap();
    gate.record_channel_retirement(ok_channel(CH8)).unwrap();
    gate.finish_channel_retirement().unwrap();
    gate
}

#[test]
fn admits_consecutive_a_to_b_to_a_epochs_and_consumes_token_once() {
    let hash_a = [0xaa; 32];
    let hash_b = [0xbb; 32];

    // Transition 1: A (epoch 1, 2 batches, 2 channels) -> B (epoch 2)
    let mut gate_ab = ReplacementGate::new(baseline_two_pass(1, hash_a, 0x0050_0100, 0x1111_0001));
    assert!(gate_ab.backing_quarantined());
    gate_ab.seal_admission(None).unwrap();
    gate_ab.record_batch_drain(ok_batch(0, 0x1111_0001)).unwrap();
    gate_ab.record_batch_drain(ok_batch(1, 0x1111_0001)).unwrap();
    gate_ab.finish_batch_drain().unwrap();
    gate_ab.record_channel_retirement(ok_channel(CH0)).unwrap();
    gate_ab.record_channel_retirement(ok_channel(CH8)).unwrap();
    gate_ab.finish_channel_retirement().unwrap();
    gate_ab.record_vas_teardown(ok_vas()).unwrap();
    gate_ab.record_memlist_retirement(ok_memlist()).unwrap();
    gate_ab.record_gsp_unload(ok_unload(0x0050_0100)).unwrap();
    gate_ab.record_pci_quiesce(ok_quiesce()).unwrap();
    gate_ab.record_reset_postflight(ok_reset()).unwrap();
    let token_b = gate_ab.admit_replacement(2, hash_b).unwrap();
    assert_eq!(token_b.old_epoch(), 1);
    assert_eq!(token_b.new_epoch(), 2);
    let consumed_b = token_b.consume();
    assert_eq!(consumed_b.old_image_hash, hash_a);
    assert_eq!(consumed_b.new_image_hash, hash_b);
    // Re-admitting from an already-admitted gate fails closed.
    assert!(matches!(gate_ab.admit_replacement(2, hash_b), Err(QuarantineReason::OutOfOrder { .. })));

    // Transition 2: B (epoch 2) -> restored A (epoch 3)
    let mut gate_ba = ReplacementGate::new(baseline_two_pass(2, hash_b, 0x0050_0200, 0x2222_0002));
    gate_ba.seal_admission(None).unwrap();
    gate_ba.record_batch_drain(ok_batch(0, 0x2222_0002)).unwrap();
    gate_ba.record_batch_drain(ok_batch(1, 0x2222_0002)).unwrap();
    gate_ba.finish_batch_drain().unwrap();
    gate_ba.record_channel_retirement(ok_channel(CH0)).unwrap();
    gate_ba.record_channel_retirement(ok_channel(CH8)).unwrap();
    gate_ba.finish_channel_retirement().unwrap();
    gate_ba.record_vas_teardown(ok_vas()).unwrap();
    gate_ba.record_memlist_retirement(ok_memlist()).unwrap();
    gate_ba.record_gsp_unload(ok_unload(0x0050_0200)).unwrap();
    gate_ba.record_pci_quiesce(ok_quiesce()).unwrap();
    gate_ba.record_reset_postflight(ok_reset()).unwrap();
    let consumed_a2 = gate_ba.admit_replacement(3, hash_a).unwrap().consume();
    assert_eq!(consumed_a2.old_epoch, 2);
    assert_eq!(consumed_a2.new_epoch, 3);
    assert_eq!(consumed_a2.new_image_hash, hash_a);
}

#[test]
fn rejects_stale_cross_generation_fence_incomplete_and_duplicate_batches() {
    // Stale epoch-1 receipt (self-consistent nonce 0x1111_0001) cannot satisfy epoch 2 (0x2222_0002).
    let mut g_stale = ReplacementGate::new(baseline_two_pass(2, [0xbb; 32], 0x0050_0200, 0x2222_0002));
    g_stale.seal_admission(None).unwrap();
    assert_eq!(
        g_stale.record_batch_drain(ok_batch(0, 0x1111_0001)),
        Err(QuarantineReason::MissingFence {
            expected_gen: 0x2222_0002,
            copy_fence: 0x1111_0001,
            terminal_fence: 0x1111_0001,
        })
    );
    assert!(g_stale.backing_quarantined());

    // Incomplete batch set (only 1 of 2 drained).
    let mut g_inc = ReplacementGate::new(baseline_two_pass(1, [0xaa; 32], 0x0050_0100, 0x1111_0001));
    g_inc.seal_admission(None).unwrap();
    g_inc.record_batch_drain(ok_batch(0, 0x1111_0001)).unwrap();
    assert_eq!(
        g_inc.finish_batch_drain(),
        Err(QuarantineReason::IncompleteBatchSet { drained: 1, expected: 2 })
    );
    assert!(g_inc.backing_quarantined());

    // Duplicate batch_id=0 cannot count as 2 batches.
    let mut g_dup = ReplacementGate::new(baseline_two_pass(1, [0xaa; 32], 0x0050_0100, 0x1111_0001));
    g_dup.seal_admission(None).unwrap();
    g_dup.record_batch_drain(ok_batch(0, 0x1111_0001)).unwrap();
    assert_eq!(
        g_dup.record_batch_drain(ok_batch(0, 0x1111_0001)),
        Err(QuarantineReason::DuplicateBatchId(0))
    );
    assert!(g_dup.backing_quarantined());
}

#[test]
fn rejects_missing_duplicate_or_unknown_channels_before_vas_teardown() {
    let start = || {
        let mut g = ReplacementGate::new(baseline_two_pass(1, [0xaa; 32], 0x0050_0100, 1));
        g.seal_admission(None).unwrap();
        g.record_batch_drain(ok_batch(0, 1)).unwrap();
        g.record_batch_drain(ok_batch(1, 1)).unwrap();
        g.finish_batch_drain().unwrap();
        g
    };

    // Retiring only channel 0 leaves channel 8 referencing the VAS.
    let mut g_inc = start();
    g_inc.record_channel_retirement(ok_channel(CH0)).unwrap();
    assert_eq!(
        g_inc.finish_channel_retirement(),
        Err(QuarantineReason::IncompleteChannelSet { retired: 1, expected: 2 })
    );
    assert!(g_inc.backing_quarantined());

    // Retiring channel 0 twice is rejected.
    let mut g_dup = start();
    g_dup.record_channel_retirement(ok_channel(CH0)).unwrap();
    assert_eq!(
        g_dup.record_channel_retirement(ok_channel(CH0)),
        Err(QuarantineReason::DuplicateChannelRetirement(0))
    );
    assert!(g_dup.backing_quarantined());

    // Unknown channel ID is rejected.
    let mut g_unk = start();
    let mut bad = ok_channel(CH0);
    bad.channel_id = 99;
    assert_eq!(g_unk.record_channel_retirement(bad), Err(QuarantineReason::UnknownChannelId(99)));
    assert!(g_unk.backing_quarantined());
}

#[test]
fn rejects_wrong_handle_and_header_only_free_replies() {
    // Channel FREE returning a different RM object handle is quarantined.
    let mut g_ch = ReplacementGate::new(baseline_two_pass(1, [0xaa; 32], 0x0050_0100, 1));
    g_ch.seal_admission(None).unwrap();
    g_ch.record_batch_drain(ok_batch(0, 1)).unwrap();
    g_ch.record_batch_drain(ok_batch(1, 1)).unwrap();
    g_ch.finish_batch_drain().unwrap();
    let mut ch = ok_channel(CH0);
    ch.channel_free = FreeReply::Object { client: rm::CLIENT, object: CH8.channel_handle };
    assert_eq!(
        g_ch.record_channel_retirement(ch),
        Err(QuarantineReason::WrongFreeHandle {
            what: "channel",
            expected_client: rm::CLIENT,
            expected_object: CH0.channel_handle,
            got_client: rm::CLIENT,
            got_object: CH8.channel_handle,
        })
    );
    assert!(g_ch.backing_quarantined());

    // VAS FREE returning wrong client handle is quarantined.
    let mut g_vas = run_to_channels_retired(0x0050_0100, 1);
    let mut vas = ok_vas();
    vas.vas_free = FreeReply::Object { client: 0xdead_beef, object: VAS_HANDLE };
    assert_eq!(
        g_vas.record_vas_teardown(vas),
        Err(QuarantineReason::WrongFreeHandle {
            what: "vas",
            expected_client: rm::CLIENT,
            expected_object: VAS_HANDLE,
            got_client: 0xdead_beef,
            got_object: VAS_HANDLE,
        })
    );
    assert!(g_vas.backing_quarantined());

    // Class 0x82 memory-list FREE HeaderOnly is quarantined.
    let mut g_ml = run_to_channels_retired(0x0050_0100, 1);
    g_ml.record_vas_teardown(ok_vas()).unwrap();
    let mut ml = ok_memlist();
    ml.free_reply = FreeReply::HeaderOnly;
    assert_eq!(g_ml.record_memlist_retirement(ml), Err(QuarantineReason::UncertainFree("memlist_0x82")));
    assert!(g_ml.backing_quarantined());
}

#[test]
fn quarantines_on_failed_stop_unexpected_event_and_silent_zero_wpr2() {
    // Failed STOP
    let mut g_stop = ReplacementGate::new(baseline_two_pass(1, [0xaa; 32], 0x0050_0100, 1));
    g_stop.seal_admission(None).unwrap();
    g_stop.record_batch_drain(ok_batch(0, 1)).unwrap();
    g_stop.record_batch_drain(ok_batch(1, 1)).unwrap();
    g_stop.finish_batch_drain().unwrap();
    let mut ch = ok_channel(CH0);
    ch.stop_ok = false;
    assert_eq!(g_stop.record_channel_retirement(ch), Err(QuarantineReason::ChannelStopFailed));
    assert!(g_stop.backing_quarantined());
    // Sticky quarantine blocks later calls.
    assert_eq!(g_stop.admit_replacement(2, [0xbb; 32]), Err(QuarantineReason::ChannelStopFailed));

    // Unexpected GSP MMU fault event
    let mut g_ev = run_to_channels_retired(0x0050_0100, 1);
    let mut vas = ok_vas();
    vas.unexpected_event = Some(sex_gpu_nv::rpc::EV_MMU_FAULT_QUEUED);
    assert_eq!(
        g_ev.record_vas_teardown(vas),
        Err(QuarantineReason::UnexpectedGspEvent(sex_gpu_nv::rpc::EV_MMU_FAULT_QUEUED))
    );
    assert!(g_ev.backing_quarantined());

    // Silent-zero BAR0 readback during unload: WPR2_HI == 0, PMC_BOOT_0 == 0
    let mut g_zero = run_to_channels_retired(0x0050_0100, 1);
    g_zero.record_vas_teardown(ok_vas()).unwrap();
    g_zero.record_memlist_retirement(ok_memlist()).unwrap();
    let mut u = ok_unload(0x0050_0100);
    u.boot0_after_unload = 0;
    assert_eq!(
        g_zero.record_gsp_unload(u),
        Err(QuarantineReason::DeviceLostDuringUnload {
            expected_boot0: GA104_BOOT0,
            observed_boot0: 0,
        })
    );
    assert!(g_zero.backing_quarantined());
}

#[test]
fn quarantines_on_uncertain_iotlb_reset_timeout_and_stale_flush_pointer() {
    let advance_to_gsp_unloaded = || {
        let mut g = run_to_channels_retired(0x0050_0100, 1);
        g.record_vas_teardown(ok_vas()).unwrap();
        g.record_memlist_retirement(ok_memlist()).unwrap();
        g.record_gsp_unload(ok_unload(0x0050_0100)).unwrap();
        g
    };

    // Uncertain IOTLB invalidation
    let mut g_iotlb = advance_to_gsp_unloaded();
    let mut q = ok_quiesce();
    q.uncertain_iotlb_invalidations = 1;
    assert_eq!(g_iotlb.record_pci_quiesce(q), Err(QuarantineReason::UncertainIotlbInvalidation(1)));
    assert!(g_iotlb.backing_quarantined());

    // Reset timeout
    let mut g_timeout = advance_to_gsp_unloaded();
    g_timeout.record_pci_quiesce(ok_quiesce()).unwrap();
    let mut r_to = ok_reset();
    r_to.timed_out = true;
    assert_eq!(g_timeout.record_reset_postflight(r_to), Err(QuarantineReason::ResetTimeout));
    assert!(g_timeout.backing_quarantined());

    // Flush-page register still points to old epoch's DMA page after reset
    let mut g_flush = advance_to_gsp_unloaded();
    g_flush.record_pci_quiesce(ok_quiesce()).unwrap();
    let mut r_fl = ok_reset();
    r_fl.flush_regs = FlushRegs { low: 0x0050_0100, high: 0 };
    assert_eq!(
        g_flush.record_reset_postflight(r_fl),
        Err(QuarantineReason::FlushPageStillPointsToOldEpoch(0x0050_0100))
    );
    assert!(g_flush.backing_quarantined());
}
