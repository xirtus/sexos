// SPDX-License-Identifier: GPL-3.0-only
//! Pure fail-closed model of GPU static-pool IOMMU requester invalidation.
//!
//! Models the exact invariants required before detaching `GPU_PD` requesters in
//! `kernel/src/iommu.rs` (`State.devices`, `Unit::attach(..., None, ...)`, and
//! VT-d/AMD-Vi context + IOTLB invalidation):
//! - enumerates every `State.devices` requester owned by `gpu_pd`,
//! - rejects shared requester BDFs, shared domain IDs, missing/disabled units,
//!   and pre-existing unit faults/overflows **before** touching any requester,
//! - records exact `(bdf, unit, did, outcome)` per requester,
//! - treats any timeout, rejection, partial detach, or post-detach fault delta
//!   as quarantine, and
//! - preserves the BOOT-owned 64 MiB static DMA pool pages throughout.
//!
//! **Scope boundary:** Pure transition/receipt model only. Not invoked from
//! `kernel/src/service_restart.rs` or `kernel/src/iommu.rs` yet: calling live
//! `Unit::attach(..., None, ...)` before a qualified GPU reset and sibling
//! function (`01:00.1`) policy exist would unmap active DMA requesters while
//! the device is unreset and break `observe_gpu_dma_custody`'s live snapshot.

pub(crate) const MAX_GPU_REQUESTERS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RequesterEntry {
    /// Packed PCI BDF: `(bus << 8) | (dev << 3) | func`.
    pub(crate) bdf: u16,
    pub(crate) pd: u32,
    pub(crate) unit: usize,
    pub(crate) did: u16,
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
    pub(crate) pool_preserved: bool,
    pub(crate) count: usize,
    pub(crate) records: [RequesterDetachRecord; MAX_GPU_REQUESTERS],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DetachError {
    WrongDomain,
    PoolNotPreserved,
    NoGpuRequesters,
    TooManyRequesters(usize),
    DuplicateRequester(u16),
    SharedRequester { bdf: u16, other_pd: u32 },
    InvalidDomainId(u16),
    InconsistentDomainId { bdf: u16, expected: u16, observed: u16 },
    SharedDomainId { did: u16, other_pd: u32 },
    MissingUnit { bdf: u16, unit: usize },
    DisabledUnit { bdf: u16, unit: usize },
    UnitFaultOrOverflow { unit: usize, faults: u64, overflows: u64, pending_fault: bool },
    PartialDetachQuarantined {
        completed: usize,
        failed_bdf: u16,
        failed_unit: usize,
        outcome: DetachOutcome,
    },
}

impl DetachError {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::WrongDomain => "wrong_gpu_domain",
            Self::PoolNotPreserved => "static_pool_not_preserved",
            Self::NoGpuRequesters => "no_gpu_requesters",
            Self::TooManyRequesters(_) => "too_many_gpu_requesters",
            Self::DuplicateRequester(_) => "duplicate_gpu_requester",
            Self::SharedRequester { .. } => "shared_gpu_requester",
            Self::InvalidDomainId(_) => "invalid_gpu_did",
            Self::InconsistentDomainId { .. } => "inconsistent_gpu_did",
            Self::SharedDomainId { .. } => "shared_gpu_did",
            Self::MissingUnit { .. } => "missing_iommu_unit",
            Self::DisabledUnit { .. } => "disabled_iommu_unit",
            Self::UnitFaultOrOverflow { .. } => "iommu_unit_fault_or_overflow",
            Self::PartialDetachQuarantined { .. } => "partial_detach_quarantined",
        }
    }
}

fn find_unit(units: &[UnitStatus], id: usize) -> Option<UnitStatus> {
    units.iter().copied().find(|u| u.unit == id)
}

/// Validate topology and execute checked per-requester invalidation.
///
/// Pre-flight checks run to completion before `detach_requester` is invoked on
/// any BDF, avoiding partial detach on malformed or shared requester state.
pub(crate) fn detach_gpu_requesters(
    gpu_pd: u32,
    pool_preserved: bool,
    devices: &[RequesterEntry],
    units_before: &[UnitStatus],
    mut detach_requester: impl FnMut(u16, usize, u16) -> DetachOutcome,
    mut read_unit_after: impl FnMut(usize) -> Option<UnitStatus>,
) -> Result<GpuDetachReceipt, DetachError> {
    if gpu_pd == 0 {
        return Err(DetachError::WrongDomain);
    }
    if !pool_preserved {
        return Err(DetachError::PoolNotPreserved);
    }

    let mut targets = [RequesterEntry { bdf: 0, pd: 0, unit: 0, did: 0 }; MAX_GPU_REQUESTERS];
    let mut count = 0usize;
    let mut gpu_did: Option<u16> = None;

    for &entry in devices {
        if entry.pd != gpu_pd {
            continue;
        }
        if count >= MAX_GPU_REQUESTERS {
            return Err(DetachError::TooManyRequesters(count + 1));
        }
        if targets[..count].iter().any(|t| t.bdf == entry.bdf) {
            return Err(DetachError::DuplicateRequester(entry.bdf));
        }
        if entry.did == 0 {
            return Err(DetachError::InvalidDomainId(entry.did));
        }
        match gpu_did {
            None => gpu_did = Some(entry.did),
            Some(expected) if expected != entry.did => {
                return Err(DetachError::InconsistentDomainId {
                    bdf: entry.bdf,
                    expected,
                    observed: entry.did,
                });
            }
            Some(_) => {}
        }
        targets[count] = entry;
        count += 1;
    }

    let Some(did) = gpu_did else {
        return Err(DetachError::NoGpuRequesters);
    };

    // Reject any requester BDF or DID shared with another protection domain.
    for &entry in devices {
        if entry.pd == gpu_pd {
            continue;
        }
        if targets[..count].iter().any(|t| t.bdf == entry.bdf) {
            return Err(DetachError::SharedRequester { bdf: entry.bdf, other_pd: entry.pd });
        }
        if entry.did == did {
            return Err(DetachError::SharedDomainId { did, other_pd: entry.pd });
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
        if outcome != DetachOutcome::Confirmed {
            return Err(DetachError::PartialDetachQuarantined {
                completed: idx,
                failed_bdf: t.bdf,
                failed_unit: t.unit,
                outcome,
            });
        }
        let Some(after) = read_unit_after(t.unit) else {
            return Err(DetachError::MissingUnit { bdf: t.bdf, unit: t.unit });
        };
        if !after.enabled {
            return Err(DetachError::DisabledUnit { bdf: t.bdf, unit: t.unit });
        }
        if after.faults != 0 || after.overflows != 0 || after.pending_fault {
            return Err(DetachError::UnitFaultOrOverflow {
                unit: after.unit,
                faults: after.faults,
                overflows: after.overflows,
                pending_fault: after.pending_fault,
            });
        }
        records[idx] = RequesterDetachRecord {
            bdf: t.bdf,
            unit: t.unit,
            did,
            outcome,
        };
    }

    Ok(GpuDetachReceipt {
        pd: gpu_pd,
        did,
        pool_preserved,
        count,
        records,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GPU_PD: u32 = 53;
    const GPU_DID: u16 = 7;
    const BDF_GPU: u16 = 0x0100; // 01:00.0
    const BDF_HDA: u16 = 0x0101; // 01:00.1

    fn clean_unit(unit: usize) -> UnitStatus {
        UnitStatus { unit, enabled: true, faults: 0, overflows: 0, pending_fault: false }
    }

    #[test]
    fn detaches_all_gpu_requesters_and_preserves_static_pool() {
        let devices = [
            RequesterEntry { bdf: BDF_GPU, pd: GPU_PD, unit: 0, did: GPU_DID },
            RequesterEntry { bdf: BDF_HDA, pd: GPU_PD, unit: 0, did: GPU_DID },
            RequesterEntry { bdf: 0x0014, pd: 13, unit: 1, did: 3 },
        ];
        let units = [clean_unit(0), clean_unit(1)];
        let receipt = detach_gpu_requesters(
            GPU_PD,
            true,
            &devices,
            &units,
            |_, _, _| DetachOutcome::Confirmed,
            |u| Some(clean_unit(u)),
        )
        .unwrap();

        assert_eq!(receipt.pd, GPU_PD);
        assert_eq!(receipt.did, GPU_DID);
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
    fn rejects_shared_requester_shared_did_or_disabled_unit_before_detaching() {
        let mut called = false;
        let mut fail_if_called = |_: u16, _: usize, _: u16| {
            called = true;
            DetachOutcome::Confirmed
        };

        // Shared BDF across PD 53 and PD 10
        let shared_bdf = [
            RequesterEntry { bdf: BDF_GPU, pd: GPU_PD, unit: 0, did: GPU_DID },
            RequesterEntry { bdf: BDF_GPU, pd: 10, unit: 0, did: 4 },
        ];
        assert_eq!(
            detach_gpu_requesters(GPU_PD, true, &shared_bdf, &[clean_unit(0)], &mut fail_if_called, |_| Some(clean_unit(0))),
            Err(DetachError::SharedRequester { bdf: BDF_GPU, other_pd: 10 })
        );

        // Shared DID across PD 53 and PD 13
        let shared_did = [
            RequesterEntry { bdf: BDF_GPU, pd: GPU_PD, unit: 0, did: GPU_DID },
            RequesterEntry { bdf: 0x0014, pd: 13, unit: 0, did: GPU_DID },
        ];
        assert_eq!(
            detach_gpu_requesters(GPU_PD, true, &shared_did, &[clean_unit(0)], &mut fail_if_called, |_| Some(clean_unit(0))),
            Err(DetachError::SharedDomainId { did: GPU_DID, other_pd: 13 })
        );

        // Disabled IOMMU unit
        let one = [RequesterEntry { bdf: BDF_GPU, pd: GPU_PD, unit: 0, did: GPU_DID }];
        let disabled = [UnitStatus { enabled: false, ..clean_unit(0) }];
        assert_eq!(
            detach_gpu_requesters(GPU_PD, true, &one, &disabled, &mut fail_if_called, |_| Some(clean_unit(0))),
            Err(DetachError::DisabledUnit { bdf: BDF_GPU, unit: 0 })
        );

        // Missing IOMMU unit
        assert_eq!(
            detach_gpu_requesters(GPU_PD, true, &one, &[clean_unit(1)], &mut fail_if_called, |_| Some(clean_unit(1))),
            Err(DetachError::MissingUnit { bdf: BDF_GPU, unit: 0 })
        );

        // Pool not preserved
        assert_eq!(
            detach_gpu_requesters(GPU_PD, false, &one, &[clean_unit(0)], &mut fail_if_called, |_| Some(clean_unit(0))),
            Err(DetachError::PoolNotPreserved)
        );

        assert!(!called, "detach_requester must not be called when preflight rejects");
    }

    #[test]
    fn quarantines_on_partial_detach_timeout_and_post_detach_fault() {
        let devices = [
            RequesterEntry { bdf: BDF_GPU, pd: GPU_PD, unit: 0, did: GPU_DID },
            RequesterEntry { bdf: BDF_HDA, pd: GPU_PD, unit: 0, did: GPU_DID },
        ];
        let units = [clean_unit(0)];

        // Second requester times out -> PartialDetachQuarantined with completed = 1
        let err = detach_gpu_requesters(
            GPU_PD,
            true,
            &devices,
            &units,
            |bdf, _, _| if bdf == BDF_GPU { DetachOutcome::Confirmed } else { DetachOutcome::TimedOut },
            |u| Some(clean_unit(u)),
        )
        .unwrap_err();
        assert_eq!(
            err,
            DetachError::PartialDetachQuarantined {
                completed: 1,
                failed_bdf: BDF_HDA,
                failed_unit: 0,
                outcome: DetachOutcome::TimedOut,
            }
        );
        assert_eq!(err.reason(), "partial_detach_quarantined");

        // Post-detach unit fault triggers UnitFaultOrOverflow
        let err_fault = detach_gpu_requesters(
            GPU_PD,
            true,
            &devices[..1],
            &units,
            |_, _, _| DetachOutcome::Confirmed,
            |u| Some(UnitStatus { faults: 1, ..clean_unit(u) }),
        )
        .unwrap_err();
        assert_eq!(
            err_fault,
            DetachError::UnitFaultOrOverflow { unit: 0, faults: 1, overflows: 0, pending_fault: false }
        );
        assert_eq!(err_fault.reason(), "iommu_unit_fault_or_overflow");
    }
}
