// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Notification Center & Do-Not-Disturb
//! engine for Silk Shell.
//!
//! Features:
//! - Bounded notification history (default capacity 64, preferring eviction of
//!   oldest non-Critical notifications before Critical ones)
//! - Urgency tiers: `Low`, `Normal`, `Critical`
//! - Per-app grouping & collapse counts (`grouped_by_app`)
//! - Do-Not-Disturb / Focus Mode: `Off`, `Manual`, and `Scheduled { start_min, end_min }`
//!   (including overnight wrap-around); `Critical` alerts always punch through DND
//! - Auto-dismiss toast timers (`tick(now_ms)`, `active_toasts(now_ms)`)
//! - `clear_app`, `clear_all`, `unread_count`, `mark_read`, `mark_all_read`
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silk-shell/src/notifications.rs -o /tmp/notifications_test && /tmp/notifications_test`

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Default maximum number of notifications retained in the center.
pub const DEFAULT_CAPACITY: usize = 64;

/// Default auto-dismiss duration for `Low` urgency toasts (4 seconds).
pub const DEFAULT_TTL_LOW_MS: u64 = 4_000;

/// Default auto-dismiss duration for `Normal` urgency toasts (6 seconds).
pub const DEFAULT_TTL_NORMAL_MS: u64 = 6_000;

/// Minutes in a 24-hour day.
pub const MINUTES_PER_DAY: u16 = 24 * 60;

/// Notification urgency tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Urgency {
    Low = 0,
    Normal = 1,
    Critical = 2,
}

impl Urgency {
    /// Default floating-toast auto-dismiss duration in milliseconds.
    /// `Critical` notifications are sticky (`None`) unless given an explicit TTL.
    #[inline]
    pub const fn default_ttl_ms(self) -> Option<u64> {
        match self {
            Self::Low => Some(DEFAULT_TTL_LOW_MS),
            Self::Normal => Some(DEFAULT_TTL_NORMAL_MS),
            Self::Critical => None,
        }
    }
}

/// Do-Not-Disturb / Focus Mode configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DndMode {
    /// All notifications show floating toasts normally.
    Off,
    /// Suppresses `Low` and `Normal` toasts; `Critical` still punches through.
    Manual,
    /// Suppresses `Low` and `Normal` toasts during `[start_min, end_min)` in
    /// minutes since midnight (`0..1440`). Supports overnight windows where
    /// `start_min > end_min` (e.g. `22:00`..`07:00` = `1320..420`).
    /// When `start_min == end_min`, the scheduled window is empty (inactive).
    Scheduled { start_min: u16, end_min: u16 },
}

impl DndMode {
    /// Returns `true` if DND is active at `minute_of_day` (wrapped modulo 1440).
    #[inline]
    pub const fn is_active(&self, minute_of_day: u16) -> bool {
        match *self {
            Self::Off => false,
            Self::Manual => true,
            Self::Scheduled { start_min, end_min } => {
                let m = minute_of_day % MINUTES_PER_DAY;
                let s = start_min % MINUTES_PER_DAY;
                let e = end_min % MINUTES_PER_DAY;
                if s == e {
                    false
                } else if s < e {
                    m >= s && m < e
                } else {
                    // Overnight schedule, e.g. 22:00 (1320) -> 07:00 (420).
                    m >= s || m < e
                }
            }
        }
    }
}

/// A single notification stored in the Notification Center.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    /// Monotonic unique identifier (never 0).
    pub id: u64,
    /// Source application name (e.g. `"Bell"`, `"Spindle"`, `"Kaleidoscope"`).
    pub app: String,
    /// Short notification headline.
    pub title: String,
    /// Notification body text.
    pub body: String,
    /// Urgency tier.
    pub urgency: Urgency,
    /// Monotonic timestamp (ms) when received.
    pub created_at_ms: u64,
    /// Optional monotonic deadline (ms) when the floating toast auto-dismisses.
    pub toast_expires_at_ms: Option<u64>,
    /// Whether the floating toast is currently dismissed (still visible in history).
    pub toast_dismissed: bool,
    /// Whether the user has read this notification.
    pub read: bool,
    /// Whether the floating toast was suppressed by Do-Not-Disturb on arrival.
    pub suppressed_by_dnd: bool,
}

impl Notification {
    /// Returns `true` if this notification's floating toast is active at `now_ms`.
    #[inline]
    pub fn is_toast_active(&self, now_ms: u64) -> bool {
        if self.toast_dismissed {
            return false;
        }
        match self.toast_expires_at_ms {
            Some(exp) => now_ms < exp,
            None => true,
        }
    }

    /// Remaining toast auto-dismiss milliseconds, or `None` if sticky or dismissed.
    #[inline]
    pub fn toast_remaining_ms(&self, now_ms: u64) -> Option<u64> {
        if self.toast_dismissed {
            return None;
        }
        self.toast_expires_at_ms.map(|exp| exp.saturating_sub(now_ms))
    }
}

/// Per-app collapsed group summary for the Notification Center UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppGroupSummary {
    /// Canonical app name from the newest notification in this group.
    pub app: String,
    /// Total notifications from this app in the center.
    pub total_count: usize,
    /// Number of unread notifications from this app.
    pub unread_count: usize,
    /// Number of additional notifications collapsed behind the latest card (`total_count - 1`).
    pub collapsed_count: usize,
    /// Highest urgency among all notifications in this group.
    pub highest_urgency: Urgency,
    /// ID of the most recent notification in this group.
    pub latest_id: u64,
    /// Timestamp of the most recent notification in this group.
    pub latest_created_at_ms: u64,
}

/// Outcome returned when posting a new notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PostOutcome {
    /// Assigned monotonic notification ID.
    pub id: u64,
    /// Whether a floating toast should be displayed immediately.
    pub show_toast: bool,
    /// Whether DND suppressed the floating toast.
    pub suppressed_by_dnd: bool,
    /// ID of the notification evicted to stay within capacity, if any.
    pub evicted_id: Option<u64>,
}

/// Pure `#![no_std]` + `alloc` Notification Center with bounded capacity,
/// per-app grouping, DND / Focus Mode, and auto-dismiss toast timers.
pub struct NotificationCenter {
    /// Stored newest-first (`index 0` is most recent).
    entries: Vec<Notification>,
    capacity: usize,
    next_id: u64,
    dnd: DndMode,
}

impl NotificationCenter {
    /// Create a new Notification Center with `DEFAULT_CAPACITY` (64).
    /// `const fn` so it can live in a `static mut` inside Silk Shell.
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            capacity: DEFAULT_CAPACITY,
            next_id: 1,
            dnd: DndMode::Off,
        }
    }

    /// Create a Notification Center with a custom capacity (clamped to `>= 1`).
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::new(),
            capacity: capacity.max(1),
            next_id: 1,
            dnd: DndMode::Off,
        }
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub fn dnd_mode(&self) -> DndMode {
        self.dnd
    }

    #[inline]
    pub fn set_dnd(&mut self, mode: DndMode) {
        self.dnd = mode;
    }

    #[inline]
    pub fn is_dnd_active(&self, minute_of_day: u16) -> bool {
        self.dnd.is_active(minute_of_day)
    }

    /// Post a new notification.
    ///
    /// - If `DndMode` is active at `minute_of_day`, `Low` and `Normal` toasts are
    ///   suppressed (`show_toast = false`), while `Critical` alerts still punch
    ///   through (`show_toast = true`).
    /// - `custom_ttl_ms`: `None` uses the urgency default; `Some(0)` makes the
    ///   toast sticky; `Some(ms)` sets a custom auto-dismiss timer.
    pub fn post(
        &mut self,
        app: &str,
        title: &str,
        body: &str,
        urgency: Urgency,
        now_ms: u64,
        minute_of_day: u16,
        custom_ttl_ms: Option<u64>,
    ) -> PostOutcome {
        let dnd_active = self.dnd.is_active(minute_of_day);
        let suppressed_by_dnd = dnd_active && urgency != Urgency::Critical;
        let show_toast = !suppressed_by_dnd;

        let toast_expires_at_ms = if !show_toast {
            None
        } else {
            let ttl = match custom_ttl_ms {
                Some(0) => None,
                Some(ms) => Some(ms),
                None => urgency.default_ttl_ms(),
            };
            ttl.map(|ms| now_ms.saturating_add(ms))
        };

        let evicted_id = if self.entries.len() >= self.capacity {
            // Prefer evicting the oldest non-Critical notification so Critical
            // alerts are not drowned out by low-priority churn.
            let victim_idx = self
                .entries
                .iter()
                .rposition(|n| n.urgency != Urgency::Critical)
                .unwrap_or(self.entries.len() - 1);
            Some(self.entries.remove(victim_idx).id)
        } else {
            None
        };

        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1).max(1);

        self.entries.insert(
            0,
            Notification {
                id,
                app: String::from(app),
                title: String::from(title),
                body: String::from(body),
                urgency,
                created_at_ms: now_ms,
                toast_expires_at_ms,
                toast_dismissed: !show_toast,
                read: false,
                suppressed_by_dnd,
            },
        );

        PostOutcome {
            id,
            show_toast,
            suppressed_by_dnd,
            evicted_id,
        }
    }

    /// Advance auto-dismiss timers to `now_ms`.
    /// Marks expired floating toasts as dismissed (keeping them in history) and
    /// returns the count of newly dismissed toasts.
    pub fn tick(&mut self, now_ms: u64) -> usize {
        let mut dismissed = 0usize;
        for n in &mut self.entries {
            if !n.toast_dismissed {
                if let Some(exp) = n.toast_expires_at_ms {
                    if now_ms >= exp {
                        n.toast_dismissed = true;
                        dismissed += 1;
                    }
                }
            }
        }
        dismissed
    }

    /// Return all currently active floating toasts at `now_ms`, newest-first.
    pub fn active_toasts(&self, now_ms: u64) -> Vec<&Notification> {
        self.entries
            .iter()
            .filter(|n| n.is_toast_active(now_ms))
            .collect()
    }

    /// Dismiss a single floating toast by ID (retains the entry in history).
    pub fn dismiss_toast(&mut self, id: u64) -> bool {
        if let Some(n) = self.entries.iter_mut().find(|n| n.id == id) {
            if !n.toast_dismissed {
                n.toast_dismissed = true;
                return true;
            }
        }
        false
    }

    /// Mark a single notification as read.
    pub fn mark_read(&mut self, id: u64) -> bool {
        if let Some(n) = self.entries.iter_mut().find(|n| n.id == id) {
            if !n.read {
                n.read = true;
                return true;
            }
        }
        false
    }

    /// Mark all notifications from `app` (ASCII case-insensitive) as read.
    pub fn mark_app_read(&mut self, app: &str) -> usize {
        let mut changed = 0usize;
        for n in &mut self.entries {
            if n.app.eq_ignore_ascii_case(app) && !n.read {
                n.read = true;
                changed += 1;
            }
        }
        changed
    }

    /// Mark every notification in the center as read.
    pub fn mark_all_read(&mut self) -> usize {
        let mut changed = 0usize;
        for n in &mut self.entries {
            if !n.read {
                n.read = true;
                changed += 1;
            }
        }
        changed
    }

    /// Total number of unread notifications across all apps.
    pub fn unread_count(&self) -> usize {
        self.entries.iter().filter(|n| !n.read).count()
    }

    /// Number of unread notifications for a specific app (ASCII case-insensitive).
    pub fn unread_count_for_app(&self, app: &str) -> usize {
        self.entries
            .iter()
            .filter(|n| !n.read && n.app.eq_ignore_ascii_case(app))
            .count()
    }

    /// Remove all notifications belonging to `app` (ASCII case-insensitive).
    /// Returns the number of removed notifications.
    pub fn clear_app(&mut self, app: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|n| !n.app.eq_ignore_ascii_case(app));
        before - self.entries.len()
    }

    /// Remove all notifications from the center. Returns the number removed.
    pub fn clear_all(&mut self) -> usize {
        let n = self.entries.len();
        self.entries.clear();
        n
    }

    /// Remove a single notification by ID.
    pub fn remove(&mut self, id: u64) -> bool {
        if let Some(pos) = self.entries.iter().position(|n| n.id == id) {
            self.entries.remove(pos);
            true
        } else {
            false
        }
    }

    /// Slice of all notifications in newest-first order.
    #[inline]
    pub fn entries(&self) -> &[Notification] {
        &self.entries
    }

    /// Look up a notification by ID.
    pub fn get(&self, id: u64) -> Option<&Notification> {
        self.entries.iter().find(|n| n.id == id)
    }

    /// Return all notifications for `app` (ASCII case-insensitive), newest-first.
    pub fn app_notifications(&self, app: &str) -> Vec<&Notification> {
        self.entries
            .iter()
            .filter(|n| n.app.eq_ignore_ascii_case(app))
            .collect()
    }

    /// Group notifications by application (ASCII case-insensitive), returning
    /// per-app summaries ordered by the most recent notification in each group.
    pub fn grouped_by_app(&self) -> Vec<AppGroupSummary> {
        let mut groups: Vec<AppGroupSummary> = Vec::new();
        for n in &self.entries {
            if let Some(g) = groups
                .iter_mut()
                .find(|g| g.app.eq_ignore_ascii_case(&n.app))
            {
                g.total_count += 1;
                g.collapsed_count = g.total_count.saturating_sub(1);
                if !n.read {
                    g.unread_count += 1;
                }
                if n.urgency > g.highest_urgency {
                    g.highest_urgency = n.urgency;
                }
            } else {
                groups.push(AppGroupSummary {
                    app: n.app.clone(),
                    total_count: 1,
                    unread_count: usize::from(!n.read),
                    collapsed_count: 0,
                    highest_urgency: n.urgency,
                    latest_id: n.id,
                    latest_created_at_ms: n.created_at_ms,
                });
            }
        }
        groups
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_64_and_critical_eviction_preference() {
        let mut nc = NotificationCenter::new();
        assert_eq!(nc.capacity(), 64);

        // Post one Critical alert first, then 63 Normal alerts.
        let crit = nc.post("Collar", "Grant expired", "Re-approve", Urgency::Critical, 100, 600, None);
        assert!(crit.show_toast);
        for i in 1..64u64 {
            let out = nc.post("Spindle", "Task done", "ok", Urgency::Normal, 100 + i, 600, None);
            assert!(out.evicted_id.is_none());
        }
        assert_eq!(nc.len(), 64);

        // 65th notification should evict the oldest Normal (id 2), keeping Critical (id 1).
        let extra = nc.post("Bell", "Ping", "hello", Urgency::Low, 500, 600, None);
        assert_eq!(extra.evicted_id, Some(2));
        assert_eq!(nc.len(), 64);
        assert!(nc.get(crit.id).is_some());
        assert!(nc.get(2).is_none());
    }

    #[test]
    fn dnd_modes_and_critical_punchthrough() {
        let mut nc = NotificationCenter::new();

        // Manual DND suppresses Low/Normal, allows Critical.
        nc.set_dnd(DndMode::Manual);
        let low = nc.post("Qupid", "Now playing", "Track 1", Urgency::Low, 1000, 720, None);
        let norm = nc.post("Spindle", "Build ok", "0 errors", Urgency::Normal, 1100, 720, None);
        let crit = nc.post("Collar", "Security", "Urgent", Urgency::Critical, 1200, 720, None);

        assert!(!low.show_toast && low.suppressed_by_dnd);
        assert!(!norm.show_toast && norm.suppressed_by_dnd);
        assert!(crit.show_toast && !crit.suppressed_by_dnd);
        // All 3 still stored in history & unread.
        assert_eq!(nc.len(), 3);
        assert_eq!(nc.unread_count(), 3);
        assert_eq!(nc.active_toasts(1200).len(), 1);
        assert_eq!(nc.active_toasts(1200)[0].id, crit.id);

        // Scheduled overnight DND: 22:00 (1320) to 07:00 (420).
        nc.set_dnd(DndMode::Scheduled {
            start_min: 22 * 60,
            end_min: 7 * 60,
        });
        assert!(nc.is_dnd_active(23 * 60));
        assert!(nc.is_dnd_active(0));
        assert!(nc.is_dnd_active(6 * 60 + 59));
        assert!(!nc.is_dnd_active(7 * 60));
        assert!(!nc.is_dnd_active(12 * 60));

        let night = nc.post("Bell", "Quiet", "zzz", Urgency::Normal, 2000, 23 * 60 + 30, None);
        assert!(!night.show_toast && night.suppressed_by_dnd);
        let morning = nc.post("Bell", "Awake", "hi", Urgency::Normal, 2100, 8 * 60, None);
        assert!(morning.show_toast && !morning.suppressed_by_dnd);

        // Same-day scheduled DND: 09:00 (540) to 17:00 (1020).
        let work = DndMode::Scheduled {
            start_min: 9 * 60,
            end_min: 17 * 60,
        };
        assert!(!work.is_active(8 * 60 + 59));
        assert!(work.is_active(9 * 60));
        assert!(work.is_active(16 * 60 + 59));
        assert!(!work.is_active(17 * 60));
    }

    #[test]
    fn per_app_grouping_and_collapse_counts() {
        let mut nc = NotificationCenter::new();
        let n1 = nc.post("Spindle", "Job 1", "done", Urgency::Low, 100, 600, None);
        let _n2 = nc.post("Kaleidoscope", "Download", "file.tar", Urgency::Normal, 200, 600, None);
        let n3 = nc.post("spindle", "Job 2", "warn", Urgency::Critical, 300, 600, None);
        let _n4 = nc.post("Spindle", "Job 3", "ok", Urgency::Normal, 400, 600, None);

        nc.mark_read(n1.id);

        let groups = nc.grouped_by_app();
        assert_eq!(groups.len(), 2);

        // Newest group first: Spindle (3 total, 2 collapsed, 2 unread, highest Critical).
        assert_eq!(groups[0].app, "Spindle");
        assert_eq!(groups[0].total_count, 3);
        assert_eq!(groups[0].collapsed_count, 2);
        assert_eq!(groups[0].unread_count, 2);
        assert_eq!(groups[0].highest_urgency, Urgency::Critical);
        assert_eq!(groups[0].latest_created_at_ms, 400);

        // Second group: Kaleidoscope (1 total, 0 collapsed).
        assert_eq!(groups[1].app, "Kaleidoscope");
        assert_eq!(groups[1].total_count, 1);
        assert_eq!(groups[1].collapsed_count, 0);
        assert_eq!(groups[1].unread_count, 1);
        assert!(nc.get(n3.id).is_some());
    }

    #[test]
    fn auto_dismiss_timers_and_sticky_critical() {
        let mut nc = NotificationCenter::new();
        let low = nc.post("Bell", "Low", "a", Urgency::Low, 1000, 600, None);
        let norm = nc.post("Bell", "Norm", "b", Urgency::Normal, 1000, 600, None);
        let crit = nc.post("Collar", "Crit", "c", Urgency::Critical, 1000, 600, None);
        let custom = nc.post("Jot", "Saved", "d", Urgency::Normal, 1000, 600, Some(2_000));

        assert_eq!(nc.active_toasts(1000).len(), 4);

        // At t = 3000: custom (2s TTL) expires.
        assert_eq!(nc.tick(3000), 1);
        assert!(!nc.get(custom.id).unwrap().is_toast_active(3000));
        assert_eq!(nc.active_toasts(3000).len(), 3);

        // At t = 5000: low (4s TTL) expires.
        assert_eq!(nc.tick(5000), 1);
        assert!(!nc.get(low.id).unwrap().is_toast_active(5000));

        // At t = 7000: norm (6s TTL) expires; Critical remains sticky.
        assert_eq!(nc.tick(7000), 1);
        assert!(!nc.get(norm.id).unwrap().is_toast_active(7000));
        let active = nc.active_toasts(7000);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, crit.id);

        // Manual dismiss of sticky critical toast still preserves history.
        assert!(nc.dismiss_toast(crit.id));
        assert!(nc.active_toasts(7000).is_empty());
        assert_eq!(nc.len(), 4);
    }

    #[test]
    fn clear_app_clear_all_and_unread_count() {
        let mut nc = NotificationCenter::new();
        nc.post("Spindle", "A", "1", Urgency::Normal, 100, 600, None);
        nc.post("Spindle", "B", "2", Urgency::Low, 200, 600, None);
        nc.post("Quil", "C", "3", Urgency::Normal, 300, 600, None);

        assert_eq!(nc.unread_count(), 3);
        assert_eq!(nc.unread_count_for_app("spindle"), 2);

        let removed = nc.clear_app("SPINDLE");
        assert_eq!(removed, 2);
        assert_eq!(nc.len(), 1);
        assert_eq!(nc.unread_count(), 1);

        assert_eq!(nc.mark_all_read(), 1);
        assert_eq!(nc.unread_count(), 0);

        assert_eq!(nc.clear_all(), 1);
        assert!(nc.is_empty());
    }
}
