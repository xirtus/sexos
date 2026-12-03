#[path = "../kernel/src/gpu_crash_recovery_policy.rs"]
mod gpu_crash_recovery_policy;
#[path = "../kernel/src/gpu_crash_ticket_snapshot.rs"]
mod gpu_crash_ticket_snapshot;

use gpu_crash_recovery_policy as p;
use gpu_crash_ticket_snapshot as adapter;

fn v152() -> adapter::Snapshot {
    adapter::Snapshot {
        nonce: 1,
        epoch: 1,
        recovery_pd: 900,
        recovery_pd_unoccupied: true,
        crash_contained: true,
        workers_reaped: true,
        cold_generation: 1,
        cold_confirmed: true,
        restored_functions: 2,
        gpu_id: p::GPU_ID,
        hda_id: p::HDA_ID,
        bus_master_off: true,
        transactions_clear: true,
        boot0: p::BOOT0,
        wpr2_lo: 0,
        wpr2_hi: 0xe00,
        riscv_cpuctl: 0x10,
        flush_low: 0,
        flush_high: 0,
        stable_bar0_and_pci: true,
        dma_base: p::OLD_DMA_BASE,
        dma_len: p::OLD_DMA_LEN,
        dma_requesters: 1,
        dma_intact: true,
        dma_loans: 0,
        dma_stuck: 0,
        dma_faults: 0,
        dma_page_zero: 0,
        dma_overflows: 0,
        dma_pending: false,
    }
}

#[test]
fn exact_v152_snapshot_issues_only_a_ticket() {
    let mut ledger = p::RecoveryLedger::new();
    let facts = adapter::facts(v152()).unwrap();
    let ticket = p::issue_ticket(&mut ledger, facts).unwrap();
    // No fresh IOMMU staging has been observed, so no prepared recovery or
    // later proof exists. Using the quarantined pool as staging is denied.
    assert_eq!(p::prepare(ticket, p::StagingFacts {
        owner_pd: 900,
        range: p::DmaRange { base: p::OLD_DMA_BASE, len: p::OLD_DMA_LEN },
        iommu_mapped_rw: true,
        exclusive: true,
        old_dma_still_mapped_and_quarantined: true,
    }), Err(p::Reject::Staging));
    // A second ticket for the same crash is rejected after that failure.
    assert_eq!(
        p::issue_ticket(&mut ledger, adapter::facts(v152()).unwrap()),
        Err(p::Reject::Reused)
    );
}

#[test]
fn snapshot_rejects_missing_containment_or_cold_wake_and_dirty_dma() {
    for bad in [
        adapter::Snapshot {
            crash_contained: false,
            ..v152()
        },
        adapter::Snapshot {
            workers_reaped: false,
            ..v152()
        },
        adapter::Snapshot {
            cold_generation: 0,
            ..v152()
        },
        adapter::Snapshot {
            cold_confirmed: false,
            ..v152()
        },
        adapter::Snapshot {
            restored_functions: 1,
            ..v152()
        },
        adapter::Snapshot {
            bus_master_off: false,
            ..v152()
        },
        adapter::Snapshot {
            stable_bar0_and_pci: false,
            ..v152()
        },
    ] {
        assert_eq!(adapter::facts(bad), Err("crash_or_cold_wake_unqualified"));
    }
    for bad in [
        adapter::Snapshot {
            dma_requesters: 0,
            ..v152()
        },
        adapter::Snapshot {
            dma_intact: false,
            ..v152()
        },
        adapter::Snapshot {
            dma_loans: 1,
            ..v152()
        },
        adapter::Snapshot {
            dma_faults: 1,
            ..v152()
        },
        adapter::Snapshot {
            dma_page_zero: 1,
            ..v152()
        },
        adapter::Snapshot {
            dma_pending: true,
            ..v152()
        },
    ] {
        assert_eq!(
            adapter::facts(bad),
            Err("old_dma_not_quiet_and_quarantined")
        );
    }
}

#[test]
fn policy_rejects_observed_but_wrong_recovery_identity_or_wpr2_pair() {
    for bad in [
        adapter::Snapshot {
            recovery_pd_unoccupied: false,
            ..v152()
        },
        adapter::Snapshot {
            recovery_pd: p::GPU_PD,
            ..v152()
        },
        adapter::Snapshot {
            gpu_id: u32::MAX,
            ..v152()
        },
        adapter::Snapshot {
            wpr2_hi: 0,
            ..v152()
        },
        adapter::Snapshot {
            wpr2_lo: 1,
            ..v152()
        },
    ] {
        let mut ledger = p::RecoveryLedger::new();
        assert!(p::issue_ticket(&mut ledger, adapter::facts(bad).unwrap()).is_err());
    }
}
