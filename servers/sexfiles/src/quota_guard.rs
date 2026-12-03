// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust `#![no_std]` per-principal / per-app storage quota and
//! write-amplification guard for `sexfiles`.
//!
//! Design properties:
//! - Enforces soft-warning (`soft_bytes`), hard-ceiling (`hard_bytes`), and
//!   inode-count (`max_inodes`) quotas per principal, plus an optional global
//!   storage pool hard cap across all principals.
//! - Uses atomic two-phase accounting (`reserve` -> `commit` or `rollback`,
//!   plus `release` on delete/punch-hole) so concurrent or aborted writes can
//!   never leak quota or exceed hard disk ceilings.
//! - Protects NVMe endurance via a deterministic integer-only token-bucket
//!   write-rate limiter (`max_iops_burst`, millisecond-granularity refill)
//!   and tracks logical vs. physical bytes written for write-amplification
//!   telemetry.

extern crate alloc;

use alloc::collections::BTreeMap;

/// Identifier for a user principal or sandboxed application.
pub type PrincipalId = u64;
/// Monotonic identifier for an active in-flight write reservation.
pub type ReservationId = u64;

const MILLI_SCALE: u64 = 1_000;

/// Storage and IOPS quota limits assigned to a principal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuotaLimits {
    /// Soft byte threshold; crossing this (while staying `<= hard_bytes`)
    /// returns [`QuotaDecision::AllowWithSoftWarn`].
    pub soft_bytes: u64,
    /// Hard byte ceiling; writes exceeding this return
    /// [`QuotaDecision::DenyQuotaExceeded`].
    pub hard_bytes: u64,
    /// Maximum inode count (committed + reserved) allowed for the principal.
    pub max_inodes: u64,
    /// Maximum write IOPS burst capacity of the token bucket.
    pub max_iops_burst: u32,
}

impl QuotaLimits {
    /// Validates that `soft_bytes <= hard_bytes`.
    #[inline]
    pub const fn validate(&self) -> Result<(), QuotaError> {
        if self.soft_bytes > self.hard_bytes {
            return Err(QuotaError::InvalidLimits);
        }
        Ok(())
    }
}

/// Admission decision returned by [`QuotaGuard`] write checks and reservations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaDecision {
    /// Write is within soft and hard quotas and rate limits.
    Allow,
    /// Write is permitted (`<= hard_bytes`) but crosses `soft_bytes`.
    AllowWithSoftWarn,
    /// Write would exceed `hard_bytes`, `max_inodes`, or the global pool cap.
    DenyQuotaExceeded,
    /// Write exceeded the principal's token-bucket IOPS burst/rate limit.
    DenyRateLimited,
}

impl QuotaDecision {
    /// Returns `true` if the write was admitted (`Allow` or `AllowWithSoftWarn`).
    #[inline]
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allow | Self::AllowWithSoftWarn)
    }
}

/// Errors returned by [`QuotaGuard`] management and accounting operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaError {
    PrincipalNotFound(PrincipalId),
    InvalidLimits,
    ReservationNotFound(ReservationId),
    CommitExceedsReservation {
        reserved_bytes: u64,
        actual_bytes: u64,
        reserved_inodes: u64,
        actual_inodes: u64,
    },
    AccountingUnderflow,
}

/// Handle representing an atomic in-flight storage reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteReservation {
    pub id: ReservationId,
    pub principal: PrincipalId,
    pub bytes: u64,
    pub inodes: u64,
    pub decision: QuotaDecision,
}

/// Result of attempting to reserve quota for a write operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReserveOutcome {
    pub decision: QuotaDecision,
    pub reservation: Option<WriteReservation>,
}

/// Live storage accounting and write-amplification telemetry for a principal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrincipalUsage {
    pub committed_bytes: u64,
    pub reserved_bytes: u64,
    pub committed_inodes: u64,
    pub reserved_inodes: u64,
    pub total_write_ops: u64,
    pub logical_bytes_written: u64,
    pub physical_bytes_written: u64,
    pub soft_warn_count: u64,
    pub quota_denied_count: u64,
    pub rate_denied_count: u64,
    pub active_reservations: usize,
}

impl PrincipalUsage {
    /// Total bytes currently accounted against quota (`committed + reserved`).
    #[inline]
    pub const fn effective_bytes(&self) -> u64 {
        self.committed_bytes.saturating_add(self.reserved_bytes)
    }

    /// Total inodes currently accounted against quota (`committed + reserved`).
    #[inline]
    pub const fn effective_inodes(&self) -> u64 {
        self.committed_inodes.saturating_add(self.reserved_inodes)
    }

    /// Fixed-point write amplification factor scaled by 100
    /// (e.g., `100` = 1.00x, `250` = 2.50x). Returns `0` if no logical bytes
    /// have been written.
    #[inline]
    pub const fn write_amplification_x100(&self) -> u64 {
        if self.logical_bytes_written == 0 {
            return 0;
        }
        let scaled = (self.physical_bytes_written as u128).saturating_mul(100);
        (scaled / (self.logical_bytes_written as u128)) as u64
    }
}

#[derive(Clone, Copy, Debug)]
struct TokenBucket {
    capacity_milli: u64,
    tokens_milli: u64,
    refill_iops_per_sec: u32,
    last_refill_ms: u64,
}

impl TokenBucket {
    fn new(max_iops_burst: u32, refill_iops_per_sec: u32, now_ms: u64) -> Self {
        let capacity_milli = (max_iops_burst as u64).saturating_mul(MILLI_SCALE);
        Self {
            capacity_milli,
            tokens_milli: capacity_milli,
            refill_iops_per_sec,
            last_refill_ms: now_ms,
        }
    }

    fn refill(&mut self, now_ms: u64) {
        if now_ms <= self.last_refill_ms {
            return;
        }
        let elapsed_ms = now_ms - self.last_refill_ms;
        // (iops / 1000 ms) * elapsed_ms * 1000 milli-tokens = iops * elapsed_ms.
        let added_milli = elapsed_ms.saturating_mul(self.refill_iops_per_sec as u64);
        self.tokens_milli = self
            .tokens_milli
            .saturating_add(added_milli)
            .min(self.capacity_milli);
        self.last_refill_ms = now_ms;
    }

    fn try_consume(&mut self, iops_cost: u32, now_ms: u64) -> bool {
        self.refill(now_ms);
        let cost_milli = (iops_cost as u64).saturating_mul(MILLI_SCALE);
        if self.tokens_milli < cost_milli {
            return false;
        }
        self.tokens_milli -= cost_milli;
        true
    }

    fn peek_available_tokens(&self, now_ms: u64) -> u64 {
        let mut copy = *self;
        copy.refill(now_ms);
        copy.tokens_milli / MILLI_SCALE
    }
}

#[derive(Clone, Debug)]
struct PrincipalState {
    limits: QuotaLimits,
    usage: PrincipalUsage,
    bucket: TokenBucket,
}

#[derive(Clone, Copy, Debug)]
struct PendingReservation {
    principal: PrincipalId,
    bytes: u64,
    inodes: u64,
}

/// Per-principal / per-app storage quota & write-amplification guard.
#[derive(Clone, Debug)]
pub struct QuotaGuard {
    principals: BTreeMap<PrincipalId, PrincipalState>,
    reservations: BTreeMap<ReservationId, PendingReservation>,
    next_reservation_id: ReservationId,
    global_hard_bytes: Option<u64>,
    global_committed_bytes: u64,
    global_reserved_bytes: u64,
}

impl Default for QuotaGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl QuotaGuard {
    /// Creates an empty [`QuotaGuard`] with no global pool cap.
    pub fn new() -> Self {
        Self {
            principals: BTreeMap::new(),
            reservations: BTreeMap::new(),
            next_reservation_id: 1,
            global_hard_bytes: None,
            global_committed_bytes: 0,
            global_reserved_bytes: 0,
        }
    }

    /// Creates a [`QuotaGuard`] with a global pool hard byte ceiling shared
    /// across all principals.
    pub fn with_global_hard_bytes(global_hard_bytes: u64) -> Self {
        let mut guard = Self::new();
        guard.global_hard_bytes = Some(global_hard_bytes);
        guard
    }

    /// Registers a principal with `limits` and a default sustained refill rate
    /// equal to `limits.max_iops_burst` IOPS/sec.
    pub fn register_principal(
        &mut self,
        principal: PrincipalId,
        limits: QuotaLimits,
        now_ms: u64,
    ) -> Result<(), QuotaError> {
        self.register_principal_with_rate(principal, limits, limits.max_iops_burst, now_ms)
    }

    /// Registers a principal with explicit sustained `refill_iops_per_sec`.
    pub fn register_principal_with_rate(
        &mut self,
        principal: PrincipalId,
        limits: QuotaLimits,
        refill_iops_per_sec: u32,
        now_ms: u64,
    ) -> Result<(), QuotaError> {
        limits.validate()?;
        let state = PrincipalState {
            limits,
            usage: PrincipalUsage::default(),
            bucket: TokenBucket::new(limits.max_iops_burst, refill_iops_per_sec, now_ms),
        };
        self.principals.insert(principal, state);
        Ok(())
    }

    /// Updates quota limits for an existing principal without resetting its
    /// committed/reserved usage.
    pub fn update_limits(
        &mut self,
        principal: PrincipalId,
        limits: QuotaLimits,
        refill_iops_per_sec: u32,
        now_ms: u64,
    ) -> Result<(), QuotaError> {
        limits.validate()?;
        let state = self
            .principals
            .get_mut(&principal)
            .ok_or(QuotaError::PrincipalNotFound(principal))?;
        state.bucket.refill(now_ms);
        state.limits = limits;
        let new_cap = (limits.max_iops_burst as u64).saturating_mul(MILLI_SCALE);
        state.bucket.capacity_milli = new_cap;
        state.bucket.tokens_milli = state.bucket.tokens_milli.min(new_cap);
        state.bucket.refill_iops_per_sec = refill_iops_per_sec;
        Ok(())
    }

    /// Returns the configured limits for `principal`.
    pub fn limits(&self, principal: PrincipalId) -> Option<QuotaLimits> {
        self.principals.get(&principal).map(|s| s.limits)
    }

    /// Returns a snapshot of `principal`'s usage and telemetry counters.
    pub fn usage(&self, principal: PrincipalId) -> Option<PrincipalUsage> {
        self.principals.get(&principal).map(|s| s.usage)
    }

    /// Returns available whole IOPS burst tokens for `principal` at `now_ms`.
    pub fn available_iops_tokens(&self, principal: PrincipalId, now_ms: u64) -> Option<u64> {
        self.principals
            .get(&principal)
            .map(|s| s.bucket.peek_available_tokens(now_ms))
    }

    /// Returns aggregate `(committed_bytes, reserved_bytes)` across all principals.
    pub const fn global_bytes(&self) -> (u64, u64) {
        (self.global_committed_bytes, self.global_reserved_bytes)
    }

    /// Atomically checks quota + rate limit and reserves `bytes` and `inodes`
    /// for a write of cost `1` IOPS at timestamp `now_ms`.
    pub fn reserve(
        &mut self,
        principal: PrincipalId,
        bytes: u64,
        inodes: u64,
        now_ms: u64,
    ) -> Result<ReserveOutcome, QuotaError> {
        self.reserve_with_iops(principal, bytes, inodes, 1, now_ms)
    }

    /// Atomically checks quota + rate limit and reserves `bytes` and `inodes`
    /// with an explicit `iops_cost` at timestamp `now_ms`.
    pub fn reserve_with_iops(
        &mut self,
        principal: PrincipalId,
        bytes: u64,
        inodes: u64,
        iops_cost: u32,
        now_ms: u64,
    ) -> Result<ReserveOutcome, QuotaError> {
        let global_effective = self
            .global_committed_bytes
            .checked_add(self.global_reserved_bytes);
        let global_cap = self.global_hard_bytes;

        let state = self
            .principals
            .get_mut(&principal)
            .ok_or(QuotaError::PrincipalNotFound(principal))?;

        // 1. Check hard byte & inode limits (principal + global pool).
        let new_bytes = state.usage.effective_bytes().checked_add(bytes);
        let new_inodes = state.usage.effective_inodes().checked_add(inodes);
        let principal_exceeded = match (new_bytes, new_inodes) {
            (Some(b), Some(i)) => b > state.limits.hard_bytes || i > state.limits.max_inodes,
            _ => true,
        };
        let global_exceeded = match (global_cap, global_effective.and_then(|g| g.checked_add(bytes)))
        {
            (Some(cap), Some(next_g)) => next_g > cap,
            (Some(_), None) => true,
            (None, _) => false,
        };

        if principal_exceeded || global_exceeded {
            state.usage.quota_denied_count = state.usage.quota_denied_count.saturating_add(1);
            return Ok(ReserveOutcome {
                decision: QuotaDecision::DenyQuotaExceeded,
                reservation: None,
            });
        }

        // 2. Check and consume token-bucket IOPS budget.
        if !state.bucket.try_consume(iops_cost, now_ms) {
            state.usage.rate_denied_count = state.usage.rate_denied_count.saturating_add(1);
            return Ok(ReserveOutcome {
                decision: QuotaDecision::DenyRateLimited,
                reservation: None,
            });
        }

        // 3. Commit atomic reservation.
        let effective_after = new_bytes.unwrap();
        let decision = if effective_after > state.limits.soft_bytes {
            state.usage.soft_warn_count = state.usage.soft_warn_count.saturating_add(1);
            QuotaDecision::AllowWithSoftWarn
        } else {
            QuotaDecision::Allow
        };

        state.usage.reserved_bytes += bytes;
        state.usage.reserved_inodes += inodes;
        state.usage.total_write_ops = state.usage.total_write_ops.saturating_add(1);
        state.usage.active_reservations += 1;
        self.global_reserved_bytes += bytes;

        let id = self.next_reservation_id;
        self.next_reservation_id = self.next_reservation_id.wrapping_add(1).max(1);
        self.reservations.insert(
            id,
            PendingReservation {
                principal,
                bytes,
                inodes,
            },
        );

        Ok(ReserveOutcome {
            decision,
            reservation: Some(WriteReservation {
                id,
                principal,
                bytes,
                inodes,
                decision,
            }),
        })
    }

    /// Commits an active reservation with actual logical and physical byte
    /// counts written. Any unused reserved bytes/inodes are refunded atomically.
    pub fn commit(
        &mut self,
        reservation_id: ReservationId,
        actual_logical_bytes: u64,
        actual_physical_bytes: u64,
        actual_inodes: u64,
    ) -> Result<(), QuotaError> {
        let pending = *self
            .reservations
            .get(&reservation_id)
            .ok_or(QuotaError::ReservationNotFound(reservation_id))?;

        if actual_physical_bytes > pending.bytes || actual_inodes > pending.inodes {
            return Err(QuotaError::CommitExceedsReservation {
                reserved_bytes: pending.bytes,
                actual_bytes: actual_physical_bytes,
                reserved_inodes: pending.inodes,
                actual_inodes,
            });
        }

        self.reservations.remove(&reservation_id);
        let state = self
            .principals
            .get_mut(&pending.principal)
            .ok_or(QuotaError::PrincipalNotFound(pending.principal))?;

        state.usage.reserved_bytes -= pending.bytes;
        state.usage.reserved_inodes -= pending.inodes;
        state.usage.committed_bytes += actual_physical_bytes;
        state.usage.committed_inodes += actual_inodes;
        state.usage.logical_bytes_written = state
            .usage
            .logical_bytes_written
            .saturating_add(actual_logical_bytes);
        state.usage.physical_bytes_written = state
            .usage
            .physical_bytes_written
            .saturating_add(actual_physical_bytes);
        state.usage.active_reservations -= 1;

        self.global_reserved_bytes -= pending.bytes;
        self.global_committed_bytes += actual_physical_bytes;
        Ok(())
    }

    /// Commits an active reservation for its exact reserved byte and inode
    /// counts (`logical == physical == reserved`).
    pub fn commit_full(&mut self, reservation_id: ReservationId) -> Result<(), QuotaError> {
        let pending = *self
            .reservations
            .get(&reservation_id)
            .ok_or(QuotaError::ReservationNotFound(reservation_id))?;
        self.commit(reservation_id, pending.bytes, pending.bytes, pending.inodes)
    }

    /// Atomically rolls back an active reservation (e.g., on aborted I/O),
    /// returning all reserved bytes and inodes to the principal's budget.
    pub fn rollback(&mut self, reservation_id: ReservationId) -> Result<(), QuotaError> {
        let pending = self
            .reservations
            .remove(&reservation_id)
            .ok_or(QuotaError::ReservationNotFound(reservation_id))?;
        let state = self
            .principals
            .get_mut(&pending.principal)
            .ok_or(QuotaError::PrincipalNotFound(pending.principal))?;

        state.usage.reserved_bytes -= pending.bytes;
        state.usage.reserved_inodes -= pending.inodes;
        state.usage.active_reservations -= 1;
        self.global_reserved_bytes -= pending.bytes;
        Ok(())
    }

    /// Releases previously committed bytes and inodes (e.g., after file unlink,
    /// truncation, or hole punching).
    pub fn release(
        &mut self,
        principal: PrincipalId,
        bytes: u64,
        inodes: u64,
    ) -> Result<(), QuotaError> {
        let state = self
            .principals
            .get_mut(&principal)
            .ok_or(QuotaError::PrincipalNotFound(principal))?;

        if bytes > state.usage.committed_bytes || inodes > state.usage.committed_inodes {
            return Err(QuotaError::AccountingUnderflow);
        }

        state.usage.committed_bytes -= bytes;
        state.usage.committed_inodes -= inodes;
        self.global_committed_bytes -= bytes;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standard_limits() -> QuotaLimits {
        QuotaLimits {
            soft_bytes: 8_192,
            hard_bytes: 16_384,
            max_inodes: 4,
            max_iops_burst: 5,
        }
    }

    #[test]
    fn soft_warn_vs_hard_deny_quota_enforcement() {
        let mut guard = QuotaGuard::new();
        guard
            .register_principal(1, standard_limits(), 0)
            .unwrap();

        // 8192 bytes: at soft_bytes -> Allow.
        let r1 = guard.reserve(1, 8_192, 1, 0).unwrap();
        assert_eq!(r1.decision, QuotaDecision::Allow);
        let res1 = r1.reservation.unwrap();
        guard.commit_full(res1.id).unwrap();

        // +4096 bytes -> 12288 (> soft_bytes, <= hard_bytes) -> AllowWithSoftWarn.
        let r2 = guard.reserve(1, 4_096, 1, 0).unwrap();
        assert_eq!(r2.decision, QuotaDecision::AllowWithSoftWarn);
        let res2 = r2.reservation.unwrap();
        guard.commit_full(res2.id).unwrap();

        // +8192 bytes -> 20480 (> hard_bytes) -> DenyQuotaExceeded.
        let r3 = guard.reserve(1, 8_192, 1, 0).unwrap();
        assert_eq!(r3.decision, QuotaDecision::DenyQuotaExceeded);
        assert!(r3.reservation.is_none());

        // +4096 bytes -> exactly 16384 (== hard_bytes) -> AllowWithSoftWarn.
        let r4 = guard.reserve(1, 4_096, 1, 0).unwrap();
        assert_eq!(r4.decision, QuotaDecision::AllowWithSoftWarn);
        guard.commit_full(r4.reservation.unwrap().id).unwrap();

        // Any further byte is denied.
        let r5 = guard.reserve(1, 1, 0, 0).unwrap();
        assert_eq!(r5.decision, QuotaDecision::DenyQuotaExceeded);

        let u = guard.usage(1).unwrap();
        assert_eq!(u.committed_bytes, 16_384);
        assert_eq!(u.reserved_bytes, 0);
        assert_eq!(u.soft_warn_count, 2);
        assert_eq!(u.quota_denied_count, 2);
    }

    #[test]
    fn inode_ceiling_enforced_independently_of_bytes() {
        let mut guard = QuotaGuard::new();
        guard
            .register_principal(7, standard_limits(), 0)
            .unwrap();

        for _ in 0..4 {
            let out = guard.reserve(7, 64, 1, 0).unwrap();
            assert_eq!(out.decision, QuotaDecision::Allow);
            guard.commit_full(out.reservation.unwrap().id).unwrap();
        }

        // 5th inode exceeds max_inodes (4) even though bytes are tiny.
        let denied = guard.reserve(7, 64, 1, 0).unwrap();
        assert_eq!(denied.decision, QuotaDecision::DenyQuotaExceeded);
        assert!(denied.reservation.is_none());

        // Releasing 1 inode allows creating another.
        guard.release(7, 64, 1).unwrap();
        let allowed = guard.reserve(7, 64, 1, 1_000).unwrap();
        assert_eq!(allowed.decision, QuotaDecision::Allow);
    }

    #[test]
    fn atomic_reserve_commit_partial_refund_and_rollback() {
        let mut guard = QuotaGuard::new();
        guard
            .register_principal(2, standard_limits(), 0)
            .unwrap();

        // Reserve 12 KiB (soft warn), then roll back on simulated I/O error.
        let r1 = guard.reserve(2, 12_288, 2, 0).unwrap();
        assert_eq!(r1.decision, QuotaDecision::AllowWithSoftWarn);
        let id1 = r1.reservation.unwrap().id;
        assert_eq!(guard.usage(2).unwrap().reserved_bytes, 12_288);
        assert_eq!(guard.usage(2).unwrap().active_reservations, 1);

        // Concurrent second reserve of 8 KiB must be denied while 12 KiB is reserved.
        let blocked = guard.reserve(2, 8_192, 0, 0).unwrap();
        assert_eq!(blocked.decision, QuotaDecision::DenyQuotaExceeded);

        // Rollback frees the 12 KiB reservation atomically.
        guard.rollback(id1).unwrap();
        let after_rb = guard.usage(2).unwrap();
        assert_eq!(after_rb.reserved_bytes, 0);
        assert_eq!(after_rb.committed_bytes, 0);
        assert_eq!(after_rb.active_reservations, 0);
        assert_eq!(guard.global_bytes(), (0, 0));

        // Double rollback fails cleanly.
        assert_eq!(guard.rollback(id1), Err(QuotaError::ReservationNotFound(id1)));

        // Reserve 8 KiB, commit 2 KiB logical / 4 KiB physical (2.00x write amp), refunding 4 KiB.
        let r2 = guard.reserve(2, 8_192, 1, 1_000).unwrap();
        let id2 = r2.reservation.unwrap().id;
        guard.commit(id2, 2_048, 4_096, 1).unwrap();

        let u = guard.usage(2).unwrap();
        assert_eq!(u.committed_bytes, 4_096);
        assert_eq!(u.reserved_bytes, 0);
        assert_eq!(u.logical_bytes_written, 2_048);
        assert_eq!(u.physical_bytes_written, 4_096);
        assert_eq!(u.write_amplification_x100(), 200);
    }

    #[test]
    fn commit_exceeding_reservation_is_rejected_without_corrupting_state() {
        let mut guard = QuotaGuard::new();
        guard
            .register_principal(3, standard_limits(), 0)
            .unwrap();

        let r = guard.reserve(3, 1_024, 1, 0).unwrap();
        let id = r.reservation.unwrap().id;

        let err = guard.commit(id, 2_048, 2_048, 1);
        assert_eq!(
            err,
            Err(QuotaError::CommitExceedsReservation {
                reserved_bytes: 1_024,
                actual_bytes: 2_048,
                reserved_inodes: 1,
                actual_inodes: 1,
            })
        );
        // Reservation remains intact and can still be rolled back.
        assert_eq!(guard.usage(3).unwrap().reserved_bytes, 1_024);
        guard.rollback(id).unwrap();
        assert_eq!(guard.usage(3).unwrap().reserved_bytes, 0);
    }

    #[test]
    fn token_bucket_burst_rate_limiting_and_refill() {
        let mut guard = QuotaGuard::new();
        let limits = QuotaLimits {
            soft_bytes: 1_000_000,
            hard_bytes: 2_000_000,
            max_inodes: 1_000,
            max_iops_burst: 3,
        };
        // Burst = 3, sustained refill = 2 IOPS/sec (1 token every 500 ms).
        guard
            .register_principal_with_rate(9, limits, 2, 10_000)
            .unwrap();

        // Consume all 3 burst tokens at t = 10_000 ms.
        for _ in 0..3 {
            let out = guard.reserve(9, 128, 0, 10_000).unwrap();
            assert_eq!(out.decision, QuotaDecision::Allow);
            guard.commit_full(out.reservation.unwrap().id).unwrap();
        }

        // 4th write at same timestamp is rate-limited.
        let denied = guard.reserve(9, 128, 0, 10_000).unwrap();
        assert_eq!(denied.decision, QuotaDecision::DenyRateLimited);
        assert!(denied.reservation.is_none());

        // At t = 10_400 ms (0.8 tokens refilled), still rate-limited.
        let still_denied = guard.reserve(9, 128, 0, 10_400).unwrap();
        assert_eq!(still_denied.decision, QuotaDecision::DenyRateLimited);

        // At t = 10_500 ms (1.0 token refilled), 1 write succeeds and next is denied.
        let ok = guard.reserve(9, 128, 0, 10_500).unwrap();
        assert_eq!(ok.decision, QuotaDecision::Allow);
        guard.commit_full(ok.reservation.unwrap().id).unwrap();

        let denied2 = guard.reserve(9, 128, 0, 10_500).unwrap();
        assert_eq!(denied2.decision, QuotaDecision::DenyRateLimited);

        // After a long idle period (10 seconds), bucket refills up to burst cap (3), never above.
        assert_eq!(guard.available_iops_tokens(9, 20_500), Some(3));
        assert_eq!(guard.usage(9).unwrap().rate_denied_count, 3);
    }

    #[test]
    fn global_pool_cap_prevents_multi_principal_exhaustion() {
        let mut guard = QuotaGuard::with_global_hard_bytes(10_000);
        let lim = QuotaLimits {
            soft_bytes: 6_000,
            hard_bytes: 8_000,
            max_inodes: 100,
            max_iops_burst: 10,
        };
        guard.register_principal(10, lim, 0).unwrap();
        guard.register_principal(20, lim, 0).unwrap();

        // Principal 10 commits 6,000 bytes.
        let r1 = guard.reserve(10, 6_000, 1, 0).unwrap();
        assert_eq!(r1.decision, QuotaDecision::Allow);
        guard.commit_full(r1.reservation.unwrap().id).unwrap();

        // Principal 20 asks for 5,000 bytes (within its own 8,000 limit, but 6k+5k > 10k global cap).
        let r2 = guard.reserve(20, 5_000, 1, 0).unwrap();
        assert_eq!(r2.decision, QuotaDecision::DenyQuotaExceeded);

        // Principal 20 asks for 4,000 bytes (exact global cap 10,000) -> allowed.
        let r3 = guard.reserve(20, 4_000, 1, 0).unwrap();
        assert_eq!(r3.decision, QuotaDecision::Allow);
        guard.commit_full(r3.reservation.unwrap().id).unwrap();
        assert_eq!(guard.global_bytes(), (10_000, 0));
    }

    #[test]
    fn invalid_limits_and_release_underflow_are_rejected() {
        let mut guard = QuotaGuard::new();
        let bad = QuotaLimits {
            soft_bytes: 10_000,
            hard_bytes: 5_000,
            max_inodes: 10,
            max_iops_burst: 5,
        };
        assert_eq!(
            guard.register_principal(1, bad, 0),
            Err(QuotaError::InvalidLimits)
        );

        guard.register_principal(1, standard_limits(), 0).unwrap();
        assert_eq!(
            guard.release(1, 1, 0),
            Err(QuotaError::AccountingUnderflow)
        );
    }
}
