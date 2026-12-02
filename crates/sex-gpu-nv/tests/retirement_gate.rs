// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Host-only tests for the graceful A -> B -> A GPU replacement admission gate.
//! Exercises consecutive A -> B -> A transitions plus every failure mode named in
//! `docs/handoff/X17_GA104_RETIREMENT_2026_12_01.md` and the R535 source audit.

use sex_gpu_nv::flush_page::Registers as FlushRegs;
use sex_gpu_nv::retirement_gate::*;
use sex_gpu_nv::rm::{self, FreeReply};

const GA104_BOOT0: u32 = 0x1740_00a1;
const X17_BARS: [u64; 3] = [0x9200_0000, 0x60_0000_0000, 0x62_0000_0000];
const MEMLIST_HANDLE: u32 = 0x8200_c001;

fn baseline(epoch: u64, image_hash: [u8; 32], flush_word: u32) -> GenerationBaseline {
    GenerationBaseline {
        epoch,
        image_hash,
        expected_boot0: GA104_BOOT0,
        expected_bars: X17_BARS,
        vtd_faults: 0,
        vtd_overflows: 0,
        flush_word,
    }
}

fn ok_batch(gen_nonce: u64) -> BatchDrainReceipt {
    BatchDrainReceipt {
        generation_nonce: gen_nonce,
        gp_get: 1,
        gp_put: 1,
        copy_fence: gen_nonce,
        terminal_fence: gen_nonce,
        guards_ok: true,
        irq_masked_and_synced: true,
        unexpected_event: None,
    }
}

fn ok_channel() -> ChannelRetirementReceipt {
    ChannelRetirementReceipt {
        stop_ok: true,
        chram_idle: true,
        copy_object_free: FreeReply::Object { client: rm::CLIENT, object: 0xc7b5_0001 },
        channel_free: FreeReply::Object { client: rm::CLIENT, object: 0xc56f_0001 },
        unexpected_event: None,
    }
}

fn ok_vas() -> VasTeardownReceipt {
    VasTeardownReceipt {
        unset_ok: true,
        vas_free: FreeReply::Object { client: rm::CLIENT, object: 0x90f1_0001 },
        vtd_faults: 0,
        vtd_overflows: 0,
        unexpected_event: None,
    }
}

fn ok_memlist() -> MemListRetirementReceipt {
    MemListRetirementReceipt {
        handle: MEMLIST_HANDLE,
        free_reply: FreeReply::Object { client: rm::CLIENT, object: MEMLIST_HANDLE },
        host_extent_retained: true,
        unexpected_event: None,
    }
}

fn ok_unload() -> GspUnloadReceipt {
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
        vtd_faults: 0,
        vtd_overflows: 0,
        unexpected_event: None,
    }
}

fn ok_quiesce() -> PciQuiesceReceipt {
    PciQuiesceReceipt {
        config_command: 0x0002, // Memory Space on, Bus Master off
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

#[test]
fn admits_consecutive_a_to_b_to_a_epochs_with_distinct_fences() {
    let hash_a = [0xaa; 32];
    let hash_b = [0xbb; 32];

    // Transition 1: A (epoch 1) -> B (epoch 2)
    let mut gate_ab = ReplacementGate::new(baseline(1, hash_a, 0x0050_0100));
    assert!(gate_ab.backing_quarantined());
    gate_ab.seal_admission(None).unwrap();
    gate_ab.record_batch_drain(ok_batch(0x1111_0001)).unwrap();
    gate_ab.record_channel_retirement(ok_channel()).unwrap();
    gate_ab.record_vas_teardown(ok_vas()).unwrap();
    gate_ab.record_memlist_retirement(ok_memlist()).unwrap();
    gate_ab.record_gsp_unload(ok_unload()).unwrap();
    gate_ab.record_pci_quiesce(ok_quiesce()).unwrap();
    gate_ab.record_reset_postflight(ok_reset()).unwrap();
    let admit_b = gate_ab.admit_replacement(2, hash_b).unwrap();
    assert_eq!(admit_b.old_epoch, 1);
    assert_eq!(admit_b.new_epoch, 2);
    assert_eq!(admit_b.old_image_hash, hash_a);
    assert_eq!(admit_b.new_image_hash, hash_b);
    assert!(!gate_ab.backing_quarantined());

    // Transition 2: B (epoch 2) -> restored A (epoch 3)
    let mut gate_ba = ReplacementGate::new(baseline(2, hash_b, 0x0050_0200));
    gate_ba.seal_admission(None).unwrap();
    // Delayed A fence (0x1111_0001) cannot satisfy B's generation (0x2222_0002).
    let mut stale_b = ok_batch(0x2222_0002);
    stale_b.terminal_fence = 0x1111_0001;
    let mut stale_gate = gate_ba;
    assert_eq!(
        stale_gate.record_batch_drain(stale_b),
        Err(QuarantineReason::MissingFence {
            expected_gen: 0x2222_0002,
            copy_fence: 0x2222_0002,
            terminal_fence: 0x1111_0001,
        })
    );
    assert!(stale_gate.backing_quarantined());

    // Valid B drain and full retirement admits epoch 3 (restored A).
    gate_ba.record_batch_drain(ok_batch(0x2222_0002)).unwrap();
    gate_ba.record_channel_retirement(ok_channel()).unwrap();
    gate_ba.record_vas_teardown(ok_vas()).unwrap();
    gate_ba.record_memlist_retirement(ok_memlist()).unwrap();
    gate_ba.record_gsp_unload(ok_unload()).unwrap();
    gate_ba.record_pci_quiesce(ok_quiesce()).unwrap();
    gate_ba.record_reset_postflight(ok_reset()).unwrap();
    let admit_a2 = gate_ba.admit_replacement(3, hash_a).unwrap();
    assert_eq!(admit_a2.old_epoch, 2);
    assert_eq!(admit_a2.new_epoch, 3);
    assert_eq!(admit_a2.new_image_hash, hash_a);
    assert!(!gate_ba.backing_quarantined());
}

#[test]
fn quarantines_on_failed_stop_and_refuses_later_admission() {
    let mut gate = ReplacementGate::new(baseline(1, [0xaa; 32], 0x0050_0100));
    gate.seal_admission(None).unwrap();
    gate.record_batch_drain(ok_batch(1)).unwrap();

    let mut ch = ok_channel();
    ch.stop_ok = false;
    assert_eq!(gate.record_channel_retirement(ch), Err(QuarantineReason::ChannelStopFailed));
    assert!(gate.is_quarantined());
    assert!(gate.backing_quarantined());
    assert_eq!(gate.last_completed(), Stage::BatchesDrained);
    // Sticky quarantine blocks any subsequent call.
    assert_eq!(gate.record_vas_teardown(ok_vas()), Err(QuarantineReason::ChannelStopFailed));
    assert_eq!(gate.admit_replacement(2, [0xbb; 32]), Err(QuarantineReason::ChannelStopFailed));
}

#[test]
fn quarantines_on_missing_fence_and_unexpected_gsp_event() {
    let mut gate = ReplacementGate::new(baseline(1, [0xaa; 32], 0x0050_0100));
    gate.seal_admission(None).unwrap();
    let mut b = ok_batch(0xdead_0001);
    b.copy_fence = 0;
    assert!(matches!(gate.record_batch_drain(b), Err(QuarantineReason::MissingFence { .. })));
    assert!(gate.backing_quarantined());

    let mut gate_ev = ReplacementGate::new(baseline(1, [0xaa; 32], 0x0050_0100));
    gate_ev.seal_admission(None).unwrap();
    gate_ev.record_batch_drain(ok_batch(1)).unwrap();
    let mut ch = ok_channel();
    ch.unexpected_event = Some(sex_gpu_nv::rpc::EV_MMU_FAULT_QUEUED);
    assert_eq!(
        gate_ev.record_channel_retirement(ch),
        Err(QuarantineReason::UnexpectedGspEvent(sex_gpu_nv::rpc::EV_MMU_FAULT_QUEUED))
    );
    assert!(gate_ev.backing_quarantined());
}

#[test]
fn quarantines_on_uncertain_header_only_free_at_any_object_layer() {
    // Channel FREE HeaderOnly
    let mut g1 = ReplacementGate::new(baseline(1, [0xaa; 32], 0x0050_0100));
    g1.seal_admission(None).unwrap();
    g1.record_batch_drain(ok_batch(1)).unwrap();
    let mut ch = ok_channel();
    ch.channel_free = FreeReply::HeaderOnly;
    assert_eq!(g1.record_channel_retirement(ch), Err(QuarantineReason::UncertainFree("channel")));
    assert!(g1.backing_quarantined());

    // Class 0x82 memory-list FREE HeaderOnly
    let mut g2 = ReplacementGate::new(baseline(1, [0xaa; 32], 0x0050_0100));
    g2.seal_admission(None).unwrap();
    g2.record_batch_drain(ok_batch(1)).unwrap();
    g2.record_channel_retirement(ok_channel()).unwrap();
    g2.record_vas_teardown(ok_vas()).unwrap();
    let mut ml = ok_memlist();
    ml.free_reply = FreeReply::HeaderOnly;
    assert_eq!(g2.record_memlist_retirement(ml), Err(QuarantineReason::UncertainFree("memlist_0x82")));
    assert!(g2.backing_quarantined());

    // Client FREE HeaderOnly during GSP unload
    let mut g3 = ReplacementGate::new(baseline(1, [0xaa; 32], 0x0050_0100));
    g3.seal_admission(None).unwrap();
    g3.record_batch_drain(ok_batch(1)).unwrap();
    g3.record_channel_retirement(ok_channel()).unwrap();
    g3.record_vas_teardown(ok_vas()).unwrap();
    g3.record_memlist_retirement(ok_memlist()).unwrap();
    let mut u = ok_unload();
    u.client_free = FreeReply::HeaderOnly;
    assert_eq!(g3.record_gsp_unload(u), Err(QuarantineReason::UncertainFree("client")));
    assert!(g3.backing_quarantined());
}

#[test]
fn catches_silent_zero_wpr2_false_positive_and_active_riscv_on_unload() {
    // Silent-zero BAR0 readback: WPR2_HI reads 0, but PMC_BOOT_0 also reads 0.
    let mut g1 = ReplacementGate::new(baseline(1, [0xaa; 32], 0x0050_0100));
    g1.seal_admission(None).unwrap();
    g1.record_batch_drain(ok_batch(1)).unwrap();
    g1.record_channel_retirement(ok_channel()).unwrap();
    g1.record_vas_teardown(ok_vas()).unwrap();
    g1.record_memlist_retirement(ok_memlist()).unwrap();
    let mut u1 = ok_unload();
    u1.boot0_after_unload = 0;
    assert_eq!(
        g1.record_gsp_unload(u1),
        Err(QuarantineReason::DeviceLostDuringUnload {
            expected_boot0: GA104_BOOT0,
            observed_boot0: 0,
        })
    );
    assert!(g1.backing_quarantined());

    // WPR2 cleared, boot0 intact, but GSP RISC-V still reports ACTIVE.
    let mut g2 = ReplacementGate::new(baseline(1, [0xaa; 32], 0x0050_0100));
    g2.seal_admission(None).unwrap();
    g2.record_batch_drain(ok_batch(1)).unwrap();
    g2.record_channel_retirement(ok_channel()).unwrap();
    g2.record_vas_teardown(ok_vas()).unwrap();
    g2.record_memlist_retirement(ok_memlist()).unwrap();
    let mut u2 = ok_unload();
    u2.gsp_riscv_active = true;
    assert_eq!(g2.record_gsp_unload(u2), Err(QuarantineReason::GspRiscvStillActive));
    assert!(g2.backing_quarantined());
}

#[test]
fn quarantines_on_uncertain_iotlb_reset_timeout_and_stale_flush_pointer() {
    let advance_to_gsp_unloaded = || {
        let mut g = ReplacementGate::new(baseline(1, [0xaa; 32], 0x0050_0100));
        g.seal_admission(None).unwrap();
        g.record_batch_drain(ok_batch(1)).unwrap();
        g.record_channel_retirement(ok_channel()).unwrap();
        g.record_vas_teardown(ok_vas()).unwrap();
        g.record_memlist_retirement(ok_memlist()).unwrap();
        g.record_gsp_unload(ok_unload()).unwrap();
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

    // Flush-page register still holds old epoch's DMA address after reset
    let mut g_flush = advance_to_gsp_unloaded();
    g_flush.record_pci_quiesce(ok_quiesce()).unwrap();
    let mut r_fl = ok_reset();
    r_fl.flush_regs = FlushRegs { low: 0x0050_0100, high: 0 };
    assert_eq!(
        g_flush.record_reset_postflight(r_fl),
        Err(QuarantineReason::FlushPageNotReset(FlushRegs { low: 0x0050_0100, high: 0 }))
    );
    assert!(g_flush.backing_quarantined());
}
