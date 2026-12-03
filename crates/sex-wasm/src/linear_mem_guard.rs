// SPDX-License-Identifier: GPL-3.0-only
//! Wasm 32-bit linear-memory 4 GiB + 4 GiB guard-page bounds-check elision verifier
//! (`#![no_std]`).
//!
//! In WebAssembly `memory32`, a load or store computes its effective address in
//! infinite-precision (64-bit) unsigned arithmetic:
//!
//! ```text
//! effective_addr = (base_u32 as u64) + static_offset
//! byte_range     = [effective_addr, effective_addr + access_width)
//! ```
//!
//! Crucially, `base_u32 + static_offset` must **never** wrap modulo $2^{32}$:
//! `u32::MAX + 1` is `0x1_0000_0000` (4 GiB), not `0`.
//!
//! When the host maps `[0, live_memory_bytes)` as accessible linear memory and reserves
//! `[live_memory_bytes, reservation_bytes + guard_bytes)` as unmapped `PROT_NONE` guard
//! pages (canonically 4 GiB reservation + 4 GiB guard = 8 GiB virtual span), any
//! zero-extended `memory32` access whose worst-case exclusive end
//! `(u32::MAX as u64) + static_offset + (access_width as u64)` fits within
//! `reservation_bytes + guard_bytes` is statically proven to either succeed in-bounds
//! or fault inside the `PROT_NONE` guard region — allowing Tier-1 codegen to emit a
//! zero-branch load/store without an explicit software bounds check.

/// Standard WebAssembly linear-memory page size (64 KiB).
pub const WASM_PAGE_BYTES: u64 = 65_536;

/// 4 GiB (`2^32` bytes), the architectural maximum size of a Wasm `memory32`.
pub const FOUR_GIB: u64 = 4u64 * 1024 * 1024 * 1024;

/// 8 GiB (`2^33` bytes), the canonical 4 GiB reservation + 4 GiB guard virtual span.
pub const EIGHT_GIB: u64 = 8u64 * 1024 * 1024 * 1024;

/// Virtual-memory and sandbox policy governing linear-memory bounds-check elision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardPagePolicy {
    /// Virtual address space reserved for linear memory growth (bytes).
    /// Bytes `[live_memory_bytes, reservation_bytes)` are `PROT_NONE`.
    pub reservation_bytes: u64,
    /// Trailing `PROT_NONE` guard region immediately following the reservation (bytes).
    pub guard_bytes: u64,
    /// Maximum legal byte length of the Wasm memory (`<= 4 GiB` for `memory32`).
    pub max_memory_bytes: u64,
    /// `true` for the `memory64` proposal (64-bit dynamic index); `false` for `memory32`.
    pub is_memory64: bool,
    /// `true` if the sandbox maps `PROT_NONE` guard pages with a signal/fault trap handler.
    pub guard_pages_enabled: bool,
    /// `true` if codegen zero-extends `base_u32` to 64 bits before adding `static_offset`.
    /// Must be `true` to prevent `u32::MAX + offset` wraparound into low memory.
    pub zero_extend_index: bool,
}

impl GuardPagePolicy {
    /// Canonical 4 GiB reservation + 4 GiB `PROT_NONE` guard-page policy for `memory32`.
    #[inline]
    pub const fn standard_4gib_plus_4gib() -> Self {
        Self {
            reservation_bytes: FOUR_GIB,
            guard_bytes: FOUR_GIB,
            max_memory_bytes: FOUR_GIB,
            is_memory64: false,
            guard_pages_enabled: true,
            zero_extend_index: true,
        }
    }

    /// Custom `memory32` guard-page policy (for example 4 GiB reservation + 2 GiB guard).
    #[inline]
    pub const fn with_guard_size(
        reservation_bytes: u64,
        guard_bytes: u64,
        max_memory_bytes: u64,
    ) -> Self {
        Self {
            reservation_bytes,
            guard_bytes,
            max_memory_bytes,
            is_memory64: false,
            guard_pages_enabled: true,
            zero_extend_index: true,
        }
    }

    /// `memory64` policy (64-bit indices always require explicit software bounds checks).
    #[inline]
    pub const fn memory64(max_memory_bytes: u64) -> Self {
        Self {
            reservation_bytes: FOUR_GIB,
            guard_bytes: FOUR_GIB,
            max_memory_bytes,
            is_memory64: true,
            guard_pages_enabled: true,
            zero_extend_index: true,
        }
    }

    /// Non-guard-paged sandbox (e.g. heap `Vec<u8>` memory without `PROT_NONE` guard pages).
    #[inline]
    pub const fn non_guard_paged(max_memory_bytes: u64) -> Self {
        Self {
            reservation_bytes: max_memory_bytes,
            guard_bytes: 0,
            max_memory_bytes,
            is_memory64: false,
            guard_pages_enabled: false,
            zero_extend_index: true,
        }
    }

    /// Returns `reservation_bytes + guard_bytes`, or `None` on `u64` overflow.
    #[inline]
    pub const fn total_virtual_span(&self) -> Option<u64> {
        self.reservation_bytes.checked_add(self.guard_bytes)
    }
}

/// Why an explicit software bounds check cannot be elided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundsCheckReason {
    /// `memory64` uses 64-bit dynamic indices that can jump past any finite guard region.
    Memory64,
    /// Sandbox does not map hardware `PROT_NONE` guard pages.
    GuardPagesDisabled,
    /// Codegen does not zero-extend `base_u32` to 64 bits, risking 32-bit wraparound into low memory.
    IndexWraparoundRisk,
    /// Zero-width access performs no hardware load/store and cannot trigger a page fault.
    ZeroWidthAccess,
    /// Policy reservation is smaller than `max_memory_bytes`, `max_memory_bytes > 4 GiB`,
    /// or `reservation_bytes + guard_bytes` overflows `u64`.
    InsufficientReservation,
    /// Worst-case `u32::MAX + static_offset + access_width` exceeds `reservation_bytes + guard_bytes`
    /// (or overflows `u64`), so an OOB access could escape past the guard pages.
    OversizedStaticOffset,
}

/// Static codegen decision for a Wasm linear-memory load or store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemAccessPlan {
    /// Zero-branch hardware load/store: proven that for all `base_u32 in 0..=u32::MAX`,
    /// every out-of-bounds byte falls strictly inside `[live_memory_bytes, total_span)`.
    ElidedGuardPage {
        /// Worst-case exclusive end address `(u32::MAX as u64) + static_offset + access_width`.
        max_effective_end: u64,
        /// Unused guard margin `total_span - max_effective_end`.
        guard_headroom: u64,
    },
    /// Explicit software bounds check is required before dereferencing linear memory.
    ExplicitBoundsCheck {
        reason: BoundsCheckReason,
    },
}

impl MemAccessPlan {
    /// Returns `true` if the software bounds check may be elided.
    #[inline]
    pub const fn is_elided(self) -> bool {
        matches!(self, Self::ElidedGuardPage { .. })
    }

    /// Returns `true` if an explicit software bounds check must be emitted.
    #[inline]
    pub const fn requires_explicit_check(self) -> bool {
        matches!(self, Self::ExplicitBoundsCheck { .. })
    }
}

/// Statically classifies whether a linear-memory access with immediate `static_offset`
/// and byte width `access_width` can elide its software bounds check under `policy`.
pub const fn classify_access(
    policy: &GuardPagePolicy,
    static_offset: u64,
    access_width: u32,
) -> MemAccessPlan {
    if policy.is_memory64 {
        return MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::Memory64,
        };
    }
    if !policy.guard_pages_enabled {
        return MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::GuardPagesDisabled,
        };
    }
    if !policy.zero_extend_index {
        return MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::IndexWraparoundRisk,
        };
    }
    if access_width == 0 {
        return MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::ZeroWidthAccess,
        };
    }
    if policy.max_memory_bytes > FOUR_GIB || policy.reservation_bytes < policy.max_memory_bytes {
        return MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::InsufficientReservation,
        };
    }
    let Some(total_span) = policy.total_virtual_span() else {
        return MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::InsufficientReservation,
        };
    };

    // Exact 64-bit worst-case effective range for `base_u32 = u32::MAX`.
    let Some(max_ea) = (u32::MAX as u64).checked_add(static_offset) else {
        return MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::OversizedStaticOffset,
        };
    };
    let Some(max_end) = max_ea.checked_add(access_width as u64) else {
        return MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::OversizedStaticOffset,
        };
    };

    if max_end <= total_span {
        MemAccessPlan::ElidedGuardPage {
            max_effective_end: max_end,
            guard_headroom: total_span - max_end,
        }
    } else {
        MemAccessPlan::ExplicitBoundsCheck {
            reason: BoundsCheckReason::OversizedStaticOffset,
        }
    }
}

/// Returns the largest `static_offset` that [`classify_access`] approves for guard-page
/// elision for a given `policy` and `access_width`, or `None` if elision is impossible.
pub const fn max_elidable_static_offset(
    policy: &GuardPagePolicy,
    access_width: u32,
) -> Option<u64> {
    if policy.is_memory64
        || !policy.guard_pages_enabled
        || !policy.zero_extend_index
        || access_width == 0
        || policy.max_memory_bytes > FOUR_GIB
        || policy.reservation_bytes < policy.max_memory_bytes
    {
        return None;
    }
    let Some(total_span) = policy.total_virtual_span() else {
        return None;
    };
    let min_required = (u32::MAX as u64) + (access_width as u64);
    total_span.checked_sub(min_required)
}

/// Concrete hardware-MMU outcome for a zero-extended `memory32` access at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeAccessOutcome {
    /// `[effective_addr, end)` lies completely within `[0, live_memory_bytes)`.
    InBounds { effective_addr: u64, end: u64 },
    /// Access touches `[live_memory_bytes, total_span)` and is caught by `PROT_NONE` guard pages.
    HardwareGuardTrap { effective_addr: u64, end: u64 },
    /// Access spills past `total_span` (or overflows `u64`) — would escape without a software check!
    EscapesGuardRegion,
}

/// Evaluates the hardware outcome of a concrete zero-extended `memory32` access
/// against `policy` and `live_memory_bytes`.
pub const fn evaluate_access_in_region(
    policy: &GuardPagePolicy,
    live_memory_bytes: u64,
    base_u32: u32,
    static_offset: u64,
    access_width: u32,
) -> RuntimeAccessOutcome {
    if access_width == 0 {
        return RuntimeAccessOutcome::EscapesGuardRegion;
    }
    let Some(effective_addr) = (base_u32 as u64).checked_add(static_offset) else {
        return RuntimeAccessOutcome::EscapesGuardRegion;
    };
    let Some(end) = effective_addr.checked_add(access_width as u64) else {
        return RuntimeAccessOutcome::EscapesGuardRegion;
    };
    if end <= live_memory_bytes {
        return RuntimeAccessOutcome::InBounds {
            effective_addr,
            end,
        };
    }
    if policy.guard_pages_enabled {
        if let Some(total_span) = policy.total_virtual_span() {
            if end <= total_span {
                return RuntimeAccessOutcome::HardwareGuardTrap {
                    effective_addr,
                    end,
                };
            }
        }
    }
    RuntimeAccessOutcome::EscapesGuardRegion
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_4gib_plus_4gib_elides_normal_and_boundary_accesses() {
        let policy = GuardPagePolicy::standard_4gib_plus_4gib();
        assert_eq!(policy.total_virtual_span(), Some(EIGHT_GIB));

        // Common scalar and v128 SIMD accesses at offset 0 and small offsets.
        for width in [1u32, 2, 4, 8, 16] {
            for offset in [0u64, 4, 64, 4096, 1 << 20] {
                let plan = classify_access(&policy, offset, width);
                assert!(
                    plan.is_elided(),
                    "expected elision for offset={offset}, width={width}, got {plan:?}"
                );
            }
        }

        // Exact boundary for 16-byte v128 access under 4 GiB + 4 GiB:
        // max_offset = 8 GiB - (u32::MAX + 16) = 0xFFFF_FFF1.
        let max_v128 = max_elidable_static_offset(&policy, 16).unwrap();
        assert_eq!(max_v128, FOUR_GIB - 15);
        assert_eq!(
            classify_access(&policy, max_v128, 16),
            MemAccessPlan::ElidedGuardPage {
                max_effective_end: EIGHT_GIB,
                guard_headroom: 0,
            }
        );
        // One byte past the boundary must require an explicit bounds check.
        assert_eq!(
            classify_access(&policy, max_v128 + 1, 16),
            MemAccessPlan::ExplicitBoundsCheck {
                reason: BoundsCheckReason::OversizedStaticOffset,
            }
        );
    }

    #[test]
    fn u32_max_wraparound_safety_never_aliases_low_memory() {
        let policy = GuardPagePolicy::standard_4gib_plus_4gib();

        // With 32-bit wrapping arithmetic, `u32::MAX.wrapping_add(16)` would wrap to `15`
        // (inside live memory!). Verify that:
        // 1. Disabling zero-extension immediately forces an explicit bounds check.
        let mut unsafe_wrap_policy = policy;
        unsafe_wrap_policy.zero_extend_index = false;
        assert_eq!(
            classify_access(&unsafe_wrap_policy, 16, 4),
            MemAccessPlan::ExplicitBoundsCheck {
                reason: BoundsCheckReason::IndexWraparoundRisk,
            }
        );

        // 2. With zero-extension enabled, `u32::MAX + 16` resolves to `0x1_0000_000F`
        //    (4 GiB + 15), which traps cleanly in the hardware guard region even when
        //    live memory is 64 KiB or full 4 GiB.
        for live_mem in [WASM_PAGE_BYTES, 16 << 20, FOUR_GIB] {
            let outcome = evaluate_access_in_region(&policy, live_mem, u32::MAX, 16, 4);
            assert_eq!(
                outcome,
                RuntimeAccessOutcome::HardwareGuardTrap {
                    effective_addr: FOUR_GIB + 15,
                    end: FOUR_GIB + 19,
                }
            );
        }

        // 3. `static_offset = u32::MAX` with width 2 hits exact 8 GiB ceiling -> elided.
        //    `static_offset = u32::MAX` with width 4 hits 8 GiB + 2 -> explicit check required!
        assert_eq!(
            classify_access(&policy, u32::MAX as u64, 2),
            MemAccessPlan::ElidedGuardPage {
                max_effective_end: EIGHT_GIB,
                guard_headroom: 0,
            }
        );
        assert_eq!(
            classify_access(&policy, u32::MAX as u64, 4),
            MemAccessPlan::ExplicitBoundsCheck {
                reason: BoundsCheckReason::OversizedStaticOffset,
            }
        );
        // Confirm at runtime that `base = u32::MAX, offset = u32::MAX, width = 4` would
        // indeed escape the 8 GiB guard region without the explicit check!
        assert_eq!(
            evaluate_access_in_region(&policy, WASM_PAGE_BYTES, u32::MAX, u32::MAX as u64, 4),
            RuntimeAccessOutcome::EscapesGuardRegion
        );
    }

    #[test]
    fn memory64_and_non_guard_paged_always_require_explicit_check() {
        let m64 = GuardPagePolicy::memory64(FOUR_GIB * 16);
        assert_eq!(
            classify_access(&m64, 0, 4),
            MemAccessPlan::ExplicitBoundsCheck {
                reason: BoundsCheckReason::Memory64,
            }
        );
        assert_eq!(max_elidable_static_offset(&m64, 4), None);

        let no_guard = GuardPagePolicy::non_guard_paged(16 << 20);
        assert_eq!(
            classify_access(&no_guard, 0, 4),
            MemAccessPlan::ExplicitBoundsCheck {
                reason: BoundsCheckReason::GuardPagesDisabled,
            }
        );
        assert_eq!(max_elidable_static_offset(&no_guard, 4), None);
    }

    #[test]
    fn reduced_guard_region_and_edge_cases() {
        // 4 GiB reservation + 2 GiB guard = 6 GiB total span.
        let two_gib = 2u64 * 1024 * 1024 * 1024;
        let policy_2g = GuardPagePolicy::with_guard_size(FOUR_GIB, two_gib, FOUR_GIB);

        // Max elidable offset for 8-byte load = 6 GiB - (u32::MAX + 8) = 2 GiB - 7.
        let max_off = max_elidable_static_offset(&policy_2g, 8).unwrap();
        assert_eq!(max_off, two_gib - 7);
        assert!(classify_access(&policy_2g, max_off, 8).is_elided());
        assert_eq!(
            classify_access(&policy_2g, max_off + 1, 8),
            MemAccessPlan::ExplicitBoundsCheck {
                reason: BoundsCheckReason::OversizedStaticOffset,
            }
        );

        // Zero-width access cannot trigger a hardware page fault.
        assert_eq!(
            classify_access(&policy_2g, 0, 0),
            MemAccessPlan::ExplicitBoundsCheck {
                reason: BoundsCheckReason::ZeroWidthAccess,
            }
        );

        // u64 overflow in static_offset must never panic or wrap.
        assert_eq!(
            classify_access(&policy_2g, u64::MAX, 4),
            MemAccessPlan::ExplicitBoundsCheck {
                reason: BoundsCheckReason::OversizedStaticOffset,
            }
        );

        // Insufficient reservation (reservation < max_memory_bytes) must refuse elision.
        let bad_res = GuardPagePolicy::with_guard_size(16 << 20, FOUR_GIB, 32 << 20);
        assert_eq!(
            classify_access(&bad_res, 0, 4),
            MemAccessPlan::ExplicitBoundsCheck {
                reason: BoundsCheckReason::InsufficientReservation,
            }
        );
    }

    #[test]
    fn elided_plan_soundness_invariant_across_boundary_bases() {
        let policy = GuardPagePolicy::standard_4gib_plus_4gib();
        let live_mem = 4 * WASM_PAGE_BYTES; // 256 KiB live linear memory
        let sample_bases = [
            0u32,
            1,
            (live_mem as u32) - 16,
            (live_mem as u32) - 1,
            live_mem as u32,
            0x7FFF_FFFF,
            0x8000_0000,
            u32::MAX - 16,
            u32::MAX - 1,
            u32::MAX,
        ];

        for width in [1u32, 2, 4, 8, 16] {
            let max_off = max_elidable_static_offset(&policy, width).unwrap();
            for offset in [0u64, 1, 64, max_off / 2, max_off - 1, max_off] {
                assert!(classify_access(&policy, offset, width).is_elided());
                for base in sample_bases {
                    let outcome =
                        evaluate_access_in_region(&policy, live_mem, base, offset, width);
                    assert_ne!(
                        outcome,
                        RuntimeAccessOutcome::EscapesGuardRegion,
                        "soundness violation: base={base:#x} offset={offset:#x} width={width}"
                    );
                }
            }
        }
    }
}
