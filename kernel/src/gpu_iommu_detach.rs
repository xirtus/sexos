// SPDX-License-Identifier: GPL-3.0-only
//! Pure fail-closed model of GPU static-pool IOMMU requester invalidation.
//!
//! Models the exact invariants required before detaching `GPU_PD` requesters in
//! `kernel/src/iommu.rs` (`State.domains`, `State.devices`, `Unit::attach(..., None, ...)`,
//! and VT-d/AMD-Vi context + IOTLB invalidation):
//! - binds strictly to `GPU_PD` (`53`) and requires `expected_gpu_bdf` (e.g.
//!   `01:00.0`) to appear in `GPU_PD`'s enumerated `State.devices` entries,
//! - derives `did` from `State.domains` (`DomainEntry`) rather than per-device
//!   entries, matching `kernel/src/iommu.rs:66-87`,
//! - rejects shared requester BDFs, shared domain IDs, missing/disabled/faulted
//!   units, and `pool_preserved == false` **before** touching any requester,
//! - verifies `after.unit == t.unit` on post-detach unit readback,
//! - preserves the exact count and identity of already-detached requesters on
//!   any mid-flight or post-detach failure so quarantine logs never suggest zero
//!   mutation, and
//! - preserves the BOOT-owned 64 MiB static DMA pool pages throughout.
//!
//! **Scope boundary:** Pure transition/receipt model only. Not invoked from
//! `kernel/src/service_restart.rs` or `kernel/src/iommu.rs` yet: calling live
//! `Unit::attach(..., None, ...)` before a qualified GPU reset and sibling
//! function (`01:00.1`) policy exist would unmap active DMA requesters while
//! the device is unreset and break `observe_gpu_dma_custody`'s live snapshot.

/// Matches `sex_pdx::nvidia_gpu::GPU_PD` and `kernel/src/service_restart.rs`.
pub(crate) const GPU_PD: u32 = 53;
pub(crate) const MAX_GPU_REQUESTERS: usize = 8;

/// Mirrors `kernel/src/iommu.rs::Domain` identity fields `(pd, did)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DomainEntry {
    pub(crate) pd: u32,
    pub(crate) did: u16,
}

/// Mirrors `kernel/src/iommu.rs::Device` fields `(bdf, pd, unit)` (no per-device DID).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RequesterEntry {
    /// Packed PCI BDF: `(bus << 8) | (dev << 3) | func`.
    pub(crate) bdf: u16,
    pub(crate) pd: u32,
    pub(crate) unit: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UnitStatus {
    pub(crate) unit: usize,
    pub(crate) enabled: bool,
    pub(crate) faults: u64,
    pub(crate) overflows: u64,
    pub(crate) pending_fault: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DetachOutcome {
    Confirmed,
    TimedOut,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RequesterDetachRecord {
    pub(crate) bdf: u16,
    pub(crate) unit: usize,
    pub(crate) did: u16,
    pub(crate) outcome: DetachOutcome,
}

const EMPTY_RECORD: RequesterDetachRecord = RequesterDetachRecord {
    bdf: 0,
    unit: 0,
    did: 0,
    outcome: DetachOutcome::Rejected,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GpuDetachReceipt {
    pub(crate) pd: u32,
    pub(crate) did: u16,
    pub(crate) expected_gpu_bdf: u16,
    pub(crate) pool_preserved: bool,
    pub(crate) count: usize,
    pub(crate) records: [RequesterDetachRecord; MAX_GPU_REQUESTERS],
}

/// Cause of a post-detach quarantine after `mutated_count` requesters were already detached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PostDetachCause {
    DetachFailed(DetachOutcome),
    MissingUnit { unit: usize },
    UnitMismatch { expected: usize, observed: usize },
    DisabledUnit { unit: usize },
    UnitFaultOrOverflow { unit: usize, faults: u64, overflows: u64, pending_fault: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DetachError {
    WrongDomain(u32),
    InvalidExpectedGpuBdf(u16),
    PoolNotPreserved,
    MissingGpuDomain,
    DuplicateGpuDomain,
    InvalidDomainId(u16),
    SharedDomainId { did: u16, other_pd: u32 },
    NoGpuRequesters,
    MissingExpectedGpuBdf(u16),
    TooManyRequesters(usize),
    DuplicateRequester(u16),
    SharedRequester { bdf: u16, other_pd: u32 },
    MissingUnit { bdf: u16, unit: usize },
    DisabledUnit { bdf: u16, unit: usize },
    UnitFaultOrOverflow { unit: usize, faults: u64, overflows: u64, pending_fault: bool },
    /// Quarantined after `mutated_count` requesters had `detach_requester` invoked.
    /// `mutated[..mutated_count]` preserves every mutated requester so quarantine
    /// logs never imply zero mutation.
    QuarantinedAfterMutation {
        mutated_count: usize,
        mutated: [RequesterDetachRecord; MAX_GPU_REQUESTERS],
        failed_bdf: u16,
        failed_unit: usize,
        cause: PostDetachCause,
    },
}

impl DetachError {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::WrongDomain(_) => "wrong_gpu_domain",
            Self::InvalidExpectedGpuBdf(_) => "invalid_expected_gpu_bdf",
            Self::PoolNotPreserved => "static_pool_not_preserved",
            Self::MissingGpuDomain => "missing_gpu_domain",
            Self::DuplicateGpuDomain => "duplicate_gpu_domain",
            Self::InvalidDomainId(_) => "invalid_gpu_did",
            Self::SharedDomainId { .. } => "shared_gpu_did",
            Self::NoGpuRequesters => "no_gpu_requesters",
            Self::MissingExpectedGpuBdf(_) => "missing_expected_gpu_bdf",
            Self::TooManyRequesters(_) => "too_many_gpu_requesters",
            Self::DuplicateRequester(_) => "duplicate_gpu_requester",
            Self::SharedRequester { .. } => "shared_gpu_requester",
            Self::MissingUnit { .. } => "missing_iommu_unit",
            Self::DisabledUnit { .. } => "disabled_iommu_unit",
            Self::UnitFaultOrOverflow { .. } => "iommu_unit_fault_or_overflow",
            Self::QuarantinedAfterMutation { .. } => "quarantined_after_mutation",
        }
    }
}

fn find_unit(units: &[UnitStatus], id: usize) -> Option<UnitStatus> {
    units.iter().copied().find(|u| u.unit == id)
}

/// Validate topology against `GPU_PD` + `expected_gpu_bdf` and execute checked
/// per-requester invalidation.
///
/// All pre-flight checks complete before `detach_requester` is invoked on any
/// BDF. Any failure during or after a detach call returns
/// [`DetachError::QuarantinedAfterMutation`] with the exact mutated records.
pub(crate) fn detach_gpu_requesters(
    gpu_pd: u32,
    expected_gpu_bdf: u16,
    pool_preserved: bool,
    domains: &[DomainEntry],
    devices: &[RequesterEntry],
    units_before: &[UnitStatus],
    mut detach_requester: impl FnMut(u16, usize, u16) -> DetachOutcome,
    mut read_unit_after: impl FnMut(usize) -> Option<UnitStatus>,
) -> Result<GpuDetachReceipt, DetachError> {
    if gpu_pd != GPU_PD {
        return Err(DetachError::WrongDomain(gpu_pd));
    }
    if expected_gpu_bdf == 0 || expected_gpu_bdf == u16::MAX {
        return Err(DetachError::InvalidExpectedGpuBdf(expected_gpu_bdf));
    }
    if !pool_preserved {
        return Err(DetachError::PoolNotPreserved);
    }

    // Derive GPU DID solely from the trusted Domain table and verify uniqueness.
    let mut gpu_did: Option<u16> = None;
    for &dom in domains {
        if dom.pd == GPU_PD {
            if gpu_did.is_some() {
                return Err(DetachError::DuplicateGpuDomain);
            }
            if dom.did == 0 {
                return Err(DetachError::InvalidDomainId(dom.did));
            }
            gpu_did = Some(dom.did);
        }
    }
    let Some(did) = gpu_did else {
        return Err(DetachError::MissingGpuDomain);
    };
    for &dom in domains {
        if dom.pd != GPU_PD && dom.did == did {
            return Err(DetachError::SharedDomainId { did, other_pd: dom.pd });
        }
    }

    // Enumerate every GPU_PD requester and require expected_gpu_bdf to be present.
    let mut targets = [RequesterEntry { bdf: 0, pd: 0, unit: 0 }; MAX_GPU_REQUESTERS];
    let mut count = 0usize;
    let mut saw_expected_gpu = false;

    for &entry in devices {
        if entry.pd != GPU_PD {
            continue;
        }
        if count >= MAX_GPU_REQUESTERS {
            return Err(DetachError::TooManyRequesters(count + 1));
        }
        if targets[..count].iter().any(|t| t.bdf == entry.bdf) {
            return Err(DetachError::DuplicateRequester(entry.bdf));
        }
        if entry.bdf == expected_gpu_bdf {
            saw_expected_gpu = true;
        }
        targets[count] = entry;
        count += 1;
    }

    if count == 0 {
        return Err(DetachError::NoGpuRequesters);
    }
    if !saw_expected_gpu {
        return Err(DetachError::MissingExpectedGpuBdf(expected_gpu_bdf));
    }

    // Reject any GPU_PD requester BDF shared with another protection domain.
    for &entry in devices {
        if entry.pd != GPU_PD && targets[..count].iter().any(|t| t.bdf == entry.bdf) {
            return Err(DetachError::SharedRequester { bdf: entry.bdf, other_pd: entry.pd });
        }
    }

    // Reject missing, disabled, or faulted IOMMU units before touching hardware.
    for &t in &targets[..count] {
        let Some(u) = find_unit(units_before, t.unit) else {
            return Err(DetachError::MissingUnit { bdf: t.bdf, unit: t.unit });
        };
        if !u.enabled {
            return Err(DetachError::DisabledUnit { bdf: t.bdf, unit: t.unit });
        }
        if u.faults != 0 || u.overflows != 0 || u.pending_fault {
            return Err(DetachError::UnitFaultOrOverflow {
                unit: u.unit,
                faults: u.faults,
                overflows: u.overflows,
                pending_fault: u.pending_fault,
            });
        }
    }

    let mut records = [EMPTY_RECORD; MAX_GPU_REQUESTERS];
    for (idx, &t) in targets[..count].iter().enumerate() {
        let outcome = detach_requester(t.bdf, t.unit, did);
        records[idx] = RequesterDetachRecord {
            bdf: t.bdf,
            unit: t.unit,
            did,
            outcome,
        };
        let mutated_count = idx + 1;
        if outcome != DetachOutcome::Confirmed {
            return Err(DetachError::QuarantinedAfterMutation {
                mutated_count,
                mutated: records,
                failed_bdf: t.bdf,
                failed_unit: t.unit,
                cause: PostDetachCause::DetachFailed(outcome),
            });
        }
        let Some(after) = read_unit_after(t.unit) else {
            return Err(DetachError::QuarantinedAfterMutation {
                mutated_count,
                mutated: records,
                failed_bdf: t.bdf,
                failed_unit: t.unit,
                cause: PostDetachCause::MissingUnit { unit: t.unit },
            });
        };
        if after.unit != t.unit {
            return Err(DetachError::QuarantinedAfterMutation {
                mutated_count,
                mutated: records,
                failed_bdf: t.bdf,
                failed_unit: t.unit,
                cause: PostDetachCause::UnitMismatch { expected: t.unit, observed: after.unit },
            });
        }
        if !after.enabled {
            return Err(DetachError::QuarantinedAfterMutation {
                mutated_count,
                mutated: records,
                failed_bdf: t.bdf,
                failed_unit: t.unit,
                cause: PostDetachCause::DisabledUnit { unit: after.unit },
            });
        }
        if after.faults != 0 || after.overflows != 0 || after.pending_fault {
            return Err(DetachError::QuarantinedAfterMutation {
                mutated_count,
                mutated: records,
                failed_bdf: t.bdf,
                failed_unit: t.unit,
                cause: PostDetachCause::UnitFaultOrOverflow {
                    unit: after.unit,
                    faults: after.faults,
                    overflows: after.overflows,
                    pending_fault: after.pending_fault,
                },
            });
        }
    }

    Ok(GpuDetachReceipt {
        pd: GPU_PD,
        did,
        expected_gpu_bdf,
        pool_preserved,
        count,
        records,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GPU_DID: u16 = 7;
    const BDF_GPU: u16 = 0x0100; // 01:00.0
    const BDF_HDA: u16 = 0x0101; // 01:00.1

    fn clean_unit(unit: usize) -> UnitStatus {
        UnitStatus { unit, enabled: true, faults: 0, overflows: 0, pending_fault: false }
    }

    fn base_domains() -> [DomainEntry; 2] {
        [DomainEntry { pd: GPU_PD, did: GPU_DID }, DomainEntry { pd: 13, did: 3 }]
    }

    #[test]
    fn detaches_all_gpu_requesters_deriving_did_from_domains() {
        let domains = base_domains();
        let devices = [
            RequesterEntry { bdf: BDF_GPU, pd: GPU_PD, unit: 0 },
            RequesterEntry { bdf: BDF_HDA, pd: GPU_PD, unit: 0 },
            RequesterEntry { bdf: 0x0014, pd: 13, unit: 1 },
        ];
        let units = [clean_unit(0), clean_unit(1)];
        let receipt = detach_gpu_requesters(
            GPU_PD,
            BDF_GPU,
            true,
            &domains,
            &devices,
            &units,
            |_, _, _| DetachOutcome::Confirmed,
            |u| Some(clean_unit(u)),
        )
        .unwrap();

        assert_eq!(receipt.pd, GPU_PD);
        assert_eq!(receipt.did, GPU_DID);
        assert_eq!(receipt.expected_gpu_bdf, BDF_GPU);
        assert!(receipt.pool_preserved);
        assert_eq!(receipt.count, 2);
        assert_eq!(
            receipt.records[0],
            RequesterDetachRecord { bdf: BDF_GPU, unit: 0, did: GPU_DID, outcome: DetachOutcome::Confirmed }
        );
        assert_eq!(
            receipt.records[1],
            RequesterDetachRecord { bdf: BDF_HDA, unit: 0, did: GPU_DID, outcome: DetachOutcome::Confirmed }
        );
    }

    #[test]
    fn rejects_non_gpu_pd_missing_expected_bdf_alias_only_and_shared_state_before_detach() {
        let mut called = false;
        let mut fail_if_called = |_: u16, _: usize, _: u16| {
            called = true;
            DetachOutcome::Confirmed
        };
        let domains = base_domains();

        // Non-GPU PD (e.g. PD 13) is rejected even if it owns a device.
        let other_pd_dev = [RequesterEntry { bdf: 0x0014, pd: 13, unit: 0 }];
        assert_eq!(
            detach_gpu_requesters(13, 0x0014, true, &domains, &other_pd_dev, &[clean_unit(0)], &mut fail_if_called, |_| Some(clean_unit(0))),
            Err(DetachError::WrongDomain(13))
        );

        // Only alias/sibling (01:00.1) present without expected GPU PF (01:00.0) is rejected.
        let alias_only = [RequesterEntry { bdf: BDF_HDA, pd: GPU_PD, unit: 0 }];
        assert_eq!(
            detach_gpu_requesters(GPU_PD, BDF_GPU, true, &domains, &alias_only, &[clean_unit(0)], &mut fail_if_called, |_| Some(clean_unit(0))),
            Err(DetachError::MissingExpectedGpuBdf(BDF_GPU))
        );

        // Shared BDF across PD 53 and PD 10
        let shared_bdf = [
            RequesterEntry { bdf: BDF_GPU, pd: GPU_PD, unit: 0 },
            RequesterEntry { bdf: BDF_GPU, pd: 10, unit: 0 },
        ];
        assert_eq!(
            detach_gpu_requesters(GPU_PD, BDF_GPU, true, &domains, &shared_bdf, &[clean_unit(0)], &mut fail_if_called, |_| Some(clean_unit(0))),
            Err(DetachError::SharedRequester { bdf: BDF_GPU, other_pd: 10 })
        );

        // Shared DID in Domain table
        let shared_did = [
            DomainEntry { pd: GPU_PD, did: GPU_DID },
            DomainEntry { pd: 13, did: GPU_DID },
        ];
        let one = [RequesterEntry { bdf: BDF_GPU, pd: GPU_PD, unit: 0 }];
        assert_eq!(
            detach_gpu_requesters(GPU_PD, BDF_GPU, true, &shared_did, &one, &[clean_unit(0)], &mut fail_if_called, |_| Some(clean_unit(0))),
            Err(DetachError::SharedDomainId { did: GPU_DID, other_pd: 13 })
        );

        // Disabled IOMMU unit
        let disabled = [UnitStatus { enabled: false, ..clean_unit(0) }];
        assert_eq!(
            detach_gpu_requesters(GPU_PD, BDF_GPU, true, &domains, &one, &disabled, &mut fail_if_called, |_| Some(clean_unit(0))),
            Err(DetachError::DisabledUnit { bdf: BDF_GPU, unit: 0 })
        );

        assert!(!called, "detach_requester must not be called when preflight rejects");
    }

    #[test]
    fn preserves_mutated_records_on_post_detach_unit_mismatch_fault_or_timeout() {
        let domains = base_domains();
        let devices = [
            RequesterEntry { bdf: BDF_GPU, pd: GPU_PD, unit: 0 },
            RequesterEntry { bdf: BDF_HDA, pd: GPU_PD, unit: 0 },
        ];
        let units = [clean_unit(0)];

        // Post-detach read_unit_after returns a DIFFERENT unit (unit 1 instead of 0).
        let err_mismatch = detach_gpu_requesters(
            GPU_PD,
            BDF_GPU,
            true,
            &domains,
            &devices,
            &units,
            |_, _, _| DetachOutcome::Confirmed,
            |_| Some(clean_unit(1)),
        )
        .unwrap_err();
        match err_mismatch {
            DetachError::QuarantinedAfterMutation {
                mutated_count,
                mutated,
                failed_bdf,
                failed_unit,
                cause,
            } => {
                assert_eq!(mutated_count, 1);
                assert_eq!(mutated[0].bdf, BDF_GPU);
                assert_eq!(mutated[0].outcome, DetachOutcome::Confirmed);
                assert_eq!((failed_bdf, failed_unit), (BDF_GPU, 0));
                assert_eq!(cause, PostDetachCause::UnitMismatch { expected: 0, observed: 1 });
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(err_mismatch.reason(), "quarantined_after_mutation");

        // Second requester times out: both requesters are recorded (1st Confirmed, 2nd TimedOut).
        let err_timeout = detach_gpu_requesters(
            GPU_PD,
            BDF_GPU,
            true,
            &domains,
            &devices,
            &units,
            |bdf, _, _| if bdf == BDF_GPU { DetachOutcome::Confirmed } else { DetachOutcome::TimedOut },
            |u| Some(clean_unit(u)),
        )
        .unwrap_err();
        match err_timeout {
            DetachError::QuarantinedAfterMutation {
                mutated_count,
                mutated,
                failed_bdf,
                failed_unit,
                cause,
            } => {
                assert_eq!(mutated_count, 2);
                assert_eq!(mutated[0].outcome, DetachOutcome::Confirmed);
                assert_eq!(mutated[1].outcome, DetachOutcome::TimedOut);
                assert_eq!((failed_bdf, failed_unit), (BDF_HDA, 0));
                assert_eq!(cause, PostDetachCause::DetachFailed(DetachOutcome::TimedOut));
            }
            other => panic!("unexpected error: {other:?}"),
        }

        // Post-detach fault on first requester still records mutated_count = 1.
        let err_fault = detach_gpu_requesters(
            GPU_PD,
            BDF_GPU,
            true,
            &domains,
            &devices[..1],
            &units,
            |_, _, _| DetachOutcome::Confirmed,
            |u| Some(UnitStatus { faults: 1, ..clean_unit(u) }),
        )
        .unwrap_err();
        assert!(matches!(
            err_fault,
            DetachError::QuarantinedAfterMutation {
                mutated_count: 1,
                cause: PostDetachCause::UnitFaultOrOverflow { unit: 0, faults: 1, .. },
                ..
            }
        ));
    }
}
