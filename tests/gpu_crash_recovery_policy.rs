#[path = "../kernel/src/gpu_crash_recovery_policy.rs"]
mod policy;
use policy::*;

fn crash(nonce: u64) -> CrashFacts {
    CrashFacts {
        nonce,
        gpu_epoch: 1,
        crashed_pd: GPU_PD,
        recovery_pd: 900,
        recovery_pd_unoccupied: true,
        worker_reaped: true,
        cold_cut_verified: true,
        same_boot_wake: true,
        gpu_id: GPU_ID,
        hda_id: HDA_ID,
        boot0: BOOT0,
        wpr2_lo: 0,
        wpr2_hi: 0xe00,
        riscv_cpuctl: 0x10,
        flush_low: 0,
        flush_high: 0,
        stable_guarded_reads: true,
        old_dma: DmaRange {
            base: OLD_DMA_BASE,
            len: OLD_DMA_LEN,
        },
        old_dma_mapped: true,
        old_dma_quarantined: true,
        old_dma_loans: 0,
        iommu_faults: 0,
        iommu_pending: false,
    }
}
fn staging() -> StagingFacts {
    StagingFacts {
        owner_pd: 900,
        range: DmaRange {
            base: 0x6000_0000,
            len: 0x1_0000,
        },
        iommu_mapped_rw: true,
        exclusive: true,
        old_dma_still_mapped_and_quarantined: true,
    }
}
fn unload(nonce: u64) -> SignedUnloadObservation {
    SignedUnloadObservation {
        nonce,
        epoch: 1,
        staging: staging().range,
        booter_sha256: BOOTER_UNLOAD_R535_SHA256,
        fwsec_signature_checked: true,
        booter_signature_checked: true,
        fwsec_sb_completed: true,
        sec2_unload_completed: true,
        mailbox0: 0xff,
        mailbox1: 0xff,
        bounded: true,
        boot0: BOOT0,
        wpr2_hi_first: 0,
        wpr2_hi_second: 0,
        riscv_cpuctl: 0x10,
        pci_guards_stable: true,
        old_dma_still_mapped_and_quarantined: true,
    }
}
fn post(nonce: u64) -> PostFlrFacts {
    PostFlrFacts {
        nonce,
        epoch: 1,
        flr_attempted_once: true,
        settled_100ms: true,
        gpu_id: GPU_ID,
        hda_id: HDA_ID,
        bars_restored: true,
        bus_master_off: true,
        transactions_clear: true,
        boot0: BOOT0,
        wpr2_hi_first: 0,
        wpr2_hi_second: 0,
        riscv_cpuctl: 0x10,
        flush_low: 0,
        flush_high: 0,
        stable_guarded_reads: true,
        old_dma_still_mapped_and_quarantined: true,
    }
}
fn vtd(nonce: u64) -> VtdRetirementFacts {
    VtdRetirementFacts {
        nonce,
        epoch: 1,
        old_dma: DmaRange {
            base: OLD_DMA_BASE,
            len: OLD_DMA_LEN,
        },
        requester_detached: true,
        context_invalidated: true,
        iotlb_invalidated: true,
        faults: 0,
        pending_fault: false,
        old_dma_still_quarantined: true,
    }
}

#[test]
fn v152_state_needs_every_proof_before_new_epoch() {
    let mut ledger = RecoveryLedger::default();
    let ticket = issue_ticket(&mut ledger, crash(41)).unwrap();
    let prepared = prepare(ticket, staging()).unwrap();
    let signed = accept_unload(prepared, unload(41)).unwrap();
    let reset = accept_post_flr(signed, post(41)).unwrap();
    assert_eq!(
        admit_new_epoch(&mut ledger, reset, vtd(41)).unwrap(),
        NewEpochGrant {
            nonce: 41,
            epoch: 2
        }
    );
    assert_eq!(issue_ticket(&mut ledger, crash(41)), Err(Reject::Reused));
    assert!(issue_ticket(&mut ledger, crash(42)).is_ok());
}

#[test]
fn rejects_unqualified_crash_and_preserves_nonce_for_a_valid_attempt() {
    let mut ledger = RecoveryLedger::default();
    for mutate in [
        |f: &mut CrashFacts| f.worker_reaped = false,
        |f: &mut CrashFacts| f.recovery_pd_unoccupied = false,
        |f: &mut CrashFacts| f.cold_cut_verified = false,
        |f: &mut CrashFacts| f.wpr2_hi = 0,
        |f: &mut CrashFacts| f.wpr2_lo = 1,
        |f: &mut CrashFacts| f.riscv_cpuctl = 0x90,
        |f: &mut CrashFacts| f.stable_guarded_reads = false,
    ] {
        let mut facts = crash(1);
        mutate(&mut facts);
        assert_eq!(issue_ticket(&mut ledger, facts), Err(Reject::Crash));
    }
    let mut facts = crash(1);
    facts.old_dma_quarantined = false;
    assert_eq!(issue_ticket(&mut ledger, facts), Err(Reject::Dma));
    let mut facts = crash(1);
    facts.iommu_pending = true;
    assert_eq!(issue_ticket(&mut ledger, facts), Err(Reject::Dma));
    assert!(issue_ticket(&mut ledger, crash(1)).is_ok());
    assert_eq!(issue_ticket(&mut ledger, crash(2)), Err(Reject::Reused));
}

#[test]
fn rejects_old_pool_overlap_unmapped_or_unowned_staging() {
    for bad in [
        StagingFacts {
            range: DmaRange {
                base: OLD_DMA_BASE,
                len: 0x10000,
            },
            ..staging()
        },
        StagingFacts {
            range: DmaRange {
                base: OLD_DMA_BASE + OLD_DMA_LEN - 0x1000,
                len: 0x10000,
            },
            ..staging()
        },
        StagingFacts {
            range: DmaRange {
                base: u64::MAX & !0xfff,
                len: 0x10000,
            },
            ..staging()
        },
        StagingFacts {
            owner_pd: GPU_PD,
            ..staging()
        },
        StagingFacts {
            iommu_mapped_rw: false,
            ..staging()
        },
        StagingFacts {
            old_dma_still_mapped_and_quarantined: false,
            ..staging()
        },
    ] {
        let mut ledger = RecoveryLedger::default();
        let ticket = issue_ticket(&mut ledger, crash(1)).unwrap();
        assert_eq!(prepare(ticket, bad), Err(Reject::Staging));
    }
}

#[test]
fn rejects_forged_or_partial_signed_unload() {
    for bad in [
        SignedUnloadObservation {
            nonce: 2,
            ..unload(1)
        },
        SignedUnloadObservation {
            epoch: 2,
            ..unload(1)
        },
        SignedUnloadObservation {
            booter_sha256: [0; 32],
            ..unload(1)
        },
        SignedUnloadObservation {
            fwsec_signature_checked: false,
            ..unload(1)
        },
        SignedUnloadObservation {
            sec2_unload_completed: false,
            ..unload(1)
        },
        SignedUnloadObservation {
            mailbox1: 0,
            ..unload(1)
        },
        SignedUnloadObservation {
            bounded: false,
            ..unload(1)
        },
        SignedUnloadObservation {
            wpr2_hi_second: 0xe00,
            ..unload(1)
        },
        SignedUnloadObservation {
            old_dma_still_mapped_and_quarantined: false,
            ..unload(1)
        },
    ] {
        let mut ledger = RecoveryLedger::default();
        let p = prepare(issue_ticket(&mut ledger, crash(1)).unwrap(), staging()).unwrap();
        assert_eq!(accept_unload(p, bad), Err(Reject::Unload));
        assert_eq!(issue_ticket(&mut ledger, crash(1)), Err(Reject::Reused));
    }
}

#[test]
fn reset_and_vtd_failures_never_admit_epoch() {
    for bad in [
        PostFlrFacts {
            settled_100ms: false,
            ..post(1)
        },
        PostFlrFacts {
            bars_restored: false,
            ..post(1)
        },
        PostFlrFacts {
            bus_master_off: false,
            ..post(1)
        },
        PostFlrFacts {
            wpr2_hi_first: 0xe00,
            ..post(1)
        },
        PostFlrFacts {
            flush_low: 1,
            ..post(1)
        },
    ] {
        let mut ledger = RecoveryLedger::default();
        let p = prepare(issue_ticket(&mut ledger, crash(1)).unwrap(), staging()).unwrap();
        let signed = accept_unload(p, unload(1)).unwrap();
        assert_eq!(accept_post_flr(signed, bad), Err(Reject::Reset));
    }
    for bad in [
        VtdRetirementFacts { nonce: 2, ..vtd(1) },
        VtdRetirementFacts {
            old_dma: staging().range,
            ..vtd(1)
        },
        VtdRetirementFacts {
            requester_detached: false,
            ..vtd(1)
        },
        VtdRetirementFacts {
            iotlb_invalidated: false,
            ..vtd(1)
        },
        VtdRetirementFacts {
            pending_fault: true,
            ..vtd(1)
        },
        VtdRetirementFacts {
            old_dma_still_quarantined: false,
            ..vtd(1)
        },
    ] {
        let mut ledger = RecoveryLedger::default();
        let p = prepare(issue_ticket(&mut ledger, crash(1)).unwrap(), staging()).unwrap();
        let signed = accept_unload(p, unload(1)).unwrap();
        let reset = accept_post_flr(signed, post(1)).unwrap();
        assert_eq!(admit_new_epoch(&mut ledger, reset, bad), Err(Reject::Vtd));
        assert_eq!(issue_ticket(&mut ledger, crash(2)), Err(Reject::Reused));
    }
}
