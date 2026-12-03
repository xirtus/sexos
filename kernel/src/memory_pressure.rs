// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` memory pressure coordinator with hysteresis and rate-limited reclaim advisories.
//! Host-tested in `tests/memory_pressure.rs`; userland servers shed caches before OOM.

pub const ELEVATED_ENTER_PCT: u8 = 20;
pub const ELEVATED_EXIT_PCT: u8 = 25;
pub const HIGH_ENTER_PCT: u8 = 10;
pub const HIGH_EXIT_PCT: u8 = 14;
pub const CRITICAL_ENTER_PCT: u8 = 4;
pub const CRITICAL_EXIT_PCT: u8 = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum PressureLevel { Normal = 0, Elevated = 1, High = 2, Critical = 3 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ReclaimTarget { PageCache = 1, DisplayGlass = 2, BrowserTabs = 3, AllCaches = 4 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReclaimAdvisory { pub level: PressureLevel, pub target: ReclaimTarget, pub epoch: u64 }

/// Whole free-memory percentage in `0..=100` (`100` when `total == 0` to avoid spurious reclaim).
pub const fn free_percent(free: u64, total: u64) -> u8 {
    if total == 0 { return 100; }
    let clamped = if free > total { total } else { free };
    ((clamped as u128 * 100) / (total as u128)) as u8
}

impl PressureLevel {
    /// Asymmetric enter/exit hysteresis transition so pressure never oscillates rapidly.
    pub const fn transition(self, free: u64, total: u64) -> Self {
        if total == 0 { return Self::Normal; }
        let pct = free_percent(free, total);
        if pct < CRITICAL_ENTER_PCT { return Self::Critical; }
        if pct >= ELEVATED_EXIT_PCT { return Self::Normal; }
        match self {
            Self::Normal if pct < HIGH_ENTER_PCT => Self::High,
            Self::Normal if pct < ELEVATED_ENTER_PCT => Self::Elevated,
            Self::Elevated if pct < HIGH_ENTER_PCT => Self::High,
            Self::High if pct >= HIGH_EXIT_PCT => Self::Elevated,
            Self::Critical if pct >= HIGH_EXIT_PCT => Self::Elevated,
            Self::Critical if pct >= CRITICAL_EXIT_PCT => Self::High,
            same => same,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressureCoordinator {
    level: PressureLevel,
    reclaim_epoch: u64,
    last_notify_ms: Option<u64>,
    last_notified_level: PressureLevel,
    high_advisories: u32,
}

impl PressureCoordinator {
    pub const fn new() -> Self {
        Self {
            level: PressureLevel::Normal, reclaim_epoch: 0,
            last_notify_ms: None, last_notified_level: PressureLevel::Normal, high_advisories: 0,
        }
    }
    pub const fn level(&self) -> PressureLevel { self.level }
    pub const fn reclaim_epoch(&self) -> u64 { self.reclaim_epoch }

    pub fn update(&mut self, free: u64, total: u64) -> PressureLevel {
        let next = self.level.transition(free, total);
        if next != self.level {
            self.level = next;
            if next == PressureLevel::Normal { self.last_notified_level = PressureLevel::Normal; }
            if next != PressureLevel::High { self.high_advisories = 0; }
        }
        self.level
    }

    pub const fn reclaim_target(&self) -> Option<ReclaimTarget> {
        match self.level {
            PressureLevel::Normal => None,
            PressureLevel::Elevated => Some(ReclaimTarget::PageCache),
            PressureLevel::High if self.high_advisories == 0 => Some(ReclaimTarget::DisplayGlass),
            PressureLevel::High => Some(ReclaimTarget::BrowserTabs),
            PressureLevel::Critical => Some(ReclaimTarget::AllCaches),
        }
    }

    pub const fn should_notify(&self, now_ms: u64, cooldown_ms: u64) -> bool {
        if matches!(self.level, PressureLevel::Normal) { return false; }
        if (self.level as u8) > (self.last_notified_level as u8) { return true; }
        match self.last_notify_ms {
            None => true,
            Some(prev) => now_ms.saturating_sub(prev) >= cooldown_ms,
        }
    }

    pub fn poll_advisory(&mut self, now_ms: u64, cooldown_ms: u64) -> Option<ReclaimAdvisory> {
        if !self.should_notify(now_ms, cooldown_ms) { return None; }
        let target = self.reclaim_target()?;
        self.reclaim_epoch = self.reclaim_epoch.wrapping_add(1);
        self.last_notify_ms = Some(now_ms);
        self.last_notified_level = self.level;
        if self.level == PressureLevel::High { self.high_advisories = self.high_advisories.saturating_add(1); }
        Some(ReclaimAdvisory { level: self.level, target, epoch: self.reclaim_epoch })
    }
}

impl Default for PressureCoordinator {
    fn default() -> Self { Self::new() }
}
