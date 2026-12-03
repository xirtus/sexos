// SPDX-License-Identifier: GPL-3.0-only
//! Sext V1 demand-paging policy: opcode classification, demand-zero & lazy-stack
//! region policy (with explicit guard-page denial), and per-PD fault-storm
//! budgeting. Pure `no_std`, zero heap, host-testable without x86_64 syscalls.

pub const PAGE_SIZE: u64 = 4096;

/// Live capability-backed fault notice opcode (`sex_pdx::paging::OP_FAULT_NOTICE`).
pub const OP_FAULT_NOTICE: u64 = 0x103;
/// Legacy V1 nonzero fault forward opcode documented in `STUB_SERVER_KILL_LIST_V1.md`.
/// Note: in current `sex-pdx`, `0x103` is the live kernel opcode (`0xF0` is `OP_SILKBAR_PING`
/// on SilkBar), so Sext accepts `0x103` as primary and recognizes `0xF0` only on the
/// dedicated V1 fault path.
pub const OP_FAULT_LEGACY_V1: u64 = 0xF0;

/// Classification of an incoming PDX fault opcode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultOpcode {
    /// Live kernel capability-backed fault notice (`0x103`).
    CapabilityNotice,
    /// Legacy V1 nonzero fault forward (`0xF0`).
    LegacyV1,
    /// Zero opcode (indistinguishable from empty `pdx_listen_raw` ring) or unknown.
    Rejected,
}

#[inline]
pub const fn classify_fault_opcode(opcode: u64) -> FaultOpcode {
    match opcode {
        OP_FAULT_NOTICE => FaultOpcode::CapabilityNotice,
        OP_FAULT_LEGACY_V1 => FaultOpcode::LegacyV1,
        _ => FaultOpcode::Rejected,
    }
}

/// Paging policy for a virtual address range owned by a client PD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionKind {
    /// Demand-zero anonymous memory (arena / heap).
    DemandZero,
    /// Lazy-growing downward stack with `guard_pages` unmappable guard pages
    /// at the bottom of the region (`base .. base + guard_pages * PAGE_SIZE`).
    LazyStack { guard_pages: u64 },
}

/// Configured virtual region tracked by Sext's V1 policy evaluator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionPolicy {
    pub base: u64,
    pub length: u64,
    pub writable: bool,
    pub kind: RegionKind,
}

/// Decision returned by `RegionPolicy::evaluate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyDecision {
    /// Allocate and zero a frame and map it with `(read=true, write=writable)`.
    AllocateZero { page_va: u64, writable: bool },
    /// Deny the fault (caller receives rejection / SIGSEGV).
    Deny(DenyReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DenyReason {
    OutOfRange,
    GuardPage,
    WriteToReadOnly,
    ProtectionFault,
    AlreadyMapped,
    StormBudgetExceeded,
}

impl RegionPolicy {
    /// Evaluate a ring-3 page fault `(fault_addr, error_code)` against this region.
    ///
    /// x86_64 `#PF` error code bits:
    /// - bit 0 (1): page was already present (protection violation -> deny)
    /// - bit 1 (2): write access
    /// - bit 2 (4): user-mode access (must be set for ring-3 faults)
    pub const fn evaluate(&self, fault_addr: u64, error_code: u64) -> PolicyDecision {
        // Must be a user-mode not-present fault (error_code 4 = read, 6 = write).
        if error_code & 1 != 0 {
            return PolicyDecision::Deny(DenyReason::ProtectionFault);
        }
        if error_code != 4 && error_code != 6 {
            return PolicyDecision::Deny(DenyReason::ProtectionFault);
        }
        let page_va = fault_addr & !(PAGE_SIZE - 1);
        let Some(end) = self.base.checked_add(self.length) else {
            return PolicyDecision::Deny(DenyReason::OutOfRange);
        };
        if page_va < self.base || page_va >= end {
            return PolicyDecision::Deny(DenyReason::OutOfRange);
        }
        if let RegionKind::LazyStack { guard_pages } = self.kind {
            let guard_bytes = guard_pages.saturating_mul(PAGE_SIZE);
            let guard_end = self.base.saturating_add(guard_bytes);
            if page_va < guard_end {
                return PolicyDecision::Deny(DenyReason::GuardPage);
            }
        }
        let is_write = (error_code & 2) != 0;
        if is_write && !self.writable {
            return PolicyDecision::Deny(DenyReason::WriteToReadOnly);
        }
        PolicyDecision::AllocateZero {
            page_va,
            writable: self.writable,
        }
    }
}

/// Bounded per-PD fault-storm guard preventing repeated faults on the same page
/// from exhausting pager CPU or leaking frames.
#[derive(Clone, Copy, Debug)]
pub struct FaultStormGuard {
    last_page: u64,
    consecutive_same_page: u32,
    max_consecutive: u32,
}

impl FaultStormGuard {
    pub const fn new(max_consecutive: u32) -> Self {
        Self {
            last_page: 0,
            consecutive_same_page: 0,
            max_consecutive,
        }
    }

    /// Record a fault on `page_va`. Returns `Err(DenyReason::StormBudgetExceeded)`
    /// if the same page faults more than `max_consecutive` times in a row.
    pub fn record(&mut self, page_va: u64) -> Result<(), DenyReason> {
        if page_va != 0 && page_va == self.last_page {
            self.consecutive_same_page = self.consecutive_same_page.saturating_add(1);
            if self.consecutive_same_page > self.max_consecutive {
                return Err(DenyReason::StormBudgetExceeded);
            }
        } else {
            self.last_page = page_va;
            self.consecutive_same_page = 1;
        }
        Ok(())
    }

    pub fn reset(&mut self) {
        self.last_page = 0;
        self.consecutive_same_page = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fault_opcode_classification_rejects_zero_and_accepts_live_and_v1() {
        assert_eq!(classify_fault_opcode(0), FaultOpcode::Rejected);
        assert_eq!(classify_fault_opcode(0x103), FaultOpcode::CapabilityNotice);
        assert_eq!(classify_fault_opcode(0xF0), FaultOpcode::LegacyV1);
        assert_eq!(classify_fault_opcode(0x999), FaultOpcode::Rejected);
    }

    #[test]
    fn demand_zero_region_enforces_bounds_and_write_rights() {
        let ro = RegionPolicy {
            base: 0x8000_0000,
            length: 4 * PAGE_SIZE,
            writable: false,
            kind: RegionKind::DemandZero,
        };
        assert_eq!(
            ro.evaluate(0x8000_0123, 4),
            PolicyDecision::AllocateZero {
                page_va: 0x8000_0000,
                writable: false,
            }
        );
        assert_eq!(
            ro.evaluate(0x8000_0123, 6),
            PolicyDecision::Deny(DenyReason::WriteToReadOnly)
        );
        assert_eq!(
            ro.evaluate(0x8000_0000 + 4 * PAGE_SIZE, 4),
            PolicyDecision::Deny(DenyReason::OutOfRange)
        );
        // Present-page protection fault (bit 0 set) must always deny.
        assert_eq!(
            ro.evaluate(0x8000_0000, 5),
            PolicyDecision::Deny(DenyReason::ProtectionFault)
        );
        assert_eq!(
            ro.evaluate(0x8000_0000, 7),
            PolicyDecision::Deny(DenyReason::ProtectionFault)
        );
    }

    #[test]
    fn lazy_stack_allows_stack_growth_and_denies_guard_page() {
        let stack = RegionPolicy {
            base: 0x7000_0000,
            length: 8 * PAGE_SIZE, // 1 guard page + 7 stack pages
            writable: true,
            kind: RegionKind::LazyStack { guard_pages: 1 },
        };
        // Guard page at base must deny (stack overflow).
        assert_eq!(
            stack.evaluate(0x7000_0000, 6),
            PolicyDecision::Deny(DenyReason::GuardPage)
        );
        assert_eq!(
            stack.evaluate(0x7000_0FFF, 4),
            PolicyDecision::Deny(DenyReason::GuardPage)
        );
        // First stack page above guard page resolves cleanly.
        assert_eq!(
            stack.evaluate(0x7000_1000, 6),
            PolicyDecision::AllocateZero {
                page_va: 0x7000_1000,
                writable: true,
            }
        );
        // Top stack page resolves cleanly.
        assert_eq!(
            stack.evaluate(0x7000_7FF8, 6),
            PolicyDecision::AllocateZero {
                page_va: 0x7000_7000,
                writable: true,
            }
        );
    }

    #[test]
    fn fault_storm_guard_trips_on_repeated_same_page_faults() {
        let mut guard = FaultStormGuard::new(3);
        assert_eq!(guard.record(0x8000_1000), Ok(()));
        assert_eq!(guard.record(0x8000_1000), Ok(()));
        assert_eq!(guard.record(0x8000_1000), Ok(()));
        assert_eq!(
            guard.record(0x8000_1000),
            Err(DenyReason::StormBudgetExceeded)
        );
        // Moving to a different page resets the consecutive counter.
        assert_eq!(guard.record(0x8000_2000), Ok(()));
        guard.reset();
        assert_eq!(guard.record(0x8000_1000), Ok(()));
    }
}
