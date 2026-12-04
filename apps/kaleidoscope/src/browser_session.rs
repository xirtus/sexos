// SPDX-License-Identifier: GPL-3.0-only
//! Live multi-tab Kaleidoscope browser session orchestrator (`#![no_std]` + `alloc`).
//!
//! Wires `sex-web`'s engines into a single cohesive browser tab/window runtime:
//! - Navigation pre-flight via [`PrivacyShields`] (CNAME-cloaking + direct tracker
//!   check + `Sec-GPC: 1`), [`PagePipeline`] (`DomainBlocker` + `SiteCompatRules`
//!   rewriting/Qupid hints + `AssetCache`).
//! - Active/background tab lifecycle via [`FrameScheduler`] (120/240 Hz active
//!   pacing vs 60 Hz background pacing) and [`TabMemoryCompactor`] pressure
//!   response protecting active, pinned, audible, media-playing, and unsaved-form tabs.
//! - Autofill & Passkey prompt gating via [`AutofillController`] (same-origin,
//!   secure-context HTTPS, user-gesture, and phishing/lookalike enforcement).
//! - PWA installability evaluation & SXUI native-app promotion via [`SxuiAppBridge`].

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use sex_web::{
    evaluate_installability, extract_origin, AutofillController, AutofillError,
    AutofillFillOutcome, AutofillFillRequest, BridgeError, CandidateQueryResult, CompactionReport,
    CompactorConfig, DocumentOutcome, FormFieldDescriptor, FrameReport, FrameScheduler,
    InstallabilityReport, MediaMetadata, MediaPositionState, MediaSessionHub, MemoryPressure,
    PagePipeline, PlaybackState, PrivacyShields, PwaWindowDescriptor, RequestAction,
    ResolvedSiteCompat, ShieldLevel, ShieldRequestDecision, SxuiAppBridge, TabLifecycle,
    TabMemoryCompactor, TabMemoryProfile, WebAppManifest, YtVideoInfo, DEFAULT_CACHE_BUDGET_BYTES,
    DEFAULT_REFRESH_HZ, MIN_REFRESH_HZ,
};

/// Default refresh rate (Hz) used when the browser window is backgrounded.
pub const BACKGROUND_REFRESH_HZ: u16 = MIN_REFRESH_HZ;

/// Live runtime state tracked for each open tab inside [`BrowserSession`].
#[derive(Clone, Debug)]
pub struct BrowserTabState {
    pub tab_id: u64,
    pub url: String,
    pub origin: Option<String>,
    pub title: String,
    pub pinned: bool,
    pub playing_audio: bool,
    pub playing_media: bool,
    pub has_unsaved_form: bool,
    pub lifecycle: TabLifecycle,
    pub last_active_ms: u64,
    /// Native media metadata extracted by [`PagePipeline`] (e.g. YouTube/SPA video).
    pub native_media: Option<YtVideoInfo>,
    /// Whether `SiteCompatRules` flagged the current navigation as Qupid-handoff ready.
    pub qupid_handoff_ready: bool,
    /// Installed SXUI PWA app ID if this tab was promoted to a native app window.
    pub pwa_app_id: Option<String>,
}

impl BrowserTabState {
    fn new(tab_id: u64, initial_url: &str, active: bool, now_ms: u64) -> Self {
        let origin = extract_origin(initial_url);
        Self {
            tab_id,
            url: initial_url.to_string(),
            origin,
            title: String::new(),
            pinned: false,
            playing_audio: false,
            playing_media: false,
            has_unsaved_form: false,
            lifecycle: if active {
                TabLifecycle::Active
            } else {
                TabLifecycle::Background
            },
            last_active_ms: now_ms,
            native_media: None,
            qupid_handoff_ready: false,
            pwa_app_id: None,
        }
    }

    /// Returns `true` if this tab must never be frozen or discarded under memory pressure.
    #[inline]
    pub const fn is_protected(&self) -> bool {
        matches!(self.lifecycle, TabLifecycle::Active)
            || self.pinned
            || self.playing_audio
            || self.playing_media
            || self.has_unsaved_form
    }
}

/// Why a navigation or subresource request was blocked during pre-flight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavigationBlockReason {
    /// Blocked directly by [`PrivacyShields`] tracker rules.
    DirectTracker,
    /// Blocked by [`PrivacyShields`] after unwrapping a first-party CNAME cloak.
    CnameCloak {
        request_host: String,
        cloaked_target: String,
    },
    /// Blocked by [`PagePipeline`]'s [`sex_web::DomainBlocker`].
    DomainBlocker,
}

/// Decision returned by [`BrowserSession::preflight_navigation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavigationPreflight {
    /// Request was blocked before any network I/O.
    Blocked {
        url: String,
        reason: NavigationBlockReason,
    },
    /// Fresh cached response served from [`PagePipeline`]'s asset cache.
    CacheHit {
        url: String,
        content_type: String,
        body: Rc<[u8]>,
        compat: Option<ResolvedSiteCompat>,
        headers: Vec<(String, String)>,
    },
    /// Stale cached response with an `ETag`; issue conditional `If-None-Match`.
    Revalidate {
        url: String,
        if_none_match: String,
        compat: Option<ResolvedSiteCompat>,
        headers: Vec<(String, String)>,
    },
    /// Proceed with network fetch using canonicalized/rewritten `url`, `compat` hints,
    /// and privacy headers (such as `Sec-GPC: 1`).
    Fetch {
        url: String,
        compat: Option<ResolvedSiteCompat>,
        headers: Vec<(String, String)>,
    },
}

impl NavigationPreflight {
    #[inline]
    pub const fn is_blocked(&self) -> bool {
        matches!(self, Self::Blocked { .. })
    }

    pub fn effective_url(&self) -> Option<&str> {
        match self {
            Self::Blocked { .. } => None,
            Self::CacheHit { url, .. }
            | Self::Revalidate { url, .. }
            | Self::Fetch { url, .. } => Some(url.as_str()),
        }
    }

    pub fn headers(&self) -> &[(String, String)] {
        match self {
            Self::Blocked { .. } => &[],
            Self::CacheHit { headers, .. }
            | Self::Revalidate { headers, .. }
            | Self::Fetch { headers, .. } => headers.as_slice(),
        }
    }
}

/// Errors returned when promoting a tab to a native SXUI PWA window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PwaPromotionError {
    TabNotFound,
    NotInstallable(InstallabilityReport),
    Bridge(BridgeError),
}

impl From<BridgeError> for PwaPromotionError {
    fn from(err: BridgeError) -> Self {
        Self::Bridge(err)
    }
}

/// Successful result of promoting an installable tab into an SXUI native app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PwaPromotionOutcome {
    pub app_id: String,
    pub descriptor: PwaWindowDescriptor,
    pub report: InstallabilityReport,
}

/// Cohesive multi-tab Kaleidoscope browser session runtime.
pub struct BrowserSession {
    pipeline: PagePipeline,
    scheduler: FrameScheduler,
    compactor: TabMemoryCompactor,
    shields: PrivacyShields,
    autofill: AutofillController,
    media_hub: MediaSessionHub,
    sxui_bridge: SxuiAppBridge,
    tabs: Vec<BrowserTabState>,
    active_tab_id: Option<u64>,
    active_refresh_hz: u16,
    background_refresh_hz: u16,
    window_foreground: bool,
    next_tab_id: u64,
}

impl Default for BrowserSession {
    fn default() -> Self {
        Self::new(DEFAULT_REFRESH_HZ, ShieldLevel::Standard, [0x5Au8; 32])
    }
}

impl BrowserSession {
    /// Creates a live [`BrowserSession`] with the given active refresh rate
    /// (e.g. `120` or `240` Hz), [`ShieldLevel`], and per-session privacy secret.
    pub fn new(
        active_refresh_hz: u16,
        shield_level: ShieldLevel,
        session_secret: [u8; 32],
    ) -> Self {
        Self::with_compactor_config(
            active_refresh_hz,
            shield_level,
            session_secret,
            CompactorConfig::default(),
        )
    }

    /// Creates a [`BrowserSession`] with an explicit [`CompactorConfig`].
    pub fn with_compactor_config(
        active_refresh_hz: u16,
        shield_level: ShieldLevel,
        session_secret: [u8; 32],
        compactor_config: CompactorConfig,
    ) -> Self {
        let scheduler = FrameScheduler::new(active_refresh_hz);
        let clamped_hz = scheduler.refresh_hz();
        Self {
            pipeline: PagePipeline::new(DEFAULT_CACHE_BUDGET_BYTES),
            scheduler,
            compactor: TabMemoryCompactor::new(compactor_config),
            shields: PrivacyShields::new(shield_level, session_secret),
            autofill: AutofillController::new(),
            media_hub: MediaSessionHub::new(),
            sxui_bridge: SxuiAppBridge::new(),
            tabs: Vec::new(),
            active_tab_id: None,
            active_refresh_hz: clamped_hz,
            background_refresh_hz: BACKGROUND_REFRESH_HZ,
            window_foreground: true,
            next_tab_id: 1,
        }
    }

    // --- Engine accessors ---

    #[inline]
    pub const fn pipeline(&self) -> &PagePipeline {
        &self.pipeline
    }

    #[inline]
    pub fn pipeline_mut(&mut self) -> &mut PagePipeline {
        &mut self.pipeline
    }

    #[inline]
    pub const fn scheduler(&self) -> &FrameScheduler {
        &self.scheduler
    }

    #[inline]
    pub fn scheduler_mut(&mut self) -> &mut FrameScheduler {
        &mut self.scheduler
    }

    #[inline]
    pub const fn compactor(&self) -> &TabMemoryCompactor {
        &self.compactor
    }

    #[inline]
    pub fn compactor_mut(&mut self) -> &mut TabMemoryCompactor {
        &mut self.compactor
    }

    #[inline]
    pub const fn shields(&self) -> &PrivacyShields {
        &self.shields
    }

    #[inline]
    pub fn shields_mut(&mut self) -> &mut PrivacyShields {
        &mut self.shields
    }

    #[inline]
    pub const fn autofill(&self) -> &AutofillController {
        &self.autofill
    }

    #[inline]
    pub fn autofill_mut(&mut self) -> &mut AutofillController {
        &mut self.autofill
    }

    #[inline]
    pub const fn media_hub(&self) -> &MediaSessionHub {
        &self.media_hub
    }

    #[inline]
    pub fn media_hub_mut(&mut self) -> &mut MediaSessionHub {
        &mut self.media_hub
    }

    #[inline]
    pub const fn sxui_bridge(&self) -> &SxuiAppBridge {
        &self.sxui_bridge
    }

    #[inline]
    pub fn sxui_bridge_mut(&mut self) -> &mut SxuiAppBridge {
        &mut self.sxui_bridge
    }

    // --- Tab lifecycle & pacing ---

    #[inline]
    pub const fn active_tab_id(&self) -> Option<u64> {
        self.active_tab_id
    }

    #[inline]
    pub fn tabs(&self) -> &[BrowserTabState] {
        &self.tabs
    }

    pub fn tab(&self, tab_id: u64) -> Option<&BrowserTabState> {
        self.tabs.iter().find(|t| t.tab_id == tab_id)
    }

    pub fn tab_mut(&mut self, tab_id: u64) -> Option<&mut BrowserTabState> {
        self.tabs.iter_mut().find(|t| t.tab_id == tab_id)
    }

    /// Opens a new tab, registering its memory profile in [`TabMemoryCompactor`].
    /// If `make_active` is `true` (or no tab is active yet), activates the new tab.
    pub fn open_tab(&mut self, initial_url: &str, make_active: bool, now_ms: u64) -> u64 {
        let tab_id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.wrapping_add(1);
        let will_be_active = make_active || self.active_tab_id.is_none();

        if will_be_active {
            for existing in &mut self.tabs {
                if existing.lifecycle == TabLifecycle::Active {
                    existing.lifecycle = TabLifecycle::Background;
                }
            }
            self.active_tab_id = Some(tab_id);
        }

        let state = BrowserTabState::new(tab_id, initial_url, will_be_active, now_ms);
        let profile = if will_be_active {
            TabMemoryProfile::active(tab_id, now_ms)
        } else {
            TabMemoryProfile::background(tab_id, now_ms)
        };
        self.tabs.push(state);
        self.compactor.upsert_tab(profile);
        self.sync_compactor_metadata();
        self.sync_scheduler_pacing();
        tab_id
    }

    /// Activates `tab_id`, moving any previously active tab to `Background` and
    /// ensuring the frame scheduler runs at the configured high-refresh rate.
    pub fn activate_tab(&mut self, tab_id: u64, now_ms: u64) -> bool {
        if !self.tabs.iter().any(|t| t.tab_id == tab_id) {
            return false;
        }
        for tab in &mut self.tabs {
            if tab.tab_id == tab_id {
                tab.lifecycle = TabLifecycle::Active;
                tab.last_active_ms = now_ms;
            } else if tab.lifecycle == TabLifecycle::Active {
                tab.lifecycle = TabLifecycle::Background;
            }
        }
        self.active_tab_id = Some(tab_id);
        self.sync_compactor_metadata();
        self.sync_scheduler_pacing();
        true
    }

    /// Closes `tab_id`, unregistering it from [`MediaSessionHub`] and
    /// [`TabMemoryCompactor`], and promoting the next tab if it was active.
    pub fn close_tab(&mut self, tab_id: u64) -> bool {
        let Some(pos) = self.tabs.iter().position(|t| t.tab_id == tab_id) else {
            return false;
        };
        self.tabs.remove(pos);
        self.media_hub.unregister_tab(tab_id);
        self.compactor.remove_tab(tab_id);

        if self.active_tab_id == Some(tab_id) {
            self.active_tab_id = self.tabs.last().map(|t| t.tab_id);
            if let Some(next_id) = self.active_tab_id {
                if let Some(next_tab) = self.tab_mut(next_id) {
                    next_tab.lifecycle = TabLifecycle::Active;
                }
            }
        }
        self.sync_compactor_metadata();
        self.sync_scheduler_pacing();
        true
    }

    /// Updates whether the Kaleidoscope window is in the foreground.
    ///
    /// Foreground windows pace [`FrameScheduler`] at `active_refresh_hz` (e.g.
    /// 120/240 Hz); backgrounded windows throttle to `background_refresh_hz` (60 Hz).
    pub fn set_window_foreground(&mut self, foreground: bool) -> u16 {
        self.window_foreground = foreground;
        self.sync_scheduler_pacing()
    }

    /// Configures the active foreground refresh rate (e.g. `120` or `240` Hz).
    pub fn set_active_refresh_hz(&mut self, hz: u16) -> u16 {
        self.active_refresh_hz = sex_web::clamp_refresh_hz(hz);
        self.sync_scheduler_pacing()
    }

    fn sync_scheduler_pacing(&mut self) -> u16 {
        let target_hz = if self.window_foreground && self.active_tab_id.is_some() {
            self.active_refresh_hz
        } else {
            self.background_refresh_hz
        };
        self.scheduler.set_refresh_hz(target_hz)
    }

    /// Executes one full frame cycle on [`FrameScheduler`] at the active pacing rate.
    pub fn tick_frame(&mut self, now_us: u64, work_us: u64) -> FrameReport {
        let _frame_id = self.scheduler.begin_frame(now_us);
        let step = work_us / 4;
        let _ = self.scheduler.run_input_phase(now_us, step);
        self.scheduler.record_timers_and_microtasks(step);
        self.scheduler.finish_animation_frames(0, step);
        self.scheduler
            .record_style_layout_paint(work_us.saturating_sub(step * 3));
        let t_end = now_us.saturating_add(work_us);
        self.scheduler
            .end_frame(t_end)
            .expect("frame was started by begin_frame")
    }

    /// Pins or unpins a tab (pinned tabs are protected from L3 freeze/discard).
    pub fn set_tab_pinned(&mut self, tab_id: u64, pinned: bool) -> bool {
        let Some(tab) = self.tab_mut(tab_id) else {
            return false;
        };
        tab.pinned = pinned;
        self.sync_compactor_metadata();
        true
    }

    /// Marks whether a tab currently holds unsaved form input (protected from L3 eviction).
    pub fn set_tab_unsaved_form(&mut self, tab_id: u64, has_unsaved_form: bool) -> bool {
        let Some(tab) = self.tab_mut(tab_id) else {
            return false;
        };
        tab.has_unsaved_form = has_unsaved_form;
        self.sync_compactor_metadata();
        true
    }

    /// Updates resident memory accounting for `tab_id` while preserving its
    /// authoritative lifecycle & protection flags from [`BrowserTabState`].
    pub fn update_tab_memory(&mut self, tab_id: u64, mut profile: TabMemoryProfile) -> bool {
        let Some(tab) = self.tab(tab_id) else {
            return false;
        };
        profile.tab_id = tab_id;
        profile.lifecycle = tab.lifecycle;
        profile.last_active_ms = tab.last_active_ms;
        profile.pinned = tab.pinned;
        profile.playing_audio = tab.playing_audio;
        profile.playing_media = tab.playing_media;
        profile.has_unsaved_form = tab.has_unsaved_form;
        self.compactor.upsert_tab(profile);
        true
    }

    /// Updates a tab's media playback state in [`MediaSessionHub`] and synchronizes
    /// audible/media protection flags in [`TabMemoryCompactor`].
    pub fn set_tab_media_playback(
        &mut self,
        tab_id: u64,
        state: PlaybackState,
        position: Option<MediaPositionState>,
        metadata: Option<MediaMetadata>,
        now_ms: u64,
    ) -> bool {
        if !self.tabs.iter().any(|t| t.tab_id == tab_id) {
            return false;
        }
        {
            let session = self.media_hub.get_or_create_session(tab_id);
            if let Some(meta) = metadata {
                session.set_metadata(Some(meta));
            }
            if let Some(pos) = position {
                let _ = session.set_position_state(Some(pos));
            }
        }
        self.media_hub.set_tab_playback_state(tab_id, state, now_ms);

        let is_playing = state == PlaybackState::Playing;
        if let Some(tab) = self.tab_mut(tab_id) {
            tab.playing_audio = is_playing;
            tab.playing_media = is_playing;
        }
        self.sync_compactor_metadata();
        true
    }

    /// Synchronizes live tab lifecycle & protection flags into [`TabMemoryCompactor`].
    fn sync_compactor_metadata(&mut self) {
        for tab in &self.tabs {
            let mut profile = self
                .compactor
                .tab(tab.tab_id)
                .copied()
                .unwrap_or_else(|| TabMemoryProfile::background(tab.tab_id, tab.last_active_ms));
            profile.lifecycle = tab.lifecycle;
            profile.last_active_ms = tab.last_active_ms;
            profile.pinned = tab.pinned;
            profile.playing_audio = tab.playing_audio;
            profile.playing_media = tab.playing_media;
            profile.has_unsaved_form = tab.has_unsaved_form;
            self.compactor.upsert_tab(profile);
        }
    }

    /// Responds to an OS [`MemoryPressure`] notification via [`TabMemoryCompactor`],
    /// protecting active, pinned, audible, media-playing, and unsaved-form tabs,
    /// and syncing resulting `Frozen`/`Discarded` states back into [`BrowserTabState`].
    pub fn handle_memory_pressure(
        &mut self,
        pressure: MemoryPressure,
        now_ms: u64,
    ) -> CompactionReport {
        self.sync_compactor_metadata();
        let report = self.compactor.compact(pressure, now_ms);
        for tab in &mut self.tabs {
            if let Some(profile) = self.compactor.tab(tab.tab_id) {
                tab.lifecycle = profile.lifecycle;
            }
        }
        report
    }

    // --- Navigation pre-flight & document commit ---

    /// Runs the unified navigation/subresource pre-flight check:
    /// 1. [`PrivacyShields::check_request_with_cname`] (direct trackers + CNAME-cloaking unwrap).
    /// 2. [`PagePipeline::before_request`] (`DomainBlocker` + `SiteCompatRules` + `AssetCache`).
    /// 3. [`PrivacyShields::apply_privacy_headers`] (`Sec-GPC: 1`).
    pub fn preflight_navigation(
        &mut self,
        tab_id: u64,
        target_url: &str,
        cname_chain: &[&str],
        now_ms: u64,
    ) -> NavigationPreflight {
        let page_url = self
            .tab(tab_id)
            .map(|t| t.url.clone())
            .filter(|u| !u.is_empty());

        match self
            .shields
            .check_request_with_cname(target_url, cname_chain, page_url.as_deref())
        {
            ShieldRequestDecision::BlockedTracker => {
                return NavigationPreflight::Blocked {
                    url: target_url.to_string(),
                    reason: NavigationBlockReason::DirectTracker,
                };
            }
            ShieldRequestDecision::BlockedCnameCloak {
                request_host,
                cloaked_target,
            } => {
                return NavigationPreflight::Blocked {
                    url: target_url.to_string(),
                    reason: NavigationBlockReason::CnameCloak {
                        request_host,
                        cloaked_target,
                    },
                };
            }
            ShieldRequestDecision::Allow | ShieldRequestDecision::AllowByException => {}
        }

        let action = self
            .pipeline
            .before_request(page_url.as_deref(), target_url, now_ms);

        match action {
            RequestAction::Block => NavigationPreflight::Blocked {
                url: target_url.to_string(),
                reason: NavigationBlockReason::DomainBlocker,
            },
            RequestAction::CacheHit {
                url,
                content_type,
                body,
                compat,
            } => {
                let mut headers = Vec::new();
                self.shields.apply_privacy_headers(&url, &mut headers);
                if let Some(tab) = self.tab_mut(tab_id) {
                    tab.qupid_handoff_ready =
                        compat.as_ref().is_some_and(|c| c.qupid_handoff_ready);
                }
                NavigationPreflight::CacheHit {
                    url,
                    content_type,
                    body,
                    compat,
                    headers,
                }
            }
            RequestAction::Revalidate {
                url,
                if_none_match,
                compat,
            } => {
                let mut headers = Vec::new();
                self.shields.apply_privacy_headers(&url, &mut headers);
                if let Some(tab) = self.tab_mut(tab_id) {
                    tab.qupid_handoff_ready =
                        compat.as_ref().is_some_and(|c| c.qupid_handoff_ready);
                }
                NavigationPreflight::Revalidate {
                    url,
                    if_none_match,
                    compat,
                    headers,
                }
            }
            RequestAction::Fetch { url, compat } => {
                let mut headers = Vec::new();
                self.shields.apply_privacy_headers(&url, &mut headers);
                if let Some(tab) = self.tab_mut(tab_id) {
                    tab.qupid_handoff_ready =
                        compat.as_ref().is_some_and(|c| c.qupid_handoff_ready);
                }
                NavigationPreflight::Fetch {
                    url,
                    compat,
                    headers,
                }
            }
        }
    }

    /// Commits a fetched HTML document into `tab_id` through [`PagePipeline::process_document`].
    ///
    /// When [`DocumentOutcome::NativeMedia`] is detected (e.g. YouTube watch page),
    /// the extracted [`YtVideoInfo`] is stored on the tab and mirrored into
    /// [`MediaSessionHub`] so 1-Click Cinema Mode can hand it off to Qupid.
    pub fn commit_document(
        &mut self,
        tab_id: u64,
        url: &str,
        html: &str,
        prefer_reader: bool,
        now_ms: u64,
    ) -> Option<DocumentOutcome> {
        if !self.tabs.iter().any(|t| t.tab_id == tab_id) {
            return None;
        }
        let outcome = self.pipeline.process_document(url, html, prefer_reader);

        match &outcome {
            DocumentOutcome::NativeMedia(info) => {
                if let Some(tab) = self.tab_mut(tab_id) {
                    tab.url = url.to_string();
                    tab.origin = extract_origin(url);
                    tab.title = info.title.clone();
                    tab.native_media = Some(info.clone());
                    tab.qupid_handoff_ready = true;
                }
                let session = self.media_hub.get_or_create_session(tab_id);
                session.set_metadata(Some(MediaMetadata::new(
                    info.title.clone(),
                    info.author.clone(),
                    String::new(),
                    Vec::new(),
                )));
                let dur_ms = if info.is_live {
                    sex_web::LIVE_DURATION_MS
                } else {
                    info.duration_secs.saturating_mul(1_000)
                };
                if dur_ms > 0 {
                    if let Ok(pos) = MediaPositionState::new(
                        dur_ms,
                        0,
                        sex_web::NORMAL_PLAYBACK_RATE_MILLI,
                        now_ms,
                    ) {
                        let _ = session.set_position_state(Some(pos));
                    }
                }
            }
            DocumentOutcome::Reader(article) => {
                if let Some(tab) = self.tab_mut(tab_id) {
                    tab.url = url.to_string();
                    tab.origin = extract_origin(url);
                    tab.title = article.title.clone();
                    tab.native_media = None;
                }
            }
            DocumentOutcome::Standard(page) => {
                if let Some(tab) = self.tab_mut(tab_id) {
                    tab.url = page.url.clone();
                    tab.origin = extract_origin(&page.url);
                    tab.title = page.title.clone().unwrap_or_default();
                    tab.native_media = None;
                    tab.qupid_handoff_ready = page
                        .compat
                        .as_ref()
                        .is_some_and(|c| c.qupid_handoff_ready);
                }
            }
        }

        Some(outcome)
    }

    // --- Autofill & Passkey gating ---

    /// Queries ranked Chastity/Passkey autofill candidates for a focused field in `tab_id`.
    /// Enforces same-origin, HTTPS secure context, visible field, and phishing checks.
    pub fn query_autofill_for_tab(
        &mut self,
        tab_id: u64,
        field: &FormFieldDescriptor,
    ) -> Result<CandidateQueryResult, AutofillError> {
        let top_origin = self
            .tab(tab_id)
            .and_then(|t| t.origin.clone())
            .ok_or(AutofillError::InvalidOrigin)?;
        self.autofill.query_candidates(&top_origin, field)
    }

    /// Executes a password/username fill for `tab_id` after enforcing same-origin,
    /// HTTPS secure context, explicit user gesture, and phishing warning acknowledgment.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_password_for_tab(
        &mut self,
        tab_id: u64,
        field: FormFieldDescriptor,
        credential_id: &str,
        user_gesture: bool,
        acknowledged_warning: bool,
        now_ms: u64,
    ) -> Result<AutofillFillOutcome, AutofillError> {
        let top_origin = self
            .tab(tab_id)
            .and_then(|t| t.origin.clone())
            .ok_or(AutofillError::InvalidOrigin)?;
        let req = AutofillFillRequest {
            top_level_origin: top_origin,
            field,
            user_gesture,
            user_verified: false,
            acknowledged_warning,
            now_ms,
        };
        self.autofill.fill_password(&req, credential_id)
    }

    /// Executes a Conditional-UI Passkey selection for `tab_id` with same-origin,
    /// HTTPS, user-gesture, user-verification, and phishing checks.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_passkey_for_tab(
        &mut self,
        tab_id: u64,
        field: FormFieldDescriptor,
        rp_id: &str,
        credential_id: &[u8],
        user_gesture: bool,
        user_verified: bool,
        acknowledged_warning: bool,
        now_ms: u64,
    ) -> Result<AutofillFillOutcome, AutofillError> {
        let top_origin = self
            .tab(tab_id)
            .and_then(|t| t.origin.clone())
            .ok_or(AutofillError::InvalidOrigin)?;
        let req = AutofillFillRequest {
            top_level_origin: top_origin,
            field,
            user_gesture,
            user_verified,
            acknowledged_warning,
            now_ms,
        };
        self.autofill.fill_passkey(&req, rp_id, credential_id)
    }

    // --- PWA installability & SXUI native-app promotion ---

    /// Evaluates whether the current document in `tab_id` meets W3C/Kaleidoscope
    /// PWA installability criteria.
    pub fn evaluate_tab_pwa_installability(
        &self,
        tab_id: u64,
        manifest: &WebAppManifest,
        manifest_url: &str,
        service_worker_ready: bool,
    ) -> Option<InstallabilityReport> {
        let tab = self.tab(tab_id)?;
        Some(evaluate_installability(
            manifest,
            manifest_url,
            &tab.url,
            service_worker_ready,
        ))
    }

    /// Promotes an installable tab into a native SexOS SXUI app window via [`SxuiAppBridge`].
    pub fn promote_tab_to_sxui_app(
        &mut self,
        tab_id: u64,
        manifest: &WebAppManifest,
        manifest_url: &str,
        service_worker_ready: bool,
        icon_target_px: u32,
        dpi_scale: f32,
    ) -> Result<PwaPromotionOutcome, PwaPromotionError> {
        let document_url = self
            .tab(tab_id)
            .map(|t| t.url.clone())
            .ok_or(PwaPromotionError::TabNotFound)?;

        let report = evaluate_installability(
            manifest,
            manifest_url,
            &document_url,
            service_worker_ready,
        );
        if !report.installable {
            return Err(PwaPromotionError::NotInstallable(report));
        }

        let descriptor = SxuiAppBridge::build_window_descriptor(
            manifest,
            manifest_url,
            &document_url,
            icon_target_px,
            dpi_scale,
        )?;
        let app_id = self.sxui_bridge.install_app(descriptor.clone())?;
        if let Some(tab) = self.tab_mut(tab_id) {
            tab.pwa_app_id = Some(app_id.clone());
        }
        Ok(PwaPromotionOutcome {
            app_id,
            descriptor,
            report,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use sex_web::{
        DisplayMode, FormFieldKind, IconPurpose, IconSize, ManifestIcon, PasswordCredential,
        PhishingWarning, SxuiChromeStyle, SEC_GPC_HEADER_NAME, SEC_GPC_HEADER_VALUE,
    };

    fn test_session(hz: u16) -> BrowserSession {
        BrowserSession::new(hz, ShieldLevel::Standard, [0x42; 32])
    }

    #[test]
    fn tracker_and_cname_cloaked_navigation_are_blocked_and_gpc_attached() {
        let mut session = test_session(240);
        let tab = session.open_tab("https://shop.example/home", true, 1_000);

        // Direct tracker blocked immediately.
        let direct = session.preflight_navigation(
            tab,
            "https://www.google-analytics.com/collect?v=2",
            &[],
            1_010,
        );
        assert_eq!(
            direct,
            NavigationPreflight::Blocked {
                url: "https://www.google-analytics.com/collect?v=2".to_string(),
                reason: NavigationBlockReason::DirectTracker,
            }
        );

        // First-party subdomain CNAME-cloaked to a tracker is unwrapped and blocked.
        let cloaked = session.preflight_navigation(
            tab,
            "https://metrics.shop.example/t.js",
            &["shop.eulerian.net"],
            1_020,
        );
        assert!(matches!(
            cloaked,
            NavigationPreflight::Blocked {
                reason: NavigationBlockReason::CnameCloak { ref cloaked_target, .. },
                ..
            } if cloaked_target == "shop.eulerian.net"
        ));

        // Clean YouTube short link passes shields, is rewritten by SiteCompatRules,
        // strips tracking params, marks Qupid handoff ready, and attaches Sec-GPC: 1.
        let allowed = session.preflight_navigation(
            tab,
            "https://youtu.be/dQw4w9WgXcQ?si=track123",
            &[],
            1_030,
        );
        assert!(!allowed.is_blocked());
        assert_eq!(
            allowed.effective_url(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        assert!(allowed
            .headers()
            .iter()
            .any(|(k, v)| k == SEC_GPC_HEADER_NAME && v == SEC_GPC_HEADER_VALUE));
        assert!(session.tab(tab).unwrap().qupid_handoff_ready);
    }

    #[test]
    fn memory_pressure_compaction_preserves_audible_pinned_and_active_tabs() {
        let cfg = CompactorConfig {
            target_rss_bytes: 120 * 1024 * 1024,
            warning_watermark_bytes: 160 * 1024 * 1024,
            critical_watermark_bytes: 200 * 1024 * 1024,
            l2_shrink_percent_warning: 50,
            l3_freeze_reclaim_percent: 50,
            max_audit_entries: 64,
        };
        let mut session =
            BrowserSession::with_compactor_config(240, ShieldLevel::Standard, [0x11; 32], cfg);

        let idle_bg = session.open_tab("https://idle.example", true, 100);
        let audible_bg = session.open_tab("https://music.example", false, 200);
        let pinned_bg = session.open_tab("https://mail.example", false, 300);
        let active = session.open_tab("https://docs.example", true, 400);

        session.set_tab_pinned(pinned_bg, true);
        session.set_tab_media_playback(audible_bg, PlaybackState::Playing, None, None, 410);

        for (id, heap_mb) in [
            (idle_bg, 90u64),
            (audible_bg, 60),
            (pinned_bg, 40),
            (active, 50),
        ] {
            let mut prof = TabMemoryProfile::background(id, 100);
            prof.offscreen_image_bytes = 4 * 1024 * 1024;
            prof.js_cache_bytes = 4 * 1024 * 1024;
            prof.dom_and_heap_bytes = heap_mb * 1024 * 1024;
            prof.stub_bytes = 256 * 1024;
            assert!(session.update_tab_memory(id, prof));
        }

        let report = session.handle_memory_pressure(MemoryPressure::Critical, 500);
        assert!(report.bytes_reclaimed > 0);
        assert!(report.tabs_frozen > 0 || report.tabs_discarded > 0);

        // Idle background tab was frozen/discarded to reclaim RAM.
        assert!(matches!(
            session.tab(idle_bg).unwrap().lifecycle,
            TabLifecycle::Frozen | TabLifecycle::Discarded
        ));
        // Audible, pinned, and active tabs are strictly preserved!
        assert_eq!(
            session.tab(audible_bg).unwrap().lifecycle,
            TabLifecycle::Background
        );
        assert_eq!(
            session.tab(pinned_bg).unwrap().lifecycle,
            TabLifecycle::Background
        );
        assert_eq!(session.tab(active).unwrap().lifecycle, TabLifecycle::Active);
    }

    #[test]
    fn autofill_refuses_phishing_cross_origin_insecure_and_missing_gesture() {
        let mut session = test_session(120);
        session
            .autofill_mut()
            .add_password(PasswordCredential {
                id: "cred-1".to_string(),
                origin: "https://paypal.com".to_string(),
                username: "alice@example.com".to_string(),
                password: "super-secret-password".to_string(),
                display_name: "PayPal".to_string(),
                totp_code: None,
                last_used_ms: 1_000,
                use_count: 5,
                pinned: true,
            })
            .unwrap();

        // 1. Cross-origin iframe refused.
        let tab = session.open_tab("https://paypal.com/login", true, 100);
        let cross_frame = FormFieldDescriptor::visible(
            "pw",
            FormFieldKind::Password,
            "https://evil-frame.example",
        );
        assert!(matches!(
            session.fill_password_for_tab(tab, cross_frame, "cred-1", true, false, 200),
            Err(AutofillError::CrossOriginFrame { .. })
        ));

        // 2. Cross-origin form action refused.
        let mut cross_action =
            FormFieldDescriptor::visible("pw", FormFieldKind::Password, "https://paypal.com");
        cross_action.form_action_origin = Some("https://phish-collect.example".to_string());
        assert!(matches!(
            session.fill_password_for_tab(tab, cross_action, "cred-1", true, false, 210),
            Err(AutofillError::CrossOriginFormAction { .. })
        ));

        // 3. Missing user gesture refused.
        let valid_field =
            FormFieldDescriptor::visible("pw", FormFieldKind::Password, "https://paypal.com");
        assert_eq!(
            session.fill_password_for_tab(tab, valid_field.clone(), "cred-1", false, false, 220),
            Err(AutofillError::UserGestureRequired)
        );

        // 4. Insecure HTTP origin refused.
        let http_tab = session.open_tab("http://paypal.com/login", false, 230);
        let http_field =
            FormFieldDescriptor::visible("pw", FormFieldKind::Password, "http://paypal.com");
        assert_eq!(
            session.query_autofill_for_tab(http_tab, &http_field),
            Err(AutofillError::InsecureContext)
        );

        // 5. Punycode/lookalike phishing host triggers unacknowledged warning refusal.
        let phish_tab = session.open_tab("https://xn--pypal-4ve.com/login", false, 240);
        let phish_field = FormFieldDescriptor::visible(
            "pw",
            FormFieldKind::Password,
            "https://xn--pypal-4ve.com",
        );
        let query = session
            .query_autofill_for_tab(phish_tab, &phish_field)
            .unwrap();
        assert!(query
            .warnings
            .iter()
            .any(|w| matches!(w, PhishingWarning::PunycodeLabel { .. })));
        assert!(matches!(
            session.fill_password_for_tab(phish_tab, phish_field, "cred-1", true, false, 250),
            Err(AutofillError::PhishingWarningUnacknowledged(_))
        ));

        // 6. Legitimate same-origin HTTPS + explicit user gesture succeeds.
        let ok = session
            .fill_password_for_tab(tab, valid_field, "cred-1", true, false, 260)
            .unwrap();
        assert_eq!(
            ok,
            AutofillFillOutcome::FilledText {
                field_id: "pw".to_string(),
                value: "super-secret-password".to_string(),
                credential_id: "cred-1".to_string(),
            }
        );
    }

    #[test]
    fn frame_scheduler_paces_240hz_active_and_60hz_background() {
        let mut session = test_session(240);
        let _tab = session.open_tab("https://app.example", true, 100);
        assert_eq!(session.scheduler().refresh_hz(), 240);

        let active_report = session.tick_frame(1_000, 2_000);
        assert_eq!(active_report.refresh_hz, 240);
        assert!(!active_report.janky);

        // Backgrounding throttles to 60 Hz; foregrounding restores 240 Hz.
        assert_eq!(session.set_window_foreground(false), 60);
        assert_eq!(session.scheduler().refresh_hz(), 60);
        assert_eq!(session.set_window_foreground(true), 240);
        assert_eq!(session.set_active_refresh_hz(120), 120);
        assert_eq!(session.scheduler().refresh_hz(), 120);
    }

    #[test]
    fn pwa_installability_and_sxui_native_app_promotion() {
        let mut session = test_session(240);
        let tab = session.open_tab("https://notes.sexos.dev/app", true, 100);

        let manifest = WebAppManifest {
            name: Some("SexOS Notes".to_string()),
            short_name: Some("Notes".to_string()),
            description: Some("Fast native-feeling notes PWA".to_string()),
            id: Some("/app".to_string()),
            start_url: Some("/app".to_string()),
            scope: Some("/".to_string()),
            display: DisplayMode::Standalone,
            display_override: Vec::new(),
            theme_color: Some("#F43F5E".to_string()),
            background_color: Some("#0D1017".to_string()),
            icons: vec![ManifestIcon {
                src: "/icons/icon-512.png".to_string(),
                sizes: vec![IconSize::Fixed {
                    width: 512,
                    height: 512,
                }],
                mime_type: Some("image/png".to_string()),
                purpose: vec![IconPurpose::Maskable],
            }],
            shortcuts: Vec::new(),
        };

        // Missing Service Worker rejects promotion cleanly.
        let err = session
            .promote_tab_to_sxui_app(
                tab,
                &manifest,
                "https://notes.sexos.dev/manifest.json",
                false,
                64,
                2.0,
            )
            .unwrap_err();
        assert!(matches!(err, PwaPromotionError::NotInstallable(_)));

        // With Service Worker ready, promotes to SXUI AppTitlebar window.
        let outcome = session
            .promote_tab_to_sxui_app(
                tab,
                &manifest,
                "https://notes.sexos.dev/manifest.json",
                true,
                64,
                2.0,
            )
            .unwrap();
        assert_eq!(outcome.descriptor.chrome_style, SxuiChromeStyle::AppTitlebar);
        assert!(outcome.descriptor.collar_profile.pku_isolated);
        assert_eq!(
            session.tab(tab).unwrap().pwa_app_id.as_deref(),
            Some(outcome.app_id.as_str())
        );
        assert!(session.sxui_bridge().get_app(&outcome.app_id).is_some());
    }
}
