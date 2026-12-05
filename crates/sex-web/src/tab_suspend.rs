// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` idle & memory-budget tab suspender policy engine.
//!
//! Tracks open browser tabs and selects least-recently-used (`LRU`) background
//! tabs to suspend when either:
//! - a tab has been idle strictly longer than `idle_timeout_ms`, or
//! - total browser memory usage exceeds `mem_budget_bytes`.
//!
//! Active, pinned, audio-playing, and dirty-form (`has_unsaved_form`) tabs are
//! never suspended.

use alloc::vec::Vec;

/// Lifecycle state of a tracked browser tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabState {
    Active,
    Background,
    Suspended,
}

/// Metadata tracked per browser tab by [`TabSuspender`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabRecord {
    pub id: u64,
    pub last_active_ms: u64,
    pub mem_bytes: u64,
    pub playing_audio: bool,
    pub pinned: bool,
    pub has_unsaved_form: bool,
    pub state: TabState,
}

impl TabRecord {
    /// Creates a new background tab record with default protection flags off.
    pub const fn background(id: u64, last_active_ms: u64, mem_bytes: u64) -> Self {
        Self {
            id,
            last_active_ms,
            mem_bytes,
            playing_audio: false,
            pinned: false,
            has_unsaved_form: false,
            state: TabState::Background,
        }
    }

    /// Creates a new active tab record with default protection flags off.
    pub const fn active(id: u64, last_active_ms: u64, mem_bytes: u64) -> Self {
        Self {
            id,
            last_active_ms,
            mem_bytes,
            playing_audio: false,
            pinned: false,
            has_unsaved_form: false,
            state: TabState::Active,
        }
    }

    /// Returns `true` if this tab is eligible to be suspended.
    ///
    /// Active, already-suspended, pinned, audio-playing, and unsaved-form tabs
    /// are never eligible.
    #[inline]
    pub const fn is_suspendable(&self) -> bool {
        matches!(self.state, TabState::Background)
            && !self.pinned
            && !self.playing_audio
            && !self.has_unsaved_form
    }
}

/// Reason why a tab was chosen for suspension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuspendReason {
    /// Tab remained idle strictly longer than `idle_timeout_ms`.
    IdleTimeout,
    /// Total browser memory exceeded `mem_budget_bytes`.
    MemoryBudget,
}

/// One suspension decision produced by [`TabSuspender::evaluate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuspendDecision {
    pub tab_id: u64,
    pub reason: SuspendReason,
    pub reclaimed_bytes: u64,
}

/// Configuration for [`TabSuspender`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabSuspendConfig {
    /// Idle duration threshold in milliseconds. Tabs idle strictly longer than
    /// this value (`now_ms - last_active_ms > idle_timeout_ms`) are suspended.
    pub idle_timeout_ms: u64,
    /// Total browser memory budget in bytes. When total memory exceeds this
    /// budget, LRU background tabs are suspended until within budget or no
    /// eligible tabs remain.
    pub mem_budget_bytes: u64,
    /// Residual memory footprint retained by a suspended tab (metadata/stub).
    pub suspended_mem_bytes: u64,
}

impl Default for TabSuspendConfig {
    fn default() -> Self {
        Self {
            idle_timeout_ms: 15 * 60 * 1_000,       // 15 minutes
            mem_budget_bytes: 512 * 1024 * 1024,    // 512 MiB
            suspended_mem_bytes: 0,
        }
    }
}

/// Policy engine that decides which idle or memory-heavy background tabs to suspend.
#[derive(Clone, Debug)]
pub struct TabSuspender {
    config: TabSuspendConfig,
    tabs: Vec<TabRecord>,
}

impl Default for TabSuspender {
    fn default() -> Self {
        Self::with_config(TabSuspendConfig::default())
    }
}

impl TabSuspender {
    /// Creates a policy engine with the given idle timeout (ms) and memory budget (bytes).
    pub fn new(idle_timeout_ms: u64, mem_budget_bytes: u64) -> Self {
        Self::with_config(TabSuspendConfig {
            idle_timeout_ms,
            mem_budget_bytes,
            suspended_mem_bytes: 0,
        })
    }

    /// Creates a policy engine with explicit [`TabSuspendConfig`].
    pub fn with_config(config: TabSuspendConfig) -> Self {
        Self {
            config,
            tabs: Vec::new(),
        }
    }

    /// Returns the current configuration.
    #[inline]
    pub const fn config(&self) -> TabSuspendConfig {
        self.config
    }

    /// Updates the policy configuration.
    #[inline]
    pub fn set_config(&mut self, config: TabSuspendConfig) {
        self.config = config;
    }

    /// Inserts a new tab or updates an existing tab with the same `id`.
    pub fn upsert_tab(&mut self, tab: TabRecord) {
        if let Some(existing) = self.tabs.iter_mut().find(|t| t.id == tab.id) {
            *existing = tab;
        } else {
            self.tabs.push(tab);
        }
    }

    /// Removes a tab by `id`, returning its record if found.
    pub fn remove_tab(&mut self, id: u64) -> Option<TabRecord> {
        let idx = self.tabs.iter().position(|t| t.id == id)?;
        Some(self.tabs.swap_remove(idx))
    }

    /// Looks up a tab by `id`.
    pub fn tab(&self, id: u64) -> Option<&TabRecord> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// Returns all tracked tabs.
    #[inline]
    pub fn tabs(&self) -> &[TabRecord] {
        &self.tabs
    }

    /// Activates tab `id` at `now_ms`: demotes any currently active tab to
    /// [`TabState::Background`] (recording `last_active_ms = now_ms`), and marks
    /// `id` as [`TabState::Active`] (waking it if it was suspended).
    pub fn activate_tab(&mut self, id: u64, now_ms: u64) -> bool {
        if !self.tabs.iter().any(|t| t.id == id) {
            return false;
        }
        for t in &mut self.tabs {
            if t.id == id {
                t.state = TabState::Active;
                t.last_active_ms = now_ms;
            } else if t.state == TabState::Active {
                t.state = TabState::Background;
                t.last_active_ms = now_ms;
            }
        }
        true
    }

    /// Restores a suspended tab back to [`TabState::Background`] with `restored_mem_bytes`.
    pub fn wake_tab(&mut self, id: u64, now_ms: u64, restored_mem_bytes: u64) -> bool {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        if t.state == TabState::Suspended {
            t.state = TabState::Background;
        }
        t.last_active_ms = now_ms;
        t.mem_bytes = restored_mem_bytes;
        true
    }

    /// Updates a tab's live memory usage.
    pub fn set_mem_bytes(&mut self, id: u64, mem_bytes: u64) -> bool {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        t.mem_bytes = mem_bytes;
        true
    }

    /// Updates a tab's audio playback flag.
    pub fn set_playing_audio(&mut self, id: u64, playing: bool) -> bool {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        t.playing_audio = playing;
        true
    }

    /// Updates a tab's pinned flag.
    pub fn set_pinned(&mut self, id: u64, pinned: bool) -> bool {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        t.pinned = pinned;
        true
    }

    /// Updates a tab's unsaved-form dirty flag.
    pub fn set_unsaved_form(&mut self, id: u64, dirty: bool) -> bool {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        t.has_unsaved_form = dirty;
        true
    }

    /// Total memory across all tracked tabs (in bytes).
    pub fn total_mem_bytes(&self) -> u64 {
        self.tabs
            .iter()
            .fold(0u64, |acc, t| acc.saturating_add(t.mem_bytes))
    }

    /// Number of tabs currently in [`TabState::Suspended`].
    pub fn suspended_count(&self) -> usize {
        self.tabs
            .iter()
            .filter(|t| t.state == TabState::Suspended)
            .count()
    }

    /// Evaluates suspension policy at timestamp `now_ms`, transitioning chosen
    /// tabs to [`TabState::Suspended`] and returning the list of decisions in
    /// LRU execution order.
    ///
    /// Pass 1: suspends all eligible background tabs whose idle duration
    /// `now_ms.saturating_sub(last_active_ms) > idle_timeout_ms` (oldest first).
    /// Pass 2: while `total_mem_bytes() > mem_budget_bytes`, suspends the
    /// least-recently-used eligible background tab until within budget or no
    /// eligible tabs remain.
    pub fn evaluate(&mut self, now_ms: u64) -> Vec<SuspendDecision> {
        let mut candidates: Vec<usize> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.is_suspendable())
            .map(|(idx, _)| idx)
            .collect();

        // Sort candidates in strict LRU order (oldest `last_active_ms` first,
        // deterministic tie-break by `id`).
        candidates.sort_by_key(|&idx| (self.tabs[idx].last_active_ms, self.tabs[idx].id));

        let mut decisions = Vec::new();
        let mut remaining: Vec<usize> = Vec::with_capacity(candidates.len());

        // Pass 1: Idle timeout expiration.
        for idx in candidates {
            let idle_ms = now_ms.saturating_sub(self.tabs[idx].last_active_ms);
            if idle_ms > self.config.idle_timeout_ms {
                let decision = self.suspend_index(idx, SuspendReason::IdleTimeout);
                decisions.push(decision);
            } else {
                remaining.push(idx);
            }
        }

        // Pass 2: Memory budget enforcement (remaining is already LRU-sorted).
        let mut total_mem = self.total_mem_bytes();
        if total_mem > self.config.mem_budget_bytes {
            for idx in remaining {
                if total_mem <= self.config.mem_budget_bytes {
                    break;
                }
                let decision = self.suspend_index(idx, SuspendReason::MemoryBudget);
                total_mem = total_mem.saturating_sub(decision.reclaimed_bytes);
                decisions.push(decision);
            }
        }

        decisions
    }

    fn suspend_index(&mut self, idx: usize, reason: SuspendReason) -> SuspendDecision {
        let tab = &mut self.tabs[idx];
        let floor = self.config.suspended_mem_bytes.min(tab.mem_bytes);
        let reclaimed = tab.mem_bytes.saturating_sub(floor);
        tab.state = TabState::Suspended;
        tab.mem_bytes = floor;
        SuspendDecision {
            tab_id: tab.id,
            reason,
            reclaimed_bytes: reclaimed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn suspends_idle_background_tabs_in_lru_order() {
        let mut engine = TabSuspender::new(60_000, 1024 * MIB);
        engine.upsert_tab(TabRecord::active(1, 100_000, 100 * MIB));
        engine.upsert_tab(TabRecord::background(2, 30_000, 80 * MIB)); // idle 70s -> suspend (2nd oldest)
        engine.upsert_tab(TabRecord::background(3, 10_000, 50 * MIB)); // idle 90s -> suspend (oldest)
        engine.upsert_tab(TabRecord::background(4, 40_000, 60 * MIB)); // idle 60s == timeout -> keep

        let decisions = engine.evaluate(100_000);
        assert_eq!(
            decisions,
            alloc::vec![
                SuspendDecision {
                    tab_id: 3,
                    reason: SuspendReason::IdleTimeout,
                    reclaimed_bytes: 50 * MIB,
                },
                SuspendDecision {
                    tab_id: 2,
                    reason: SuspendReason::IdleTimeout,
                    reclaimed_bytes: 80 * MIB,
                },
            ]
        );
        assert_eq!(engine.tab(1).unwrap().state, TabState::Active);
        assert_eq!(engine.tab(2).unwrap().state, TabState::Suspended);
        assert_eq!(engine.tab(3).unwrap().state, TabState::Suspended);
        assert_eq!(engine.tab(4).unwrap().state, TabState::Background);
        assert_eq!(engine.suspended_count(), 2);
        assert_eq!(engine.total_mem_bytes(), 160 * MIB);
    }

    #[test]
    fn enforces_memory_budget_via_lru_eviction() {
        let mut engine = TabSuspender::new(600_000, 250 * MIB);
        engine.upsert_tab(TabRecord::active(1, 50_000, 100 * MIB));
        engine.upsert_tab(TabRecord::background(2, 40_000, 100 * MIB)); // newest bg
        engine.upsert_tab(TabRecord::background(3, 20_000, 100 * MIB)); // oldest bg
        engine.upsert_tab(TabRecord::background(4, 30_000, 100 * MIB)); // middle bg
        // Total = 400 MiB, budget = 250 MiB -> must reclaim >= 150 MiB -> suspend tab 3 then tab 4.

        let decisions = engine.evaluate(50_000);
        assert_eq!(decisions.len(), 2);
        assert_eq!(decisions[0].tab_id, 3);
        assert_eq!(decisions[0].reason, SuspendReason::MemoryBudget);
        assert_eq!(decisions[1].tab_id, 4);
        assert_eq!(decisions[1].reason, SuspendReason::MemoryBudget);
        assert_eq!(engine.total_mem_bytes(), 200 * MIB);
        assert_eq!(engine.tab(2).unwrap().state, TabState::Background);
    }

    #[test]
    fn never_suspends_active_pinned_audio_or_dirty_form_tabs() {
        let mut engine = TabSuspender::new(1_000, 50 * MIB);

        let active = TabRecord::active(1, 0, 100 * MIB);
        let mut pinned = TabRecord::background(2, 0, 100 * MIB);
        pinned.pinned = true;
        let mut audio = TabRecord::background(3, 0, 100 * MIB);
        audio.playing_audio = true;
        let mut dirty = TabRecord::background(4, 0, 100 * MIB);
        dirty.has_unsaved_form = true;
        let normal = TabRecord::background(5, 500, 100 * MIB);

        for t in [active, pinned, audio, dirty, normal] {
            engine.upsert_tab(t);
        }

        // At t = 10_000, all tabs are well past idle_timeout and over memory budget,
        // yet ONLY tab 5 may be suspended.
        let decisions = engine.evaluate(10_000);
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].tab_id, 5);
        assert_eq!(engine.tab(1).unwrap().state, TabState::Active);
        assert_eq!(engine.tab(2).unwrap().state, TabState::Background);
        assert_eq!(engine.tab(3).unwrap().state, TabState::Background);
        assert_eq!(engine.tab(4).unwrap().state, TabState::Background);
        assert_eq!(engine.tab(5).unwrap().state, TabState::Suspended);
    }

    #[test]
    fn activate_and_wake_lifecycle() {
        let mut engine = TabSuspender::new(10_000, 500 * MIB);
        engine.upsert_tab(TabRecord::active(1, 1_000, 100 * MIB));
        engine.upsert_tab(TabRecord::background(2, 1_000, 100 * MIB));

        let d = engine.evaluate(20_000);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].tab_id, 2);
        assert_eq!(engine.tab(2).unwrap().state, TabState::Suspended);

        // Activating suspended tab 2 wakes it and demotes tab 1 to Background.
        assert!(engine.activate_tab(2, 25_000));
        assert_eq!(engine.tab(2).unwrap().state, TabState::Active);
        assert_eq!(engine.tab(2).unwrap().last_active_ms, 25_000);
        assert_eq!(engine.tab(1).unwrap().state, TabState::Background);
        assert_eq!(engine.tab(1).unwrap().last_active_ms, 25_000);

        // Now tab 1 is fresh and not suspended at t = 30_000.
        assert!(engine.evaluate(30_000).is_empty());
        // At t = 36_000 (> 10s idle), tab 1 suspends.
        let d2 = engine.evaluate(36_000);
        assert_eq!(d2.len(), 1);
        assert_eq!(d2[0].tab_id, 1);

        // Explicit wake restores memory and moves to Background.
        assert!(engine.wake_tab(1, 40_000, 90 * MIB));
        assert_eq!(engine.tab(1).unwrap().state, TabState::Background);
        assert_eq!(engine.tab(1).unwrap().mem_bytes, 90 * MIB);
    }
}
