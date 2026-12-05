// SPDX-License-Identifier: GPL-3.0-only
//! Collar grant rate-limiting, time-of-day policy windows, and session-lock
//! revocation state (`#![no_std]` + `alloc`).
//!
//! `GrantGuard` protects Collar against grant-flooding abuse, enforces optional
//! time-of-day policy windows (`TimeWindow { start_min, end_min }`), and tracks
//! screen-lock state so `CollarService::on_session_lock(now)` immediately
//! revokes all active elevated grants and blocks new grants while locked.

use alloc::vec::Vec;

use crate::protocol::DenyReason;

/// Total minutes in a 24-hour day (`00:00` through `23:59`).
pub const MINUTES_PER_DAY: u16 = 1_440;

/// Total seconds in a 24-hour day.
pub const SECS_PER_DAY: u64 = 86_400;

/// Default sliding-window duration for per-PD rate limiting (60 seconds).
pub const DEFAULT_RATE_WINDOW_SECS: u64 = 60;

/// Default maximum number of grants any single PD may mint per sliding window.
pub const DEFAULT_MAX_GRANTS_PER_WINDOW: usize = 16;

/// Upper bound on distinct PDs retained in the rate-limit table.
pub const MAX_TRACKED_PDS: usize = 64;

/// Time-of-day policy window expressed in minutes since midnight (`0..1440`).
///
/// Half-open interval `[start_min, end_min)`:
/// - Daytime window (`start_min < end_min`): active when
///   `start_min <= minute < end_min` (e.g. `09:00..17:00` -> `540..1020`).
/// - Overnight wrap-around window (`start_min > end_min`): active when
///   `minute >= start_min || minute < end_min` (e.g. `22:00..06:00` -> `1320..360`).
/// - Equal bounds (`start_min == end_min`, both `< 1440`): open all 24 hours.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimeWindow {
    pub start_min: u16,
    pub end_min: u16,
}

impl TimeWindow {
    /// Construct a validated time-of-day window (`0..1440` for both bounds).
    pub const fn new(start_min: u16, end_min: u16) -> Option<Self> {
        if start_min >= MINUTES_PER_DAY || end_min >= MINUTES_PER_DAY {
            return None;
        }
        Some(Self { start_min, end_min })
    }

    /// Construct a time-of-day window from `(start_hour, start_min)` to `(end_hour, end_min)`.
    pub const fn from_hm(start_hour: u8, start_min: u8, end_hour: u8, end_min: u8) -> Option<Self> {
        if start_hour >= 24 || end_hour >= 24 || start_min >= 60 || end_min >= 60 {
            return None;
        }
        Self::new(
            (start_hour as u16) * 60 + (start_min as u16),
            (end_hour as u16) * 60 + (end_min as u16),
        )
    }

    /// Returns `true` if `minute_of_day` (`0..1440`) falls inside this window.
    /// Fails closed if either bound is out of range.
    pub const fn contains_minute(&self, minute_of_day: u16) -> bool {
        if self.start_min >= MINUTES_PER_DAY
            || self.end_min >= MINUTES_PER_DAY
            || minute_of_day >= MINUTES_PER_DAY
        {
            return false;
        }
        if self.start_min == self.end_min {
            return true;
        }
        if self.start_min < self.end_min {
            minute_of_day >= self.start_min && minute_of_day < self.end_min
        } else {
            minute_of_day >= self.start_min || minute_of_day < self.end_min
        }
    }

    /// Returns `true` if the wall-clock timestamp `now_secs` (seconds since
    /// epoch or midnight) falls inside this window.
    pub const fn contains_timestamp(&self, now_secs: u64) -> bool {
        let minute_of_day = ((now_secs % SECS_PER_DAY) / 60) as u16;
        self.contains_minute(minute_of_day)
    }
}

/// Reason `GrantGuard` blocked a grant request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GuardDenial {
    SessionLocked,
    OutsideTimeWindow,
    RateLimited,
}

impl GuardDenial {
    pub const fn into_deny_reason(self) -> DenyReason {
        match self {
            Self::SessionLocked => DenyReason::SessionLocked,
            Self::OutsideTimeWindow => DenyReason::OutsideTimeWindow,
            Self::RateLimited => DenyReason::RateLimited,
        }
    }
}

#[derive(Clone, Debug)]
struct PdRateBucket {
    pd: u32,
    timestamps: Vec<u64>,
}

/// Per-PD sliding-window rate limiter, optional time-of-day policy window, and
/// session-lock gate for Collar grants.
#[derive(Clone, Debug)]
pub struct GrantGuard {
    max_grants_per_window: usize,
    window_secs: u64,
    time_window: Option<TimeWindow>,
    session_locked: bool,
    last_lock_at: Option<u64>,
    lock_epoch: u64,
    pd_history: Vec<PdRateBucket>,
}

impl Default for GrantGuard {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_GRANTS_PER_WINDOW, DEFAULT_RATE_WINDOW_SECS)
    }
}

impl GrantGuard {
    /// Create a new `GrantGuard` allowing at most `max_grants_per_window` grants
    /// per PD within any sliding `window_secs` interval.
    /// Setting `max_grants_per_window == 0` or `window_secs == 0` disables rate
    /// limiting.
    pub fn new(max_grants_per_window: usize, window_secs: u64) -> Self {
        Self {
            max_grants_per_window,
            window_secs,
            time_window: None,
            session_locked: false,
            last_lock_at: None,
            lock_epoch: 0,
            pd_history: Vec::new(),
        }
    }

    /// Builder helper to attach a time-of-day policy window.
    pub fn with_time_window(mut self, window: TimeWindow) -> Self {
        self.time_window = Some(window);
        self
    }

    /// Update the per-PD sliding-window rate limit.
    pub fn set_rate_limit(&mut self, max_grants_per_window: usize, window_secs: u64) {
        self.max_grants_per_window = max_grants_per_window;
        self.window_secs = window_secs;
    }

    /// Configure or clear the optional time-of-day policy window.
    pub fn set_time_window(&mut self, window: Option<TimeWindow>) {
        self.time_window = window;
    }

    pub const fn time_window(&self) -> Option<TimeWindow> {
        self.time_window
    }

    pub const fn max_grants_per_window(&self) -> usize {
        self.max_grants_per_window
    }

    pub const fn window_secs(&self) -> u64 {
        self.window_secs
    }

    pub const fn is_session_locked(&self) -> bool {
        self.session_locked
    }

    pub const fn last_lock_at(&self) -> Option<u64> {
        self.last_lock_at
    }

    pub const fn lock_epoch(&self) -> u64 {
        self.lock_epoch
    }

    /// Mark the console session as locked at `now`.
    /// Call `CollarService::on_session_lock(now)` to also revoke all active
    /// elevated grants and record diary audit entries.
    pub fn on_session_lock(&mut self, now: u64) {
        self.session_locked = true;
        self.last_lock_at = Some(now);
        self.lock_epoch = self.lock_epoch.saturating_add(1);
    }

    /// Mark the console session as unlocked at `now`.
    pub fn on_session_unlock(&mut self, _now: u64) {
        self.session_locked = false;
    }

    /// Evaluate session lock, time-of-day window, and per-PD sliding-window
    /// rate limit for `caller_pd` at `now`.
    pub fn check(&mut self, caller_pd: u32, now: u64) -> Result<(), GuardDenial> {
        if self.session_locked {
            return Err(GuardDenial::SessionLocked);
        }

        if let Some(window) = self.time_window {
            if !window.contains_timestamp(now) {
                return Err(GuardDenial::OutsideTimeWindow);
            }
        }

        if self.max_grants_per_window > 0 && self.window_secs > 0 {
            let count = self.recent_grant_count(caller_pd, now);
            if count >= self.max_grants_per_window {
                return Err(GuardDenial::RateLimited);
            }
        }

        Ok(())
    }

    /// Record a freshly minted grant for `caller_pd` at `now`.
    pub fn record_grant(&mut self, caller_pd: u32, now: u64) {
        if self.max_grants_per_window == 0 || self.window_secs == 0 {
            return;
        }
        let window_secs = self.window_secs;
        if let Some(bucket) = self.pd_history.iter_mut().find(|b| b.pd == caller_pd) {
            prune_timestamps(&mut bucket.timestamps, now, window_secs);
            bucket.timestamps.push(now);
            return;
        }

        // Sweep stale buckets before inserting a new PD so the table stays bounded.
        self.sweep_stale_buckets(now);
        if self.pd_history.len() >= MAX_TRACKED_PDS {
            self.pd_history.remove(0);
        }
        let mut timestamps = Vec::new();
        timestamps.push(now);
        self.pd_history.push(PdRateBucket {
            pd: caller_pd,
            timestamps,
        });
    }

    /// Return the number of grants minted by `caller_pd` inside the active
    /// sliding window ending at `now`.
    pub fn recent_grant_count(&mut self, caller_pd: u32, now: u64) -> usize {
        if self.window_secs == 0 {
            return 0;
        }
        let window_secs = self.window_secs;
        let Some(bucket) = self.pd_history.iter_mut().find(|b| b.pd == caller_pd) else {
            return 0;
        };
        prune_timestamps(&mut bucket.timestamps, now, window_secs);
        bucket.timestamps.len()
    }

    /// Clear rate-limit history for a specific PD.
    pub fn clear_pd(&mut self, caller_pd: u32) {
        self.pd_history.retain(|b| b.pd != caller_pd);
    }

    fn sweep_stale_buckets(&mut self, now: u64) {
        let window_secs = self.window_secs;
        self.pd_history.retain_mut(|b| {
            prune_timestamps(&mut b.timestamps, now, window_secs);
            !b.timestamps.is_empty()
        });
    }
}

#[inline]
fn prune_timestamps(timestamps: &mut Vec<u64>, now: u64, window_secs: u64) {
    timestamps.retain(|&ts| now.saturating_sub(ts) < window_secs);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_window_handles_daytime_overnight_and_validation() {
        assert!(TimeWindow::new(1440, 100).is_none());
        assert!(TimeWindow::new(100, 1440).is_none());
        assert!(TimeWindow::from_hm(24, 0, 12, 0).is_none());
        assert!(TimeWindow::from_hm(9, 60, 17, 0).is_none());

        // Daytime window: 09:00..17:00 (540..1020)
        let work = TimeWindow::from_hm(9, 0, 17, 0).unwrap();
        assert!(!work.contains_timestamp(8 * 3600 + 59 * 60));
        assert!(work.contains_timestamp(9 * 3600));
        assert!(work.contains_timestamp(16 * 3600 + 59 * 60));
        assert!(!work.contains_timestamp(17 * 3600));

        // Overnight wrap-around window: 22:00..06:00 (1320..360)
        let night = TimeWindow::from_hm(22, 0, 6, 0).unwrap();
        assert!(!night.contains_timestamp(21 * 3600 + 59 * 60));
        assert!(night.contains_timestamp(22 * 3600));
        assert!(night.contains_timestamp(0));
        assert!(night.contains_timestamp(5 * 3600 + 59 * 60));
        assert!(!night.contains_timestamp(6 * 3600));
        assert!(!night.contains_timestamp(12 * 3600));

        // Invalid manually constructed window fails closed.
        let invalid = TimeWindow {
            start_min: 2000,
            end_min: 100,
        };
        assert!(!invalid.contains_timestamp(0));
    }

    #[test]
    fn sliding_window_rate_limit_isolates_pds_and_recovers_after_window() {
        let mut guard = GrantGuard::new(3, 60);

        // PD 10 mints 3 grants at t=100, 110, 120.
        for (i, t) in [100u64, 110, 120].into_iter().enumerate() {
            assert_eq!(guard.check(10, t), Ok(()));
            guard.record_grant(10, t);
            assert_eq!(guard.recent_grant_count(10, t), i + 1);
        }

        // 4th grant within the 60s window is blocked.
        assert_eq!(guard.check(10, 159), Err(GuardDenial::RateLimited));

        // Another PD (PD 11) is completely unaffected.
        assert_eq!(guard.check(11, 159), Ok(()));

        // At t=160, the t=100 entry slides out of the 60s window -> 1 slot opens.
        assert_eq!(guard.recent_grant_count(10, 160), 2);
        assert_eq!(guard.check(10, 160), Ok(()));
        guard.record_grant(10, 160);
        assert_eq!(guard.check(10, 160), Err(GuardDenial::RateLimited));
    }

    #[test]
    fn session_lock_blocks_grants_until_unlock() {
        let mut guard = GrantGuard::default();
        assert!(!guard.is_session_locked());
        assert_eq!(guard.check(20, 500), Ok(()));

        guard.on_session_lock(510);
        assert!(guard.is_session_locked());
        assert_eq!(guard.last_lock_at(), Some(510));
        assert_eq!(guard.lock_epoch(), 1);
        assert_eq!(guard.check(20, 511), Err(GuardDenial::SessionLocked));

        guard.on_session_unlock(520);
        assert!(!guard.is_session_locked());
        assert_eq!(guard.check(20, 521), Ok(()));
    }
}
