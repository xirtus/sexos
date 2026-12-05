// SPDX-License-Identifier: GPL-3.0-only
//! Pressure-driven tiered browser tab memory compactor (`#![no_std]` + `alloc`).
//!
//! Responds to OS [`MemoryPressure`] notifications (`Nominal`, `Warning`, `Critical`)
//! by executing a deterministic three-tier eviction cascade until aggregate RSS
//! falls at or below `target_rss_bytes`:
//!
//! - **L1 ([`EvictionTier::L1Caches`])**: Evicts off-screen decoded image bitmaps
//!   and font glyph caches (shared and per-tab).
//! - **L2 ([`EvictionTier::L2RuntimeAndBfCache`])**: Evicts inactive back-forward
//!   cache (`bfcache`) entries and shrinks JS/CSS runtime caches.
//! - **L3 ([`EvictionTier::L3TabFreezeDiscard`])**: Freezes and, if still above
//!   target RSS, discards non-protected LRU background tabs while strictly
//!   protecting active, pinned, audible, media-playing, and unsaved-form tabs.
//!
//! Every reclamation step records exact bytes reclaimed into a bounded
//! [`EvictionAuditEntry`] log and updates [`CompactorStats`].

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Default bounded capacity of the eviction audit log.
pub const DEFAULT_MAX_AUDIT_ENTRIES: usize = 256;

/// OS memory pressure level delivered to [`TabMemoryCompactor::compact`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemoryPressure {
    /// Normal headroom; only gentle L1 background image trimming if above target RSS.
    Nominal,
    /// Elevated pressure; executes L1 and L2 eviction, never freezing/discarding tabs.
    Warning,
    /// Severe pressure; executes L1 -> L2 -> L3 (freeze then discard) protecting
    /// active, pinned, audible, media, and unsaved-form tabs.
    Critical,
}

/// Eviction tier in the compactor's reclamation cascade.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum EvictionTier {
    /// Off-screen decoded image bitmaps and font glyph caches.
    L1Caches,
    /// Inactive bfcache entries and JS/CSS runtime caches.
    L2RuntimeAndBfCache,
    /// Freezing or discarding non-protected background tabs.
    L3TabFreezeDiscard,
}

/// Specific reclamation action recorded in the eviction audit log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvictionAction {
    EvictOffscreenImages,
    EvictFontGlyphCache,
    EvictBfCache,
    ShrinkJsCache,
    ShrinkCssCache,
    FreezeTab,
    DiscardTab,
}

/// Lifecycle state of a tracked tab in [`TabMemoryCompactor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabLifecycle {
    Active,
    Background,
    Frozen,
    Discarded,
}

/// Per-tab resident memory breakdown and protection metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabMemoryProfile {
    pub tab_id: u64,
    pub last_active_ms: u64,
    pub lifecycle: TabLifecycle,
    pub pinned: bool,
    pub playing_audio: bool,
    pub playing_media: bool,
    pub has_unsaved_form: bool,
    /// L1: off-screen decoded image bitmaps (bytes).
    pub offscreen_image_bytes: u64,
    /// L1: per-tab font glyph cache (bytes).
    pub font_glyph_cache_bytes: u64,
    /// L2: JS bytecode/IC/heap caches (bytes).
    pub js_cache_bytes: u64,
    /// L2: CSS selector/style rule caches (bytes).
    pub css_cache_bytes: u64,
    /// L2: inactive back-forward navigation cache entries (bytes).
    pub bfcache_bytes: u64,
    /// L3: live DOM + JS heap reclaimable by freezing/discarding the tab (bytes).
    pub dom_and_heap_bytes: u64,
    /// Minimal non-reclaimable tab stub metadata retained when discarded (bytes).
    pub stub_bytes: u64,
}

impl TabMemoryProfile {
    /// Creates a new background tab profile with all protection flags off and
    /// zeroed memory buckets.
    pub const fn background(tab_id: u64, last_active_ms: u64) -> Self {
        Self {
            tab_id,
            last_active_ms,
            lifecycle: TabLifecycle::Background,
            pinned: false,
            playing_audio: false,
            playing_media: false,
            has_unsaved_form: false,
            offscreen_image_bytes: 0,
            font_glyph_cache_bytes: 0,
            js_cache_bytes: 0,
            css_cache_bytes: 0,
            bfcache_bytes: 0,
            dom_and_heap_bytes: 0,
            stub_bytes: 0,
        }
    }

    /// Creates a new active tab profile with all protection flags off and
    /// zeroed memory buckets.
    pub const fn active(tab_id: u64, last_active_ms: u64) -> Self {
        Self {
            tab_id,
            last_active_ms,
            lifecycle: TabLifecycle::Active,
            pinned: false,
            playing_audio: false,
            playing_media: false,
            has_unsaved_form: false,
            offscreen_image_bytes: 0,
            font_glyph_cache_bytes: 0,
            js_cache_bytes: 0,
            css_cache_bytes: 0,
            bfcache_bytes: 0,
            dom_and_heap_bytes: 0,
            stub_bytes: 0,
        }
    }

    /// Returns total resident set size (RSS) accounted for this tab in bytes.
    #[inline]
    pub const fn total_rss_bytes(&self) -> u64 {
        self.offscreen_image_bytes
            .saturating_add(self.font_glyph_cache_bytes)
            .saturating_add(self.js_cache_bytes)
            .saturating_add(self.css_cache_bytes)
            .saturating_add(self.bfcache_bytes)
            .saturating_add(self.dom_and_heap_bytes)
            .saturating_add(self.stub_bytes)
    }

    /// Returns `true` if this tab must never be frozen or discarded by L3 eviction.
    #[inline]
    pub const fn is_protected_from_l3(&self) -> bool {
        matches!(self.lifecycle, TabLifecycle::Active)
            || self.pinned
            || self.playing_audio
            || self.playing_media
            || self.has_unsaved_form
    }
}

/// Configuration for [`TabMemoryCompactor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactorConfig {
    /// Target aggregate RSS watermark (bytes) to enforce during compaction.
    pub target_rss_bytes: u64,
    /// Watermark above which [`TabMemoryCompactor::recommend_pressure`] reports `Warning`.
    pub warning_watermark_bytes: u64,
    /// Watermark above which [`TabMemoryCompactor::recommend_pressure`] reports `Critical`.
    pub critical_watermark_bytes: u64,
    /// Percentage (`1..=100`) of JS/CSS cache bytes to shrink per tab under `Warning`.
    pub l2_shrink_percent_warning: u8,
    /// Percentage (`1..=100`) of `dom_and_heap_bytes` reclaimed when freezing a tab
    /// in L3 before falling back to full discard.
    pub l3_freeze_reclaim_percent: u8,
    /// Maximum entries retained in the rolling eviction audit log.
    pub max_audit_entries: usize,
}

impl Default for CompactorConfig {
    fn default() -> Self {
        Self {
            target_rss_bytes: 512 * 1024 * 1024,
            warning_watermark_bytes: 640 * 1024 * 1024,
            critical_watermark_bytes: 768 * 1024 * 1024,
            l2_shrink_percent_warning: 50,
            l3_freeze_reclaim_percent: 50,
            max_audit_entries: DEFAULT_MAX_AUDIT_ENTRIES,
        }
    }
}

/// One entry in the compactor's eviction audit log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvictionAuditEntry {
    pub timestamp_ms: u64,
    pub pressure: MemoryPressure,
    pub tier: EvictionTier,
    pub action: EvictionAction,
    /// `Some(tab_id)` for per-tab evictions, `None` for shared browser caches.
    pub tab_id: Option<u64>,
    pub bytes_reclaimed: u64,
}

/// Summary returned by [`TabMemoryCompactor::compact`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactionReport {
    pub pressure: MemoryPressure,
    pub rss_before_bytes: u64,
    pub rss_after_bytes: u64,
    pub bytes_reclaimed: u64,
    pub l1_reclaimed_bytes: u64,
    pub l2_reclaimed_bytes: u64,
    pub l3_reclaimed_bytes: u64,
    pub tabs_frozen: u32,
    pub tabs_discarded: u32,
    pub protected_tabs_skipped: u32,
    pub target_watermark_met: bool,
    pub actions: Vec<EvictionAuditEntry>,
}

/// Cumulative statistics across all compaction passes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompactorStats {
    pub compaction_runs: u64,
    pub total_bytes_reclaimed: u64,
    pub l1_bytes_reclaimed: u64,
    pub l2_bytes_reclaimed: u64,
    pub l3_bytes_reclaimed: u64,
    pub tabs_frozen: u64,
    pub tabs_discarded: u64,
    pub audit_entries_dropped: u64,
}

/// Pressure-driven tiered tab memory compactor.
#[derive(Clone, Debug)]
pub struct TabMemoryCompactor {
    config: CompactorConfig,
    tabs: Vec<TabMemoryProfile>,
    global_offscreen_image_bytes: u64,
    global_font_glyph_cache_bytes: u64,
    audit_log: VecDeque<EvictionAuditEntry>,
    stats: CompactorStats,
}

impl Default for TabMemoryCompactor {
    fn default() -> Self {
        Self::new(CompactorConfig::default())
    }
}

impl TabMemoryCompactor {
    /// Creates a new compactor with the given [`CompactorConfig`].
    pub fn new(config: CompactorConfig) -> Self {
        Self {
            config,
            tabs: Vec::new(),
            global_offscreen_image_bytes: 0,
            global_font_glyph_cache_bytes: 0,
            audit_log: VecDeque::new(),
            stats: CompactorStats::default(),
        }
    }

    /// Returns the active configuration.
    #[inline]
    pub const fn config(&self) -> CompactorConfig {
        self.config
    }

    /// Updates the compactor configuration.
    #[inline]
    pub fn set_config(&mut self, config: CompactorConfig) {
        self.config = config;
        while self.audit_log.len() > self.config.max_audit_entries {
            self.audit_log.pop_front();
            self.stats.audit_entries_dropped += 1;
        }
    }

    /// Sets shared/global L1 cache footprints (off-screen images & font glyph pool).
    #[inline]
    pub fn set_global_caches(&mut self, offscreen_image_bytes: u64, font_glyph_cache_bytes: u64) {
        self.global_offscreen_image_bytes = offscreen_image_bytes;
        self.global_font_glyph_cache_bytes = font_glyph_cache_bytes;
    }

    /// Inserts or updates a tab memory profile by `tab_id`.
    pub fn upsert_tab(&mut self, profile: TabMemoryProfile) {
        if let Some(existing) = self.tabs.iter_mut().find(|t| t.tab_id == profile.tab_id) {
            *existing = profile;
        } else {
            self.tabs.push(profile);
        }
    }

    /// Removes a tab by `tab_id`, returning its profile if present.
    pub fn remove_tab(&mut self, tab_id: u64) -> Option<TabMemoryProfile> {
        let idx = self.tabs.iter().position(|t| t.tab_id == tab_id)?;
        Some(self.tabs.swap_remove(idx))
    }

    /// Looks up a tab profile by `tab_id`.
    pub fn tab(&self, tab_id: u64) -> Option<&TabMemoryProfile> {
        self.tabs.iter().find(|t| t.tab_id == tab_id)
    }

    /// Returns all tracked tab profiles.
    #[inline]
    pub fn tabs(&self) -> &[TabMemoryProfile] {
        &self.tabs
    }

    /// Returns cumulative compaction statistics.
    #[inline]
    pub const fn stats(&self) -> CompactorStats {
        self.stats
    }

    /// Returns an iterator over the bounded eviction audit log (oldest to newest).
    pub fn audit_log(&self) -> impl Iterator<Item = &EvictionAuditEntry> {
        self.audit_log.iter()
    }

    /// Returns the number of entries currently stored in the audit log.
    #[inline]
    pub fn audit_log_len(&self) -> usize {
        self.audit_log.len()
    }

    /// Computes current aggregate RSS across shared caches and all tracked tabs.
    pub fn total_rss_bytes(&self) -> u64 {
        let mut total = self
            .global_offscreen_image_bytes
            .saturating_add(self.global_font_glyph_cache_bytes);
        for t in &self.tabs {
            total = total.saturating_add(t.total_rss_bytes());
        }
        total
    }

    /// Recommends an OS [`MemoryPressure`] level from current RSS watermarks.
    pub fn recommend_pressure(&self) -> MemoryPressure {
        let rss = self.total_rss_bytes();
        if rss >= self.config.critical_watermark_bytes {
            MemoryPressure::Critical
        } else if rss >= self.config.warning_watermark_bytes {
            MemoryPressure::Warning
        } else {
            MemoryPressure::Nominal
        }
    }

    /// Convenience helper that evaluates [`Self::recommend_pressure`] and compacts accordingly.
    pub fn enforce_watermark(&mut self, now_ms: u64) -> CompactionReport {
        let pressure = self.recommend_pressure();
        self.compact(pressure, now_ms)
    }

    /// Runs a tiered compaction pass for `pressure` at `now_ms`, stopping as
    /// soon as aggregate RSS is at or below `config.target_rss_bytes`.
    pub fn compact(&mut self, pressure: MemoryPressure, now_ms: u64) -> CompactionReport {
        let rss_before = self.total_rss_bytes();
        let target = self.config.target_rss_bytes;
        let mut rss = rss_before;
        let mut actions = Vec::new();
        let mut l1_reclaimed = 0u64;
        let mut l2_reclaimed = 0u64;
        let mut l3_reclaimed = 0u64;
        let mut tabs_frozen = 0u32;
        let mut tabs_discarded = 0u32;
        let mut protected_tabs_skipped = 0u32;

        self.stats.compaction_runs += 1;

        if rss <= target {
            return CompactionReport {
                pressure,
                rss_before_bytes: rss_before,
                rss_after_bytes: rss,
                bytes_reclaimed: 0,
                l1_reclaimed_bytes: 0,
                l2_reclaimed_bytes: 0,
                l3_reclaimed_bytes: 0,
                tabs_frozen: 0,
                tabs_discarded: 0,
                protected_tabs_skipped: 0,
                target_watermark_met: true,
                actions,
            };
        }

        // Order tab indices: non-active tabs LRU first, then active tabs last.
        let ordered_indices = self.tab_indices_lru_order();

        // --- L1: Off-screen decoded image bitmaps & font glyph caches ---
        // Under Nominal, only trim background off-screen image bitmaps gently.
        if pressure == MemoryPressure::Nominal {
            for &idx in &ordered_indices {
                if rss <= target {
                    break;
                }
                if self.tabs[idx].lifecycle == TabLifecycle::Active {
                    continue;
                }
                let img = self.tabs[idx].offscreen_image_bytes;
                if img > 0 {
                    let tab_id = self.tabs[idx].tab_id;
                    self.tabs[idx].offscreen_image_bytes = 0;
                    rss = rss.saturating_sub(img);
                    l1_reclaimed = l1_reclaimed.saturating_add(img);
                    self.record_audit(
                        &mut actions,
                        now_ms,
                        pressure,
                        EvictionTier::L1Caches,
                        EvictionAction::EvictOffscreenImages,
                        Some(tab_id),
                        img,
                    );
                }
            }
        } else {
            // Warning / Critical: evict shared L1 caches first, then per-tab L1 caches.
            if rss > target && self.global_offscreen_image_bytes > 0 {
                let bytes = self.global_offscreen_image_bytes;
                self.global_offscreen_image_bytes = 0;
                rss = rss.saturating_sub(bytes);
                l1_reclaimed = l1_reclaimed.saturating_add(bytes);
                self.record_audit(
                    &mut actions,
                    now_ms,
                    pressure,
                    EvictionTier::L1Caches,
                    EvictionAction::EvictOffscreenImages,
                    None,
                    bytes,
                );
            }
            if rss > target && self.global_font_glyph_cache_bytes > 0 {
                let bytes = self.global_font_glyph_cache_bytes;
                self.global_font_glyph_cache_bytes = 0;
                rss = rss.saturating_sub(bytes);
                l1_reclaimed = l1_reclaimed.saturating_add(bytes);
                self.record_audit(
                    &mut actions,
                    now_ms,
                    pressure,
                    EvictionTier::L1Caches,
                    EvictionAction::EvictFontGlyphCache,
                    None,
                    bytes,
                );
            }

            for &idx in &ordered_indices {
                if rss <= target {
                    break;
                }
                let tab_id = self.tabs[idx].tab_id;
                let img = self.tabs[idx].offscreen_image_bytes;
                if img > 0 {
                    self.tabs[idx].offscreen_image_bytes = 0;
                    rss = rss.saturating_sub(img);
                    l1_reclaimed = l1_reclaimed.saturating_add(img);
                    self.record_audit(
                        &mut actions,
                        now_ms,
                        pressure,
                        EvictionTier::L1Caches,
                        EvictionAction::EvictOffscreenImages,
                        Some(tab_id),
                        img,
                    );
                }
                if rss <= target {
                    break;
                }
                let glyph = self.tabs[idx].font_glyph_cache_bytes;
                if glyph > 0 {
                    self.tabs[idx].font_glyph_cache_bytes = 0;
                    rss = rss.saturating_sub(glyph);
                    l1_reclaimed = l1_reclaimed.saturating_add(glyph);
                    self.record_audit(
                        &mut actions,
                        now_ms,
                        pressure,
                        EvictionTier::L1Caches,
                        EvictionAction::EvictFontGlyphCache,
                        Some(tab_id),
                        glyph,
                    );
                }
            }
        }

        // --- L2: Inactive bfcache entries & JS/CSS runtime caches (Warning & Critical) ---
        if rss > target && pressure >= MemoryPressure::Warning {
            let shrink_pct = if pressure == MemoryPressure::Critical {
                100u64
            } else {
                self.config.l2_shrink_percent_warning.clamp(1, 100) as u64
            };

            // Pass 2a: Evict inactive bfcache entries first (cheapest to drop).
            for &idx in &ordered_indices {
                if rss <= target {
                    break;
                }
                let bf = self.tabs[idx].bfcache_bytes;
                if bf > 0 {
                    let tab_id = self.tabs[idx].tab_id;
                    self.tabs[idx].bfcache_bytes = 0;
                    rss = rss.saturating_sub(bf);
                    l2_reclaimed = l2_reclaimed.saturating_add(bf);
                    self.record_audit(
                        &mut actions,
                        now_ms,
                        pressure,
                        EvictionTier::L2RuntimeAndBfCache,
                        EvictionAction::EvictBfCache,
                        Some(tab_id),
                        bf,
                    );
                }
            }

            // Pass 2b: Shrink JS and CSS caches.
            for &idx in &ordered_indices {
                if rss <= target {
                    break;
                }
                let tab_id = self.tabs[idx].tab_id;
                let js = self.tabs[idx].js_cache_bytes;
                if js > 0 {
                    let reclaim = if shrink_pct >= 100 {
                        js
                    } else {
                        ((js.saturating_mul(shrink_pct)) / 100).max(1).min(js)
                    };
                    self.tabs[idx].js_cache_bytes = js.saturating_sub(reclaim);
                    rss = rss.saturating_sub(reclaim);
                    l2_reclaimed = l2_reclaimed.saturating_add(reclaim);
                    self.record_audit(
                        &mut actions,
                        now_ms,
                        pressure,
                        EvictionTier::L2RuntimeAndBfCache,
                        EvictionAction::ShrinkJsCache,
                        Some(tab_id),
                        reclaim,
                    );
                }
                if rss <= target {
                    break;
                }
                let css = self.tabs[idx].css_cache_bytes;
                if css > 0 {
                    let reclaim = if shrink_pct >= 100 {
                        css
                    } else {
                        ((css.saturating_mul(shrink_pct)) / 100).max(1).min(css)
                    };
                    self.tabs[idx].css_cache_bytes = css.saturating_sub(reclaim);
                    rss = rss.saturating_sub(reclaim);
                    l2_reclaimed = l2_reclaimed.saturating_add(reclaim);
                    self.record_audit(
                        &mut actions,
                        now_ms,
                        pressure,
                        EvictionTier::L2RuntimeAndBfCache,
                        EvictionAction::ShrinkCssCache,
                        Some(tab_id),
                        reclaim,
                    );
                }
            }
        }

        // --- L3: Freeze then discard non-protected background tabs (Critical only) ---
        if rss > target && pressure == MemoryPressure::Critical {
            let freeze_pct = self.config.l3_freeze_reclaim_percent.clamp(1, 100) as u64;

            // Pass 3a: Freeze eligible Background tabs in LRU order.
            for &idx in &ordered_indices {
                if rss <= target {
                    break;
                }
                if self.tabs[idx].is_protected_from_l3() {
                    protected_tabs_skipped = protected_tabs_skipped.saturating_add(1);
                    continue;
                }
                if self.tabs[idx].lifecycle != TabLifecycle::Background {
                    continue;
                }
                let heap = self.tabs[idx].dom_and_heap_bytes;
                let reclaim = if freeze_pct >= 100 {
                    heap
                } else {
                    (heap.saturating_mul(freeze_pct)) / 100
                };
                let tab_id = self.tabs[idx].tab_id;
                self.tabs[idx].lifecycle = TabLifecycle::Frozen;
                self.tabs[idx].dom_and_heap_bytes = heap.saturating_sub(reclaim);
                rss = rss.saturating_sub(reclaim);
                l3_reclaimed = l3_reclaimed.saturating_add(reclaim);
                tabs_frozen = tabs_frozen.saturating_add(1);
                self.record_audit(
                    &mut actions,
                    now_ms,
                    pressure,
                    EvictionTier::L3TabFreezeDiscard,
                    EvictionAction::FreezeTab,
                    Some(tab_id),
                    reclaim,
                );
            }

            // Pass 3b: If still above target RSS, discard Frozen (or remaining eligible) tabs.
            if rss > target {
                for &idx in &ordered_indices {
                    if rss <= target {
                        break;
                    }
                    if self.tabs[idx].is_protected_from_l3() {
                        continue;
                    }
                    if self.tabs[idx].lifecycle == TabLifecycle::Discarded {
                        continue;
                    }
                    let tab_id = self.tabs[idx].tab_id;
                    let reclaim = self.tabs[idx].dom_and_heap_bytes;
                    self.tabs[idx].dom_and_heap_bytes = 0;
                    self.tabs[idx].lifecycle = TabLifecycle::Discarded;
                    rss = rss.saturating_sub(reclaim);
                    l3_reclaimed = l3_reclaimed.saturating_add(reclaim);
                    tabs_discarded = tabs_discarded.saturating_add(1);
                    self.record_audit(
                        &mut actions,
                        now_ms,
                        pressure,
                        EvictionTier::L3TabFreezeDiscard,
                        EvictionAction::DiscardTab,
                        Some(tab_id),
                        reclaim,
                    );
                }
            }
        }

        let bytes_reclaimed = rss_before.saturating_sub(rss);
        self.stats.total_bytes_reclaimed = self
            .stats
            .total_bytes_reclaimed
            .saturating_add(bytes_reclaimed);
        self.stats.l1_bytes_reclaimed = self
            .stats
            .l1_bytes_reclaimed
            .saturating_add(l1_reclaimed);
        self.stats.l2_bytes_reclaimed = self
            .stats
            .l2_bytes_reclaimed
            .saturating_add(l2_reclaimed);
        self.stats.l3_bytes_reclaimed = self
            .stats
            .l3_bytes_reclaimed
            .saturating_add(l3_reclaimed);
        self.stats.tabs_frozen = self.stats.tabs_frozen.saturating_add(tabs_frozen as u64);
        self.stats.tabs_discarded = self
            .stats
            .tabs_discarded
            .saturating_add(tabs_discarded as u64);

        CompactionReport {
            pressure,
            rss_before_bytes: rss_before,
            rss_after_bytes: rss,
            bytes_reclaimed,
            l1_reclaimed_bytes: l1_reclaimed,
            l2_reclaimed_bytes: l2_reclaimed,
            l3_reclaimed_bytes: l3_reclaimed,
            tabs_frozen,
            tabs_discarded,
            protected_tabs_skipped,
            target_watermark_met: rss <= target,
            actions,
        }
    }

    fn tab_indices_lru_order(&self) -> Vec<usize> {
        let mut indices: Vec<usize> = (0..self.tabs.len()).collect();
        indices.sort_by_key(|&i| {
            let t = &self.tabs[i];
            let is_active = matches!(t.lifecycle, TabLifecycle::Active) as u8;
            (is_active, t.last_active_ms, t.tab_id)
        });
        indices
    }

    #[allow(clippy::too_many_arguments)]
    fn record_audit(
        &mut self,
        report_actions: &mut Vec<EvictionAuditEntry>,
        timestamp_ms: u64,
        pressure: MemoryPressure,
        tier: EvictionTier,
        action: EvictionAction,
        tab_id: Option<u64>,
        bytes_reclaimed: u64,
    ) {
        let entry = EvictionAuditEntry {
            timestamp_ms,
            pressure,
            tier,
            action,
            tab_id,
            bytes_reclaimed,
        };
        report_actions.push(entry);
        if self.config.max_audit_entries > 0 {
            if self.audit_log.len() >= self.config.max_audit_entries {
                self.audit_log.pop_front();
                self.stats.audit_entries_dropped += 1;
            }
            self.audit_log.push_back(entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn sample_bg_tab(id: u64, last_active_ms: u64) -> TabMemoryProfile {
        let mut t = TabMemoryProfile::background(id, last_active_ms);
        t.offscreen_image_bytes = 4 * MIB;
        t.font_glyph_cache_bytes = 2 * MIB;
        t.js_cache_bytes = 6 * MIB;
        t.css_cache_bytes = 2 * MIB;
        t.bfcache_bytes = 4 * MIB;
        t.dom_and_heap_bytes = 20 * MIB;
        t.stub_bytes = 1 * MIB;
        t
    }

    #[test]
    fn nominal_pressure_noop_within_target_and_gentle_l1_when_over() {
        let mut compactor = TabMemoryCompactor::new(CompactorConfig {
            target_rss_bytes: 50 * MIB,
            warning_watermark_bytes: 80 * MIB,
            critical_watermark_bytes: 100 * MIB,
            ..CompactorConfig::default()
        });
        compactor.upsert_tab(sample_bg_tab(1, 100)); // 39 MiB total

        let r0 = compactor.compact(MemoryPressure::Nominal, 1_000);
        assert_eq!(r0.bytes_reclaimed, 0);
        assert!(r0.target_watermark_met);
        assert!(r0.actions.is_empty());

        // Add a second tab -> 78 MiB > 50 MiB target. Nominal trims background L1 images only.
        compactor.upsert_tab(sample_bg_tab(2, 200));
        let r1 = compactor.compact(MemoryPressure::Nominal, 2_000);
        assert_eq!(r1.l1_reclaimed_bytes, 8 * MIB);
        assert_eq!(r1.l2_reclaimed_bytes, 0);
        assert_eq!(r1.l3_reclaimed_bytes, 0);
        assert_eq!(r1.bytes_reclaimed, 8 * MIB);
        assert_eq!(compactor.tab(1).unwrap().offscreen_image_bytes, 0);
        assert_eq!(compactor.tab(1).unwrap().font_glyph_cache_bytes, 2 * MIB);
    }

    #[test]
    fn warning_pressure_evicts_l1_and_l2_without_freezing_tabs() {
        let mut compactor = TabMemoryCompactor::new(CompactorConfig {
            target_rss_bytes: 45 * MIB,
            warning_watermark_bytes: 60 * MIB,
            critical_watermark_bytes: 90 * MIB,
            l2_shrink_percent_warning: 50,
            ..CompactorConfig::default()
        });
        compactor.set_global_caches(3 * MIB, 1 * MIB);
        compactor.upsert_tab(sample_bg_tab(1, 100)); // 39 MiB
        compactor.upsert_tab(sample_bg_tab(2, 200)); // 39 MiB
        // Total = 82 MiB (Warning)
        assert_eq!(compactor.recommend_pressure(), MemoryPressure::Warning);

        let report = compactor.enforce_watermark(5_000);
        assert_eq!(report.pressure, MemoryPressure::Warning);
        // L1 global (4 MiB) + L1 tab1 (6 MiB) + L1 tab2 (6 MiB) = 16 MiB -> 66 MiB
        // L2 bfcache tab1 (4 MiB) + tab2 (4 MiB) = 8 MiB -> 58 MiB
        // L2 JS/CSS 50% tab1 (3 + 1 = 4 MiB) + tab2 (3 + 1 = 4 MiB) = 8 MiB -> 50 MiB
        assert_eq!(report.l1_reclaimed_bytes, 16 * MIB);
        assert_eq!(report.l2_reclaimed_bytes, 16 * MIB);
        assert_eq!(report.l3_reclaimed_bytes, 0);
        assert_eq!(report.tabs_frozen, 0);
        assert_eq!(report.tabs_discarded, 0);
        assert_eq!(report.rss_after_bytes, 50 * MIB);
        assert_eq!(report.rss_before_bytes - report.rss_after_bytes, report.bytes_reclaimed);
        assert_eq!(compactor.tab(1).unwrap().lifecycle, TabLifecycle::Background);
        assert_eq!(compactor.tab(2).unwrap().lifecycle, TabLifecycle::Background);
    }

    #[test]
    fn critical_pressure_freezes_and_discards_lru_while_protecting_active_pinned_audible_media() {
        let mut compactor = TabMemoryCompactor::new(CompactorConfig {
            target_rss_bytes: 100 * MIB,
            warning_watermark_bytes: 120 * MIB,
            critical_watermark_bytes: 150 * MIB,
            l3_freeze_reclaim_percent: 50,
            ..CompactorConfig::default()
        });

        // Protected tabs (each has 20 MiB dom_and_heap + 1 MiB stub = 21 MiB after L1/L2)
        let mut active = TabMemoryProfile::active(1, 500);
        active.dom_and_heap_bytes = 25 * MIB;
        active.stub_bytes = 1 * MIB;

        let mut pinned = sample_bg_tab(2, 10);
        pinned.pinned = true;

        let mut audible = sample_bg_tab(3, 20);
        audible.playing_audio = true;

        let mut media = sample_bg_tab(4, 30);
        media.playing_media = true;

        let mut dirty_form = sample_bg_tab(5, 40);
        dirty_form.has_unsaved_form = true;

        // Eligible LRU background tabs
        let bg_oldest = sample_bg_tab(6, 50);
        let bg_newer = sample_bg_tab(7, 60);

        for t in [active, pinned, audible, media, dirty_form, bg_oldest, bg_newer] {
            compactor.upsert_tab(t);
        }

        // Protected residual after L1+L2 = 26 + 4 * 21 = 110 MiB (> 100 MiB target),
        // so both eligible background tabs will be frozen and then discarded, while all
        // 5 protected tabs stay untouched at L3.
        let report = compactor.compact(MemoryPressure::Critical, 10_000);
        assert_eq!(report.pressure, MemoryPressure::Critical);
        assert_eq!(report.tabs_frozen, 2);
        assert_eq!(report.tabs_discarded, 2);
        assert_eq!(report.protected_tabs_skipped, 5);
        assert_eq!(report.l3_reclaimed_bytes, 40 * MIB);
        assert!(!report.target_watermark_met); // Protected tabs + stubs = 112 MiB > 100 MiB

        assert_eq!(compactor.tab(1).unwrap().lifecycle, TabLifecycle::Active);
        assert_eq!(compactor.tab(2).unwrap().lifecycle, TabLifecycle::Background);
        assert_eq!(compactor.tab(3).unwrap().lifecycle, TabLifecycle::Background);
        assert_eq!(compactor.tab(4).unwrap().lifecycle, TabLifecycle::Background);
        assert_eq!(compactor.tab(5).unwrap().lifecycle, TabLifecycle::Background);
        assert_eq!(compactor.tab(6).unwrap().lifecycle, TabLifecycle::Discarded);
        assert_eq!(compactor.tab(7).unwrap().lifecycle, TabLifecycle::Discarded);
        assert_eq!(compactor.tab(6).unwrap().dom_and_heap_bytes, 0);
        assert_eq!(compactor.tab(6).unwrap().stub_bytes, 1 * MIB);

        // Verify exact accounting invariant and audit log ordering.
        assert_eq!(compactor.total_rss_bytes(), report.rss_after_bytes);
        let audit_sum: u64 = report.actions.iter().map(|e| e.bytes_reclaimed).sum();
        assert_eq!(audit_sum, report.bytes_reclaimed);
        assert_eq!(compactor.stats().total_bytes_reclaimed, report.bytes_reclaimed);
    }

    #[test]
    fn critical_stops_at_freeze_when_target_watermark_is_met_and_bounds_audit_log() {
        let mut compactor = TabMemoryCompactor::new(CompactorConfig {
            target_rss_bytes: 32 * MIB,
            warning_watermark_bytes: 40 * MIB,
            critical_watermark_bytes: 50 * MIB,
            l3_freeze_reclaim_percent: 50,
            max_audit_entries: 4,
            ..CompactorConfig::default()
        });

        let mut t1 = TabMemoryProfile::background(10, 100);
        t1.dom_and_heap_bytes = 20 * MIB;
        t1.stub_bytes = 1 * MIB;
        let mut t2 = TabMemoryProfile::background(11, 200);
        t2.dom_and_heap_bytes = 20 * MIB;
        t2.stub_bytes = 1 * MIB;
        let mut t3 = TabMemoryProfile::background(12, 300);
        t3.offscreen_image_bytes = 2 * MIB;
        t3.js_cache_bytes = 2 * MIB;
        t3.css_cache_bytes = 2 * MIB;
        t3.bfcache_bytes = 2 * MIB;
        t3.dom_and_heap_bytes = 20 * MIB;
        t3.stub_bytes = 1 * MIB;

        compactor.upsert_tab(t1);
        compactor.upsert_tab(t2);
        compactor.upsert_tab(t3);

        // Total = 71 MiB -> L1 (2) + L2 (6) = 8 -> 63 MiB
        // Freeze t1 (-10 -> 53), t2 (-10 -> 43), t3 (-10 -> 33) -> still > 32 MiB
        // Discard t1 (-10 -> 23 <= 32 MiB) -> stops before discarding t2/t3!
        let report = compactor.compact(MemoryPressure::Critical, 99_000);
        assert!(report.target_watermark_met);
        assert_eq!(report.tabs_frozen, 3);
        assert_eq!(report.tabs_discarded, 1);
        assert_eq!(compactor.tab(10).unwrap().lifecycle, TabLifecycle::Discarded);
        assert_eq!(compactor.tab(11).unwrap().lifecycle, TabLifecycle::Frozen);
        assert_eq!(compactor.tab(12).unwrap().lifecycle, TabLifecycle::Frozen);
        assert_eq!(compactor.audit_log_len(), 4);
        assert!(compactor.stats().audit_entries_dropped > 0);
    }
}
