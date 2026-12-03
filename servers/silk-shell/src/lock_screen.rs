// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]`, zero-allocation, host-testable Secure Lock Screen State Machine
//! for Silk Shell.
//!
//! Features:
//! - Idle-lock grace period (`grace_ms`): activity during grace cancels lock cleanly;
//!   explicit `lock_now` bypasses grace immediately.
//! - Exponential failed-attempt lockout backoff:
//!   `0s -> 0s -> 0s -> 5s -> 15s -> 60s -> 300s` (capped at 300s).
//! - Constant-time byte-slice token comparison (`ct_eq`).
//! - Media-controls-on-lock toggle (`allow_media_controls`).
//! - Notification privacy redaction while locked (`ShowFull`, `HideBody`, `HideAll`).
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silk-shell/src/lock_screen.rs -o /tmp/lock_screen_test && /tmp/lock_screen_test`

#![allow(dead_code)]

/// Default idle timeout before entering the lock grace period (5 minutes).
pub const DEFAULT_IDLE_TIMEOUT_MS: u64 = 300_000;

/// Default grace period before an idle lock engages (5 seconds).
pub const DEFAULT_GRACE_MS: u64 = 5_000;

/// Exponential lockout backoff schedule in milliseconds indexed by `(failed_attempts - 1)`:
/// 1st..3rd failures: 0s, 4th: 5s, 5th: 15s, 6th: 60s, 7th+: 300s.
pub const LOCKOUT_SCHEDULE_MS: [u64; 7] = [0, 0, 0, 5_000, 15_000, 60_000, 300_000];

/// Placeholder title used when notification content is redacted on the lock screen.
pub const REDACTED_TITLE: &str = "New notification";

/// Placeholder body used when notification content is redacted on the lock screen.
pub const REDACTED_BODY: &str = "Content hidden while locked";

/// Placeholder app label used when `NotificationPrivacy::HideAll` is active.
pub const REDACTED_APP: &str = "Private";

/// Constant-time comparison for secret tokens / passphrases / digests.
///
/// Inspects every byte up to `max(a.len(), b.len())` without early return on
/// mismatch and folds both byte differences and length inequality via
/// `core::hint::black_box` to inhibit short-circuiting optimizations.
#[inline(never)]
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let len_diff = (a.len() ^ b.len()) as u64;
    let max_len = if a.len() > b.len() { a.len() } else { b.len() };
    let mut diff: u8 = 0;
    let mut i = 0;
    while i < max_len {
        let x = if i < a.len() { a[i] } else { 0 };
        let y = if i < b.len() { b[i] } else { 0 };
        diff |= core::hint::black_box(x ^ y);
        i += 1;
    }
    core::hint::black_box(diff) == 0 && core::hint::black_box(len_diff) == 0
}

/// Return the lockout duration in milliseconds for the `failed_attempts`-th
/// consecutive failed unlock attempt (1-based; 0 returns 0).
#[inline]
pub const fn backoff_for_attempt(failed_attempts: u32) -> u64 {
    if failed_attempts == 0 {
        return 0;
    }
    let idx = (failed_attempts as usize) - 1;
    if idx >= LOCKOUT_SCHEDULE_MS.len() {
        LOCKOUT_SCHEDULE_MS[LOCKOUT_SCHEDULE_MS.len() - 1]
    } else {
        LOCKOUT_SCHEDULE_MS[idx]
    }
}

/// Current phase of the lock screen state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockPhase {
    /// Desktop is unlocked and active.
    Unlocked,
    /// Idle timeout expired; user has `grace_ms` to move/type before locking.
    GracePeriod { entered_at_ms: u64 },
    /// Session is locked; input is fenced until unlocked.
    Locked { locked_at_ms: u64 },
}

/// Media control actions that may be triggered via hardware keys or lock surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaAction {
    PlayPause,
    NextTrack,
    PrevTrack,
    VolumeUp,
    VolumeDown,
    Mute,
}

/// Policy controlling how notifications are displayed while the screen is locked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationPrivacy {
    /// Show app name, title, and body unchanged.
    ShowFull,
    /// Show app name, but redact title and body content (default).
    HideBody,
    /// Hide app name, title, and body content completely.
    HideAll,
}

/// Projected notification fields after applying lock-screen privacy rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RedactedNotification<'a> {
    pub app: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub redacted: bool,
}

/// Result of attempting to unlock the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnlockOutcome {
    /// Session was already unlocked.
    AlreadyUnlocked,
    /// Token matched; session is now unlocked and failure counters reset.
    Unlocked,
    /// Token did not match; `failed_attempts` incremented and `backoff_ms` applied.
    Failed {
        failed_attempts: u32,
        backoff_ms: u64,
    },
    /// Attempt was rejected because an active lockout window has not expired yet.
    LockedOut { remaining_ms: u64 },
}

/// Pure `#![no_std]` lock screen state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockScreenState {
    phase: LockPhase,
    idle_timeout_ms: u64,
    grace_ms: u64,
    last_activity_ms: u64,
    failed_attempts: u32,
    lockout_until_ms: u64,
    allow_media_controls: bool,
    notification_privacy: NotificationPrivacy,
}

impl LockScreenState {
    /// Create a new unlocked `LockScreenState` with safe defaults:
    /// - `idle_timeout_ms = 300_000` (5 min)
    /// - `grace_ms = 5_000` (5 s)
    /// - `allow_media_controls = false`
    /// - `notification_privacy = NotificationPrivacy::HideBody`
    pub const fn new(now_ms: u64) -> Self {
        Self {
            phase: LockPhase::Unlocked,
            idle_timeout_ms: DEFAULT_IDLE_TIMEOUT_MS,
            grace_ms: DEFAULT_GRACE_MS,
            last_activity_ms: now_ms,
            failed_attempts: 0,
            lockout_until_ms: 0,
            allow_media_controls: false,
            notification_privacy: NotificationPrivacy::HideBody,
        }
    }

    #[inline]
    pub const fn phase(&self) -> LockPhase {
        self.phase
    }

    #[inline]
    pub const fn is_locked(&self) -> bool {
        matches!(self.phase, LockPhase::Locked { .. })
    }

    #[inline]
    pub const fn is_in_grace_period(&self) -> bool {
        matches!(self.phase, LockPhase::GracePeriod { .. })
    }

    #[inline]
    pub const fn idle_timeout_ms(&self) -> u64 {
        self.idle_timeout_ms
    }

    #[inline]
    pub fn set_idle_timeout_ms(&mut self, timeout_ms: u64) {
        self.idle_timeout_ms = timeout_ms;
    }

    #[inline]
    pub const fn grace_ms(&self) -> u64 {
        self.grace_ms
    }

    #[inline]
    pub fn set_grace_ms(&mut self, grace_ms: u64) {
        self.grace_ms = grace_ms;
    }

    #[inline]
    pub const fn failed_attempts(&self) -> u32 {
        self.failed_attempts
    }

    #[inline]
    pub const fn allow_media_controls(&self) -> bool {
        self.allow_media_controls
    }

    #[inline]
    pub fn set_allow_media_controls(&mut self, allow: bool) {
        self.allow_media_controls = allow;
    }

    #[inline]
    pub const fn notification_privacy(&self) -> NotificationPrivacy {
        self.notification_privacy
    }

    #[inline]
    pub fn set_notification_privacy(&mut self, policy: NotificationPrivacy) {
        self.notification_privacy = policy;
    }

    /// Remaining lockout duration in milliseconds at `now_ms` (0 if not locked out).
    #[inline]
    pub const fn lockout_remaining_ms(&self, now_ms: u64) -> u64 {
        if now_ms < self.lockout_until_ms {
            self.lockout_until_ms - now_ms
        } else {
            0
        }
    }

    /// Immediately lock the session (e.g., `Super+Esc`), bypassing any grace period.
    pub fn lock_now(&mut self, now_ms: u64) {
        if !self.is_locked() {
            self.phase = LockPhase::Locked {
                locked_at_ms: now_ms,
            };
        }
    }

    /// Begin an idle-triggered lock: enters `GracePeriod` if `grace_ms > 0`,
    /// otherwise locks immediately.
    pub fn begin_idle_lock(&mut self, now_ms: u64) {
        if self.is_locked() {
            return;
        }
        if self.grace_ms == 0 {
            self.phase = LockPhase::Locked {
                locked_at_ms: now_ms,
            };
        } else {
            self.phase = LockPhase::GracePeriod {
                entered_at_ms: now_ms,
            };
        }
    }

    /// Record user input activity at `now_ms`.
    ///
    /// - If `Unlocked`, refreshes `last_activity_ms`.
    /// - If `GracePeriod`, cancels the pending lock and returns to `Unlocked`.
    /// - If `Locked`, keeps the session locked.
    ///
    /// Returns `true` if a pending grace-period lock was cancelled.
    pub fn on_activity(&mut self, now_ms: u64) -> bool {
        match self.phase {
            LockPhase::Unlocked => {
                self.last_activity_ms = now_ms;
                false
            }
            LockPhase::GracePeriod { .. } => {
                self.phase = LockPhase::Unlocked;
                self.last_activity_ms = now_ms;
                true
            }
            LockPhase::Locked { .. } => false,
        }
    }

    /// Advance idle and grace-period timers to `now_ms`.
    /// Returns the resulting `LockPhase`.
    pub fn tick(&mut self, now_ms: u64) -> LockPhase {
        match self.phase {
            LockPhase::Unlocked => {
                if self.idle_timeout_ms > 0
                    && now_ms.saturating_sub(self.last_activity_ms) >= self.idle_timeout_ms
                {
                    self.begin_idle_lock(now_ms);
                }
            }
            LockPhase::GracePeriod { entered_at_ms } => {
                if now_ms.saturating_sub(entered_at_ms) >= self.grace_ms {
                    self.phase = LockPhase::Locked {
                        locked_at_ms: now_ms,
                    };
                }
            }
            LockPhase::Locked { .. } => {}
        }
        self.phase
    }

    /// Attempt to unlock using constant-time comparison against `expected_token`.
    ///
    /// Enforces the exponential lockout backoff schedule:
    /// `0s -> 0s -> 0s -> 5s -> 15s -> 60s -> 300s`.
    pub fn attempt_unlock(
        &mut self,
        submitted_token: &[u8],
        expected_token: &[u8],
        now_ms: u64,
    ) -> UnlockOutcome {
        if !self.is_locked() {
            return UnlockOutcome::AlreadyUnlocked;
        }
        let remaining = self.lockout_remaining_ms(now_ms);
        if remaining > 0 {
            return UnlockOutcome::LockedOut {
                remaining_ms: remaining,
            };
        }

        if ct_eq(submitted_token, expected_token) {
            self.phase = LockPhase::Unlocked;
            self.failed_attempts = 0;
            self.lockout_until_ms = 0;
            self.last_activity_ms = now_ms;
            UnlockOutcome::Unlocked
        } else {
            self.failed_attempts = self.failed_attempts.saturating_add(1);
            let backoff_ms = backoff_for_attempt(self.failed_attempts);
            self.lockout_until_ms = now_ms.saturating_add(backoff_ms);
            UnlockOutcome::Failed {
                failed_attempts: self.failed_attempts,
                backoff_ms,
            }
        }
    }

    /// Returns `true` if `action` is permitted in the current lock state.
    #[inline]
    pub const fn can_dispatch_media_action(&self, _action: MediaAction) -> bool {
        if self.is_locked() {
            self.allow_media_controls
        } else {
            true
        }
    }

    /// Returns `true` if full notification content may be rendered right now.
    #[inline]
    pub const fn should_show_notification_content(&self) -> bool {
        !self.is_locked() || matches!(self.notification_privacy, NotificationPrivacy::ShowFull)
    }

    /// Project a notification for display, applying lock-screen privacy redaction
    /// when locked.
    pub fn redact_notification<'a>(
        &self,
        app: &'a str,
        title: &'a str,
        body: &'a str,
    ) -> RedactedNotification<'a> {
        if !self.is_locked() {
            return RedactedNotification {
                app,
                title,
                body,
                redacted: false,
            };
        }
        match self.notification_privacy {
            NotificationPrivacy::ShowFull => RedactedNotification {
                app,
                title,
                body,
                redacted: false,
            },
            NotificationPrivacy::HideBody => RedactedNotification {
                app,
                title: REDACTED_TITLE,
                body: REDACTED_BODY,
                redacted: true,
            },
            NotificationPrivacy::HideAll => RedactedNotification {
                app: REDACTED_APP,
                title: "Notification",
                body: "",
                redacted: true,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_grace_period_cancels_on_activity_and_locks_on_expiry() {
        let mut ls = LockScreenState::new(1_000);
        ls.set_idle_timeout_ms(10_000);
        ls.set_grace_ms(5_000);

        // Before idle timeout: stays unlocked.
        assert_eq!(ls.tick(10_999), LockPhase::Unlocked);

        // At idle timeout: enters grace period.
        assert_eq!(
            ls.tick(11_000),
            LockPhase::GracePeriod {
                entered_at_ms: 11_000
            }
        );
        assert!(ls.is_in_grace_period());
        assert!(!ls.is_locked());

        // Activity during grace cancels the pending lock.
        assert!(ls.on_activity(13_000));
        assert_eq!(ls.phase(), LockPhase::Unlocked);

        // Re-enter grace after another idle timeout, then let grace expire.
        assert_eq!(
            ls.tick(23_000),
            LockPhase::GracePeriod {
                entered_at_ms: 23_000
            }
        );
        assert_eq!(
            ls.tick(27_999),
            LockPhase::GracePeriod {
                entered_at_ms: 23_000
            }
        );
        assert_eq!(
            ls.tick(28_000),
            LockPhase::Locked {
                locked_at_ms: 28_000
            }
        );
        assert!(ls.is_locked());
        // Activity while locked cannot cancel the lock.
        assert!(!ls.on_activity(29_000));
        assert!(ls.is_locked());
    }

    #[test]
    fn zero_grace_and_lock_now_engage_immediately() {
        let mut ls = LockScreenState::new(0);
        ls.set_idle_timeout_ms(1_000);
        ls.set_grace_ms(0);
        assert_eq!(
            ls.tick(1_000),
            LockPhase::Locked {
                locked_at_ms: 1_000
            }
        );

        let mut manual = LockScreenState::new(0);
        manual.set_grace_ms(10_000);
        manual.lock_now(500);
        assert_eq!(manual.phase(), LockPhase::Locked { locked_at_ms: 500 });
    }

    #[test]
    fn exponential_backoff_schedule_and_lockout_enforcement() {
        let mut ls = LockScreenState::new(0);
        ls.lock_now(1_000);
        let secret = b"correct-horse-battery-staple";

        let expected_backoffs = [0, 0, 0, 5_000, 15_000, 60_000, 300_000, 300_000];
        let mut now = 1_000u64;

        for (i, &want_backoff) in expected_backoffs.iter().enumerate() {
            let outcome = ls.attempt_unlock(b"wrong", secret, now);
            assert_eq!(
                outcome,
                UnlockOutcome::Failed {
                    failed_attempts: (i as u32) + 1,
                    backoff_ms: want_backoff,
                }
            );
            if want_backoff > 0 {
                // Attempt mid-lockout (even with right secret) is rejected.
                let mid = now + want_backoff / 2;
                assert_eq!(
                    ls.attempt_unlock(secret, secret, mid),
                    UnlockOutcome::LockedOut {
                        remaining_ms: (now + want_backoff) - mid,
                    }
                );
                // Failed counter must not advance during lockout.
                assert_eq!(ls.failed_attempts(), (i as u32) + 1);
            }
            now += want_backoff + 1;
        }

        // Valid token after lockout expiry unlocks and resets counters.
        assert_eq!(ls.attempt_unlock(secret, secret, now), UnlockOutcome::Unlocked);
        assert!(!ls.is_locked());
        assert_eq!(ls.failed_attempts(), 0);
        assert_eq!(ls.lockout_remaining_ms(now), 0);
    }

    #[test]
    fn constant_time_eq_semantics() {
        assert!(ct_eq(b"", b""));
        assert!(ct_eq(b"silk-shell", b"silk-shell"));
        assert!(!ct_eq(b"silk-shell", b"silk-shelL"));
        assert!(!ct_eq(b"silk", b"silk-shell"));
        assert!(!ct_eq(b"silk-shell", b"silk"));
        assert!(!ct_eq(b"", b"x"));
    }

    #[test]
    fn media_controls_toggle_and_notification_privacy_redaction() {
        let mut ls = LockScreenState::new(0);

        // Unlocked: media allowed, notifications unredacted.
        assert!(ls.can_dispatch_media_action(MediaAction::PlayPause));
        assert!(ls.should_show_notification_content());
        let n_open = ls.redact_notification("Collar", "DM from Ada", "Meet at 5?");
        assert!(!n_open.redacted);
        assert_eq!(n_open.app, "Collar");
        assert_eq!(n_open.title, "DM from Ada");
        assert_eq!(n_open.body, "Meet at 5?");

        // Lock with defaults: media blocked, HideBody active.
        ls.lock_now(5_000);
        assert!(!ls.can_dispatch_media_action(MediaAction::PlayPause));
        assert!(!ls.can_dispatch_media_action(MediaAction::VolumeUp));
        assert!(!ls.should_show_notification_content());

        let n_hide_body = ls.redact_notification("Collar", "DM from Ada", "Meet at 5?");
        assert!(n_hide_body.redacted);
        assert_eq!(n_hide_body.app, "Collar");
        assert_eq!(n_hide_body.title, REDACTED_TITLE);
        assert_eq!(n_hide_body.body, REDACTED_BODY);

        // Toggle media controls on lock.
        ls.set_allow_media_controls(true);
        assert!(ls.can_dispatch_media_action(MediaAction::NextTrack));
        assert!(ls.can_dispatch_media_action(MediaAction::Mute));

        // HideAll privacy mode.
        ls.set_notification_privacy(NotificationPrivacy::HideAll);
        let n_hide_all = ls.redact_notification("Collar", "DM from Ada", "Meet at 5?");
        assert!(n_hide_all.redacted);
        assert_eq!(n_hide_all.app, REDACTED_APP);
        assert_eq!(n_hide_all.body, "");

        // ShowFull privacy mode.
        ls.set_notification_privacy(NotificationPrivacy::ShowFull);
        assert!(ls.should_show_notification_content());
        let n_full = ls.redact_notification("Collar", "DM from Ada", "Meet at 5?");
        assert!(!n_full.redacted);
        assert_eq!(n_full.body, "Meet at 5?");
    }
}
