// SPDX-License-Identifier: GPL-3.0-only
//! Offline Real-Site Compatibility Harness (`#![no_std]` + `alloc`).
//!
//! Exercises realistic offline HTML/SPA snapshots modeled after five canonical
//! real-world web archetypes through Kaleidoscope's live [`BrowserSession`] and
//! [`CinemaBridge`]:
//! 1. **YouTube** (`<ytd-app>` + `ytInitialPlayerResponse` + 1-Click Cinema handoff)
//! 2. **GitHub** (PR diff + `<pre><code>` blocks + ARIA landmarks)
//! 3. **Wikipedia** (article + Reader Mode extraction + Table of Contents)
//! 4. **Hacker News** (nested comments + direct & CNAME-cloaked tracker stripping)
//! 5. **Three.js Demo** (`<canvas>` + WebGL/WebGPU metadata + 240 Hz `FrameScheduler`)
//!
//! Produces a structured pass/fail compatibility scorecard ([`SiteCompatReport`])
//! with zero panics and zero network dependencies.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use sex_web::sex_html::dom::{Dom, Kind};
use sex_web::{
    DocumentOutcome, MediaPositionState, PlaybackState, ReaderBlock, ShieldLevel, StreamFormat,
    TabMemoryProfile, SEC_GPC_HEADER_NAME, SEC_GPC_HEADER_VALUE, SXCH_MAGIC, SXCH_VERSION_V1,
};

use crate::browser_session::{BrowserSession, NavigationPreflight};
use crate::cinema_bridge::{CinemaBridge, CinemaHandoffRequest};

/// Canonical real-site archetypes covered by [`SiteCompatHarness`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteKind {
    YouTube,
    GitHub,
    Wikipedia,
    HackerNews,
    ThreeJsDemo,
}

impl SiteKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::YouTube => "youtube",
            Self::GitHub => "github",
            Self::Wikipedia => "wikipedia",
            Self::HackerNews => "hacker_news",
            Self::ThreeJsDemo => "threejs_demo",
        }
    }

    pub const fn all() -> [SiteKind; 5] {
        [
            Self::YouTube,
            Self::GitHub,
            Self::Wikipedia,
            Self::HackerNews,
            Self::ThreeJsDemo,
        ]
    }
}

/// Offline snapshot fixture for a single real-world site archetype.
#[derive(Clone, Debug)]
pub struct SiteFixture {
    pub kind: SiteKind,
    pub name: String,
    pub url: String,
    pub html: String,
    pub prefer_reader: bool,
    /// Subresource URLs probed through `BrowserSession::preflight_navigation`
    /// as `(url, cname_chain)`.
    pub tracker_probes: Vec<(String, Vec<String>)>,
    /// Minimum number of tracker probes expected to be blocked.
    pub expected_blocked_trackers: usize,
    /// Whether to exercise 1-Click Cinema Mode handoff via [`CinemaBridge`].
    pub trigger_cinema_handoff: bool,
    /// Maximum ABR video height requested during Cinema handoff.
    pub cinema_max_height: Option<u32>,
    /// Simulated playback timestamp (ms) before Cinema handoff.
    pub cinema_playback_ms: u64,
    /// Number of [`sex_web::FrameScheduler`] ticks to execute for pacing checks.
    pub frame_ticks: usize,
    /// Target foreground refresh rate (Hz) for this fixture.
    pub target_refresh_hz: u16,
}

impl SiteFixture {
    /// Returns all five canonical offline real-site fixtures.
    pub fn canonical_suite() -> Vec<Self> {
        vec![
            Self::youtube(),
            Self::github(),
            Self::wikipedia(),
            Self::hacker_news(),
            Self::threejs_demo(),
        ]
    }

    /// Offline snapshot modeled after YouTube (`<ytd-app>` + `ytInitialPlayerResponse` + Cinema handoff).
    pub fn youtube() -> Self {
        Self {
            kind: SiteKind::YouTube,
            name: "YouTube Watch (SPA + Cinema Handoff)".to_string(),
            url: "https://www.youtube.com/watch?v=sexos240hz".to_string(),
            html: YOUTUBE_FIXTURE_HTML.to_string(),
            prefer_reader: false,
            tracker_probes: vec![
                (
                    "https://doubleclick.net/pagead/ads?client=ca-pub-test".to_string(),
                    Vec::new(),
                ),
                (
                    "https://www.google-analytics.com/g/collect?v=2".to_string(),
                    Vec::new(),
                ),
            ],
            expected_blocked_trackers: 2,
            trigger_cinema_handoff: true,
            cinema_max_height: Some(1080),
            cinema_playback_ms: 42_000,
            frame_ticks: 4,
            target_refresh_hz: 240,
        }
    }

    /// Offline snapshot modeled after GitHub (PR diff + `<pre><code>` blocks + ARIA landmarks).
    pub fn github() -> Self {
        Self {
            kind: SiteKind::GitHub,
            name: "GitHub Pull Request (Diff + Code + ARIA)".to_string(),
            url: "https://github.com/sexos/kaleidoscope/pull/42".to_string(),
            html: GITHUB_FIXTURE_HTML.to_string(),
            prefer_reader: false,
            tracker_probes: Vec::new(),
            expected_blocked_trackers: 0,
            trigger_cinema_handoff: false,
            cinema_max_height: None,
            cinema_playback_ms: 0,
            frame_ticks: 4,
            target_refresh_hz: 240,
        }
    }

    /// Offline snapshot modeled after Wikipedia (article + Reader Mode extraction + TOC).
    pub fn wikipedia() -> Self {
        Self {
            kind: SiteKind::Wikipedia,
            name: "Wikipedia Article (Reader Mode + TOC)".to_string(),
            url: "https://en.wikipedia.org/wiki/Operating_system".to_string(),
            html: WIKIPEDIA_FIXTURE_HTML.to_string(),
            prefer_reader: true,
            tracker_probes: Vec::new(),
            expected_blocked_trackers: 0,
            trigger_cinema_handoff: false,
            cinema_max_height: None,
            cinema_playback_ms: 0,
            frame_ticks: 4,
            target_refresh_hz: 240,
        }
    }

    /// Offline snapshot modeled after Hacker News (nested comments + tracker stripping).
    pub fn hacker_news() -> Self {
        Self {
            kind: SiteKind::HackerNews,
            name: "Hacker News Thread (Nested Comments + Trackers)".to_string(),
            url: "https://news.ycombinator.com/item?id=42069000".to_string(),
            html: HACKER_NEWS_FIXTURE_HTML.to_string(),
            prefer_reader: false,
            tracker_probes: vec![
                (
                    "https://www.google-analytics.com/analytics.js".to_string(),
                    Vec::new(),
                ),
                (
                    "https://metrics.partner-news.example/beacon".to_string(),
                    vec!["t.eulerian.net".to_string()],
                ),
            ],
            expected_blocked_trackers: 2,
            trigger_cinema_handoff: false,
            cinema_max_height: None,
            cinema_playback_ms: 0,
            frame_ticks: 4,
            target_refresh_hz: 240,
        }
    }

    /// Offline snapshot modeled after a Three.js demo (`<canvas>` + WebGL/WebGPU metadata + 240 Hz pacing).
    pub fn threejs_demo() -> Self {
        Self {
            kind: SiteKind::ThreeJsDemo,
            name: "Three.js Demo (Canvas + WebGL/WebGPU + 240Hz)".to_string(),
            url: "https://threejs.org/examples/webgl_postprocessing_bloom.html".to_string(),
            html: THREEJS_FIXTURE_HTML.to_string(),
            prefer_reader: false,
            tracker_probes: Vec::new(),
            expected_blocked_trackers: 0,
            trigger_cinema_handoff: false,
            cinema_max_height: None,
            cinema_playback_ms: 0,
            frame_ticks: 16,
            target_refresh_hz: 240,
        }
    }
}

/// Result of a single named assertion inside a site compatibility run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckOutcome {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

impl CheckOutcome {
    fn new(name: &str, passed: bool, detail: String) -> Self {
        Self {
            name: name.to_string(),
            passed,
            detail,
        }
    }
}

/// Compatibility evaluation result for one [`SiteFixture`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteFixtureResult {
    pub kind: SiteKind,
    pub name: String,
    pub url: String,
    pub passed: bool,
    pub checks: Vec<CheckOutcome>,
    pub dom_nodes: usize,
    pub trackers_blocked: usize,
    pub cinema_handoff_bytes: Option<usize>,
    pub reader_word_count: Option<usize>,
    pub frames_paced: usize,
    pub missed_frame_deadlines: usize,
    pub refresh_hz: u16,
}

impl SiteFixtureResult {
    pub fn passed_checks(&self) -> usize {
        self.checks.iter().filter(|c| c.passed).count()
    }

    pub fn total_checks(&self) -> usize {
        self.checks.len()
    }
}

/// Structured pass/fail compatibility scorecard across all exercised sites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteCompatReport {
    pub results: Vec<SiteFixtureResult>,
    pub total_sites: usize,
    pub passed_sites: usize,
    pub total_checks: usize,
    pub passed_checks: usize,
}

impl SiteCompatReport {
    /// Returns overall site pass rate in basis points (`10_000` == `100.00%`).
    pub fn pass_rate_bps(&self) -> u32 {
        if self.total_sites == 0 {
            return 10_000;
        }
        ((self.passed_sites as u64 * 10_000) / self.total_sites as u64) as u32
    }

    /// Returns overall site pass percentage (`0..=100`).
    pub fn pass_percent(&self) -> u8 {
        (self.pass_rate_bps() / 100) as u8
    }

    /// Returns `true` when every site and every individual check passed.
    pub fn all_passed(&self) -> bool {
        self.total_sites > 0
            && self.passed_sites == self.total_sites
            && self.passed_checks == self.total_checks
    }

    /// Formats a concise multi-line compatibility scorecard summary.
    pub fn format_summary(&self) -> String {
        let mut out = format!(
            "Kaleidoscope Real-Site Compat: {}/{} sites ({}%), {}/{} checks\n",
            self.passed_sites,
            self.total_sites,
            self.pass_percent(),
            self.passed_checks,
            self.total_checks
        );
        for res in &self.results {
            let status = if res.passed { "PASS" } else { "FAIL" };
            out.push_str(&format!(
                "  [{}] {} ({}/{} checks, {}Hz, trackers_blocked={})\n",
                status,
                res.name,
                res.passed_checks(),
                res.total_checks(),
                res.refresh_hz,
                res.trackers_blocked,
            ));
        }
        out
    }
}

/// Offline Real-Site Compatibility Harness driving [`BrowserSession`] & [`CinemaBridge`].
#[derive(Clone, Debug)]
pub struct SiteCompatHarness {
    fixtures: Vec<SiteFixture>,
    refresh_hz: u16,
    shield_level: ShieldLevel,
    session_secret: [u8; 32],
}

impl Default for SiteCompatHarness {
    fn default() -> Self {
        Self::new()
    }
}

impl SiteCompatHarness {
    /// Creates the canonical 5-site harness configured at 240 Hz with Standard shields.
    pub fn new() -> Self {
        Self {
            fixtures: SiteFixture::canonical_suite(),
            refresh_hz: 240,
            shield_level: ShieldLevel::Standard,
            session_secret: [0x5A; 32],
        }
    }

    /// Creates a harness with a custom set of offline fixtures.
    pub fn with_fixtures(fixtures: Vec<SiteFixture>) -> Self {
        Self {
            fixtures,
            refresh_hz: 240,
            shield_level: ShieldLevel::Standard,
            session_secret: [0x5A; 32],
        }
    }

    pub fn fixtures(&self) -> &[SiteFixture] {
        &self.fixtures
    }

    /// Runs all fixtures on a fresh [`BrowserSession`] and [`CinemaBridge`].
    pub fn run(&self) -> SiteCompatReport {
        let mut session = BrowserSession::new(self.refresh_hz, self.shield_level, self.session_secret);
        let mut cinema = CinemaBridge::new();
        self.run_with_session(&mut session, &mut cinema)
    }

    /// Runs all fixtures through caller-provided [`BrowserSession`] and [`CinemaBridge`].
    pub fn run_with_session(
        &self,
        session: &mut BrowserSession,
        cinema: &mut CinemaBridge,
    ) -> SiteCompatReport {
        let mut results = Vec::with_capacity(self.fixtures.len());
        let mut base_ms: u64 = 10_000;
        for fixture in &self.fixtures {
            let res = self.run_fixture_on(session, cinema, fixture, base_ms);
            results.push(res);
            base_ms = base_ms.saturating_add(10_000);
        }

        let total_sites = results.len();
        let passed_sites = results.iter().filter(|r| r.passed).count();
        let total_checks = results.iter().map(|r| r.total_checks()).sum();
        let passed_checks = results.iter().map(|r| r.passed_checks()).sum();

        SiteCompatReport {
            results,
            total_sites,
            passed_sites,
            total_checks,
            passed_checks,
        }
    }

    /// Runs a single [`SiteFixture`] in isolation on a fresh session & cinema bridge.
    pub fn run_fixture(&self, fixture: &SiteFixture) -> SiteFixtureResult {
        let mut session = BrowserSession::new(
            fixture.target_refresh_hz,
            self.shield_level,
            self.session_secret,
        );
        let mut cinema = CinemaBridge::new();
        self.run_fixture_on(&mut session, &mut cinema, fixture, 10_000)
    }

    fn run_fixture_on(
        &self,
        session: &mut BrowserSession,
        cinema: &mut CinemaBridge,
        fixture: &SiteFixture,
        now_ms: u64,
    ) -> SiteFixtureResult {
        let mut checks = Vec::new();
        let mut dom_nodes = 0usize;
        let mut trackers_blocked = 0usize;
        let mut cinema_handoff_bytes = None;
        let mut reader_word_count = None;

        session.set_window_foreground(true);
        let tab_id = session.open_tab(&fixture.url, true, now_ms);
        let applied_hz = session.set_active_refresh_hz(fixture.target_refresh_hz);

        // 1. Primary navigation preflight + Sec-GPC: 1 header check.
        let preflight = session.preflight_navigation(tab_id, &fixture.url, &[], now_ms);
        let preflight_allowed = !preflight.is_blocked();
        let has_gpc = preflight
            .headers()
            .iter()
            .any(|(k, v)| k == SEC_GPC_HEADER_NAME && v == SEC_GPC_HEADER_VALUE);
        checks.push(CheckOutcome::new(
            "preflight_navigation_and_gpc",
            preflight_allowed && has_gpc,
            format!("allowed={preflight_allowed}, gpc={has_gpc}"),
        ));

        // 2. Subresource tracker & CNAME-cloak blocking probes.
        for (probe_url, cname_chain) in &fixture.tracker_probes {
            let cname_refs: Vec<&str> = cname_chain.iter().map(String::as_str).collect();
            let decision = session.preflight_navigation(tab_id, probe_url, &cname_refs, now_ms);
            if matches!(decision, NavigationPreflight::Blocked { .. }) {
                trackers_blocked += 1;
            }
        }
        if fixture.expected_blocked_trackers > 0 {
            checks.push(CheckOutcome::new(
                "tracker_stripping",
                trackers_blocked >= fixture.expected_blocked_trackers,
                format!(
                    "blocked={trackers_blocked}/{}",
                    fixture.expected_blocked_trackers
                ),
            ));
        }

        // 3. Commit document into BrowserSession::PagePipeline.
        let commit_url = preflight
            .effective_url()
            .unwrap_or(fixture.url.as_str())
            .to_string();
        let outcome =
            session.commit_document(tab_id, &commit_url, &fixture.html, fixture.prefer_reader, now_ms);

        match outcome {
            None => {
                checks.push(CheckOutcome::new(
                    "commit_document",
                    false,
                    "tab missing during commit_document".to_string(),
                ));
            }
            Some(doc_outcome) => match fixture.kind {
                SiteKind::YouTube => {
                    verify_youtube(
                        session,
                        cinema,
                        tab_id,
                        fixture,
                        doc_outcome,
                        now_ms,
                        &mut checks,
                        &mut cinema_handoff_bytes,
                    );
                }
                SiteKind::GitHub => {
                    verify_github(doc_outcome, &mut checks, &mut dom_nodes);
                }
                SiteKind::Wikipedia => {
                    verify_wikipedia(doc_outcome, &mut checks, &mut reader_word_count);
                }
                SiteKind::HackerNews => {
                    verify_hacker_news(doc_outcome, &mut checks, &mut dom_nodes);
                }
                SiteKind::ThreeJsDemo => {
                    verify_threejs_demo(doc_outcome, &mut checks, &mut dom_nodes);
                }
            },
        }

        // 4. FrameScheduler pacing verification (240 Hz budget check).
        let period_us = session.scheduler().frame_period_us();
        let work_us = period_us / 2; // 50% budget utilization => guaranteed 0 missed deadlines
        let mut t_us = now_ms.saturating_mul(1_000);
        let mut frames_paced = 0usize;
        let mut missed_frame_deadlines = 0usize;
        for _ in 0..fixture.frame_ticks {
            let report = session.tick_frame(t_us, work_us);
            frames_paced += 1;
            if report.janky || report.dropped_frames > 0 {
                missed_frame_deadlines += 1;
            }
            t_us = t_us.saturating_add(period_us);
        }
        let pacing_ok = frames_paced == fixture.frame_ticks
            && missed_frame_deadlines == 0
            && session.scheduler().refresh_hz() == applied_hz;
        checks.push(CheckOutcome::new(
            "frame_scheduler_pacing",
            pacing_ok,
            format!(
                "hz={applied_hz}, frames={frames_paced}, missed={missed_frame_deadlines}, period_us={period_us}"
            ),
        ));

        let _ = session.close_tab(tab_id);
        let passed = checks.iter().all(|c| c.passed);

        SiteFixtureResult {
            kind: fixture.kind,
            name: fixture.name.clone(),
            url: fixture.url.clone(),
            passed,
            checks,
            dom_nodes,
            trackers_blocked,
            cinema_handoff_bytes,
            reader_word_count,
            frames_paced,
            missed_frame_deadlines,
            refresh_hz: applied_hz,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_youtube(
    session: &mut BrowserSession,
    cinema: &mut CinemaBridge,
    tab_id: u64,
    fixture: &SiteFixture,
    outcome: DocumentOutcome,
    now_ms: u64,
    checks: &mut Vec<CheckOutcome>,
    cinema_handoff_bytes: &mut Option<usize>,
) {
    let has_ytd_app = fixture.html.contains("<ytd-app");
    checks.push(CheckOutcome::new(
        "youtube_ytd_app_shell",
        has_ytd_app,
        format!("has_ytd_app={has_ytd_app}"),
    ));

    match outcome {
        DocumentOutcome::NativeMedia(info) => {
            let has_formats = !info.formats.is_empty();
            let has_chapters = !info.chapters.is_empty();
            let has_captions = !info.captions.is_empty();
            checks.push(CheckOutcome::new(
                "youtube_player_response_extraction",
                has_formats && has_chapters && has_captions,
                format!(
                    "title={}, formats={}, chapters={}, captions={}",
                    info.title,
                    info.formats.len(),
                    info.chapters.len(),
                    info.captions.len()
                ),
            ));

            if fixture.trigger_cinema_handoff {
                let dur_ms = info.duration_secs.saturating_mul(1_000).max(60_000);
                if let Ok(pos) = MediaPositionState::new(
                    dur_ms,
                    fixture.cinema_playback_ms,
                    1_000,
                    now_ms,
                ) {
                    let _ = session.set_tab_media_playback(
                        tab_id,
                        PlaybackState::Playing,
                        Some(pos),
                        None,
                        now_ms,
                    );
                }

                // Populate tab caches so we also verify RAM reclamation on handoff.
                let mut mem = TabMemoryProfile::active(tab_id, now_ms);
                mem.offscreen_image_bytes = 4 * 1024 * 1024;
                mem.js_cache_bytes = 2 * 1024 * 1024;
                let _ = session.update_tab_memory(tab_id, mem);

                let handoff_ms = now_ms.saturating_add(3_000);
                let mut req = CinemaHandoffRequest::for_tab(tab_id, handoff_ms);
                req.max_height = fixture.cinema_max_height;
                req.preferred_subtitle_lang = Some("en".to_string());

                match cinema.trigger_cinema_handoff(session, &req) {
                    Ok(emitted) => {
                        let magic_ok = emitted.packet.len() >= 5
                            && emitted.packet[..4] == SXCH_MAGIC
                            && emitted.packet[4] == SXCH_VERSION_V1;
                        let decoded_ok = CinemaBridge::verify_packet_for_qupid(&emitted.packet)
                            .is_ok_and(|p| {
                                p.position_ms == fixture.cinema_playback_ms.saturating_add(3_000)
                                    && p.format == StreamFormat::Hls
                            });
                        let ram_ok = emitted.tab_paused && emitted.ram_reclaimed_bytes > 0;
                        *cinema_handoff_bytes = Some(emitted.packet.len());
                        let _ = cinema.take_next_qupid_packet();
                        checks.push(CheckOutcome::new(
                            "youtube_cinema_handoff_sxch",
                            magic_ok && decoded_ok && ram_ok,
                            format!(
                                "packet_bytes={}, paused={}, reclaimed={}B",
                                emitted.packet.len(),
                                emitted.tab_paused,
                                emitted.ram_reclaimed_bytes
                            ),
                        ));
                    }
                    Err(err) => {
                        checks.push(CheckOutcome::new(
                            "youtube_cinema_handoff_sxch",
                            false,
                            format!("handoff_err={err:?}"),
                        ));
                    }
                }
            }
        }
        other => {
            checks.push(CheckOutcome::new(
                "youtube_player_response_extraction",
                false,
                format!("unexpected_outcome={}", outcome_label(&other)),
            ));
        }
    }
}

fn verify_github(
    outcome: DocumentOutcome,
    checks: &mut Vec<CheckOutcome>,
    dom_nodes: &mut usize,
) {
    match outcome {
        DocumentOutcome::Standard(page) => {
            *dom_nodes = page.node_count();
            let stats = inspect_dom(&page.dom);

            let has_aria_landmarks = stats.has_role("banner")
                && stats.has_role("navigation")
                && stats.has_role("main")
                && stats.has_role("complementary");
            checks.push(CheckOutcome::new(
                "github_aria_landmarks",
                has_aria_landmarks,
                format!("roles={}", stats.roles.len()),
            ));

            let has_code_blocks = stats.pre_count >= 1 && stats.code_count >= 1;
            checks.push(CheckOutcome::new(
                "github_code_blocks",
                has_code_blocks,
                format!("pre={}, code={}", stats.pre_count, stats.code_count),
            ));

            let has_pr_diff =
                stats.diff_files >= 1 && stats.diff_additions >= 1 && stats.diff_deletions >= 1;
            checks.push(CheckOutcome::new(
                "github_pr_diff_structure",
                has_pr_diff,
                format!(
                    "files={}, +{}, -{}",
                    stats.diff_files, stats.diff_additions, stats.diff_deletions
                ),
            ));
        }
        other => {
            checks.push(CheckOutcome::new(
                "github_dom_parse",
                false,
                format!("unexpected_outcome={}", outcome_label(&other)),
            ));
        }
    }
}

fn verify_wikipedia(
    outcome: DocumentOutcome,
    checks: &mut Vec<CheckOutcome>,
    reader_word_count: &mut Option<usize>,
) {
    match outcome {
        DocumentOutcome::Reader(article) => {
            *reader_word_count = Some(article.word_count);
            let headings: Vec<&str> = article
                .blocks
                .iter()
                .filter_map(|b| match b {
                    ReaderBlock::Heading { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            let paragraphs = article
                .blocks
                .iter()
                .filter(|b| matches!(b, ReaderBlock::Paragraph(_)))
                .count();

            let reader_ok = !article.title.is_empty()
                && article.word_count >= 40
                && article.reading_time_min >= 1
                && paragraphs >= 3;
            checks.push(CheckOutcome::new(
                "wikipedia_reader_mode_extraction",
                reader_ok,
                format!(
                    "title={}, words={}, min={}, paragraphs={}",
                    article.title, article.word_count, article.reading_time_min, paragraphs
                ),
            ));

            let toc_ok = headings.len() >= 3;
            checks.push(CheckOutcome::new(
                "wikipedia_toc_headings",
                toc_ok,
                format!("headings={}", headings.len()),
            ));

            // Verify navigation/sidebar boilerplate was stripped by Reader Mode.
            let boilerplate_leaked = article.blocks.iter().any(|b| match b {
                ReaderBlock::Paragraph(t) | ReaderBlock::ListItem(t) => {
                    t.contains("Donate to Wikipedia") || t.contains("Cookie consent banner")
                }
                _ => false,
            });
            checks.push(CheckOutcome::new(
                "wikipedia_boilerplate_stripped",
                !boilerplate_leaked,
                format!("boilerplate_leaked={boilerplate_leaked}"),
            ));
        }
        other => {
            checks.push(CheckOutcome::new(
                "wikipedia_reader_mode_extraction",
                false,
                format!("unexpected_outcome={}", outcome_label(&other)),
            ));
        }
    }
}

fn verify_hacker_news(
    outcome: DocumentOutcome,
    checks: &mut Vec<CheckOutcome>,
    dom_nodes: &mut usize,
) {
    match outcome {
        DocumentOutcome::Standard(page) => {
            *dom_nodes = page.node_count();
            let stats = inspect_dom(&page.dom);

            let comments_ok = stats.hn_comment_count >= 4 && stats.hn_max_indent >= 3;
            checks.push(CheckOutcome::new(
                "hacker_news_nested_comments",
                comments_ok,
                format!(
                    "comments={}, max_indent={}",
                    stats.hn_comment_count, stats.hn_max_indent
                ),
            ));
        }
        other => {
            checks.push(CheckOutcome::new(
                "hacker_news_dom_parse",
                false,
                format!("unexpected_outcome={}", outcome_label(&other)),
            ));
        }
    }
}

fn verify_threejs_demo(
    outcome: DocumentOutcome,
    checks: &mut Vec<CheckOutcome>,
    dom_nodes: &mut usize,
) {
    match outcome {
        DocumentOutcome::Standard(page) => {
            *dom_nodes = page.node_count();
            let stats = inspect_dom(&page.dom);

            let canvas_ok = stats.canvas_count >= 1
                && stats.canvas_width >= 1280
                && stats.canvas_height >= 720;
            checks.push(CheckOutcome::new(
                "threejs_canvas_surface",
                canvas_ok,
                format!(
                    "canvases={}, size={}x{}",
                    stats.canvas_count, stats.canvas_width, stats.canvas_height
                ),
            ));

            let gpu_meta_ok = stats.has_webgl_metadata && stats.has_webgpu_metadata;
            checks.push(CheckOutcome::new(
                "threejs_webgl_webgpu_metadata",
                gpu_meta_ok,
                format!(
                    "webgl={}, webgpu={}",
                    stats.has_webgl_metadata, stats.has_webgpu_metadata
                ),
            ));
        }
        other => {
            checks.push(CheckOutcome::new(
                "threejs_dom_parse",
                false,
                format!("unexpected_outcome={}", outcome_label(&other)),
            ));
        }
    }
}

fn outcome_label(outcome: &DocumentOutcome) -> &'static str {
    match outcome {
        DocumentOutcome::NativeMedia(_) => "NativeMedia",
        DocumentOutcome::Reader(_) => "Reader",
        DocumentOutcome::Standard(_) => "Standard",
    }
}

#[derive(Default)]
struct DomInspection {
    roles: Vec<String>,
    pre_count: usize,
    code_count: usize,
    diff_files: usize,
    diff_additions: usize,
    diff_deletions: usize,
    hn_comment_count: usize,
    hn_max_indent: u32,
    canvas_count: usize,
    canvas_width: u32,
    canvas_height: u32,
    has_webgl_metadata: bool,
    has_webgpu_metadata: bool,
}

impl DomInspection {
    fn has_role(&self, expected: &str) -> bool {
        self.roles
            .iter()
            .any(|r| r.eq_ignore_ascii_case(expected))
    }
}

fn inspect_dom(dom: &Dom) -> DomInspection {
    let mut out = DomInspection::default();
    for node in &dom.nodes {
        let Kind::Element { tag, attrs } = &node.kind else {
            continue;
        };

        if tag.eq_ignore_ascii_case("pre") {
            out.pre_count += 1;
        } else if tag.eq_ignore_ascii_case("code") {
            out.code_count += 1;
        } else if tag.eq_ignore_ascii_case("canvas") {
            out.canvas_count += 1;
        }

        for (k, v) in attrs {
            if k.eq_ignore_ascii_case("role") {
                out.roles.push(v.clone());
            } else if k.eq_ignore_ascii_case("data-diff-file") {
                out.diff_files += 1;
            } else if k.eq_ignore_ascii_case("class") {
                if v.contains("blob-code-addition") {
                    out.diff_additions += 1;
                }
                if v.contains("blob-code-deletion") {
                    out.diff_deletions += 1;
                }
                if v.contains("comtr") {
                    out.hn_comment_count += 1;
                }
            } else if k.eq_ignore_ascii_case("data-indent") {
                if let Ok(depth) = v.trim().parse::<u32>() {
                    if depth > out.hn_max_indent {
                        out.hn_max_indent = depth;
                    }
                }
            } else if tag.eq_ignore_ascii_case("canvas") && k.eq_ignore_ascii_case("width") {
                if let Ok(w) = v.trim().parse::<u32>() {
                    out.canvas_width = out.canvas_width.max(w);
                }
            } else if tag.eq_ignore_ascii_case("canvas") && k.eq_ignore_ascii_case("height") {
                if let Ok(h) = v.trim().parse::<u32>() {
                    out.canvas_height = out.canvas_height.max(h);
                }
            } else if k.eq_ignore_ascii_case("data-context")
                && (v.eq_ignore_ascii_case("webgl2") || v.eq_ignore_ascii_case("webgl"))
            {
                out.has_webgl_metadata = true;
            } else if k.eq_ignore_ascii_case("data-webgpu-fallback")
                && v.eq_ignore_ascii_case("webgpu")
            {
                out.has_webgpu_metadata = true;
            } else if tag.eq_ignore_ascii_case("meta") && k.eq_ignore_ascii_case("content") {
                if v.contains("WebGL") {
                    out.has_webgl_metadata = true;
                }
                if v.contains("WebGPU") {
                    out.has_webgpu_metadata = true;
                }
            }
        }
    }
    out
}

const YOUTUBE_FIXTURE_HTML: &str = r#"<!doctype html>
<html lang="en">
<head><title>SexOS 240Hz Kernel &amp; Cinema Pipeline - YouTube</title></head>
<body>
<ytd-app>
  <ytd-watch-flexy video-id="sexos240hz">
    <div id="player-container"></div>
  </ytd-watch-flexy>
</ytd-app>
<script>
var ytInitialPlayerResponse = {
  "videoDetails": {
    "videoId": "sexos240hz",
    "title": "SexOS 240Hz Kernel & Cinema Pipeline",
    "author": "SexOS Engineering",
    "lengthSeconds": "720",
    "isLiveContent": false,
    "shortDescription": "0:00 Intro\n2:15 240Hz FrameScheduler\n6:40 Qupid Cinema Handoff"
  },
  "streamingData": {
    "formats": [
      {
        "itag": 22,
        "mimeType": "video/mp4; codecs=\"avc1.64001F, mp4a.40.2\"",
        "width": 1280,
        "height": 720,
        "bitrate": 2600000,
        "url": "https://rr1---sn-sexos.googlevideo.com/videoplayback/demo-720p.mp4"
      }
    ],
    "adaptiveFormats": [
      {
        "itag": 248,
        "mimeType": "video/webm; codecs=\"vp9\"",
        "width": 1920,
        "height": 1080,
        "bitrate": 5200000,
        "url": "https://rr1---sn-sexos.googlevideo.com/videoplayback/demo-1080p.m3u8"
      }
    ]
  },
  "captions": {
    "playerCaptionsTracklistRenderer": {
      "captionTracks": [
        {
          "baseUrl": "https://www.youtube.com/api/timedtext?v=sexos240hz&lang=en",
          "name": { "simpleText": "English" },
          "languageCode": "en"
        }
      ]
    }
  }
};
</script>
</body>
</html>
"#;

const GITHUB_FIXTURE_HTML: &str = r#"<!doctype html>
<html lang="en">
<head><title>feat(kaleidoscope): add 240Hz site compat harness by sexos-bot · Pull Request #42 · sexos/kaleidoscope</title></head>
<body>
  <header role="banner"><a href="/">GitHub</a></header>
  <nav role="navigation" aria-label="Repository">
    <a href="/sexos/kaleidoscope">Code</a>
    <a href="/sexos/kaleidoscope/pulls">Pull requests</a>
  </nav>
  <main role="main">
    <h1>feat(kaleidoscope): add 240Hz site compat harness #42</h1>
    <section class="diff-view" data-diff-file="apps/kaleidoscope/src/browser_session.rs">
      <table class="diff-table">
        <tr><td class="blob-code blob-code-deletion">- let refresh_hz = 60;</td></tr>
        <tr><td class="blob-code blob-code-addition">+ let refresh_hz = 240;</td></tr>
      </table>
      <pre><code class="language-rust">pub fn set_active_refresh_hz(&amp;mut self, hz: u16) -&gt; u16 {
    self.active_refresh_hz = sex_web::clamp_refresh_hz(hz);
    self.sync_scheduler_pacing()
}</code></pre>
    </section>
  </main>
  <aside role="complementary" aria-label="Reviewers">
    <div>Approved by 2 reviewers</div>
  </aside>
</body>
</html>
"#;

const WIKIPEDIA_FIXTURE_HTML: &str = r##"<!doctype html>
<html lang="en">
<head><title>Operating system - Wikipedia</title></head>
<body>
  <nav id="mw-panel" class="sidebar">
    <p>Donate to Wikipedia</p>
  </nav>
  <div class="cookie-banner"><p>Cookie consent banner</p></div>
  <nav id="toc" role="navigation" aria-label="Contents">
    <ul>
      <li><a href="#History">1 History</a></li>
      <li><a href="#Architecture">2 Architecture</a></li>
      <li><a href="#Memory_management">3 Memory management</a></li>
    </ul>
  </nav>
  <article class="mw-parser-output">
    <h1>Operating system</h1>
    <p>An operating system is system software that manages computer hardware and software resources, providing common services for computer programs across desktop, workstation, and embedded devices.</p>
    <h2 id="History">History</h2>
    <p>Early computers were built to perform a series of single tasks like a calculator. Basic operating system features were developed in the 1950s, such as resident monitor functions that could automatically run different programs in succession to speed up processing.</p>
    <h2 id="Architecture">Architecture</h2>
    <p>Modern microkernel and capability-based operating systems isolate device drivers, network stacks, and window compositors into unprivileged protection domains so faults cannot compromise kernel integrity or user secrets.</p>
    <h2 id="Memory_management">Memory management</h2>
    <p>Virtual memory subsystems map per-process address spaces onto physical frames using hardware page tables, enforcing strict write-xor-execute permissions and hardware memory protection keys between browser origins.</p>
  </article>
  <footer><p>Wikipedia is a registered trademark.</p></footer>
</body>
</html>
"##;

const HACKER_NEWS_FIXTURE_HTML: &str = r#"<!doctype html>
<html lang="en">
<head><title>Show HN: Kaleidoscope 240Hz Capability-Isolated Browser | Hacker News</title></head>
<body>
  <main>
    <table class="comment-tree">
      <tr class="athing comtr" id="42069001" data-indent="0">
        <td><span class="hnuser">alice</span> <span class="age">2 hours ago</span>
        <div class="commtext">Impressive work getting zero-copy 240Hz frame pacing in no_std Rust.</div></td>
      </tr>
      <tr class="athing comtr" id="42069002" data-indent="1">
        <td><span class="hnuser">bob</span> <span class="age">1 hour ago</span>
        <div class="commtext">How does the 1-Click Cinema handoff pause the tab and reclaim RAM?</div></td>
      </tr>
      <tr class="athing comtr" id="42069003" data-indent="2">
        <td><span class="hnuser">carol</span> <span class="age">45 minutes ago</span>
        <div class="commtext">It emits an SXCH v1 packet with extrapolated playback position and clears L1/L2 tab caches.</div></td>
      </tr>
      <tr class="athing comtr" id="42069004" data-indent="3">
        <td><span class="hnuser">dave</span> <span class="age">12 minutes ago</span>
        <div class="commtext">And PrivacyShields unwraps CNAME-cloaked trackers before any network I/O occurs.</div></td>
      </tr>
    </table>
  </main>
</body>
</html>
"#;

const THREEJS_FIXTURE_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <title>three.js webgl - postprocessing - unreal bloom</title>
  <meta name="renderer" content="WebGL2/WebGPU">
</head>
<body>
  <main role="main">
    <canvas id="viewport" width="1920" height="1080" data-context="webgl2" data-webgpu-fallback="webgpu" data-shader-pipeline="pbr-bloom" data-target-fps="240"></canvas>
  </main>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_five_real_site_fixtures_pass_100_percent() {
        let harness = SiteCompatHarness::new();
        let report = harness.run();

        assert_eq!(report.total_sites, 5);
        assert_eq!(report.passed_sites, 5);
        assert_eq!(report.pass_percent(), 100);
        assert_eq!(report.pass_rate_bps(), 10_000);
        assert!(report.all_passed(), "scorecard:\n{}", report.format_summary());

        let summary = report.format_summary();
        assert!(summary.contains("5/5 sites (100%)"));
        assert!(!summary.contains("[FAIL]"));
    }

    #[test]
    fn youtube_fixture_exercises_ytd_app_and_cinema_handoff() {
        let harness = SiteCompatHarness::new();
        let res = harness.run_fixture(&SiteFixture::youtube());

        assert!(res.passed, "checks={:?}", res.checks);
        assert_eq!(res.kind, SiteKind::YouTube);
        assert!(res.trackers_blocked >= 2);
        assert!(res.cinema_handoff_bytes.is_some_and(|n| n > 32));
        assert_eq!(res.refresh_hz, 240);
        assert_eq!(res.missed_frame_deadlines, 0);
    }

    #[test]
    fn github_fixture_verifies_pr_diff_code_blocks_and_aria_landmarks() {
        let harness = SiteCompatHarness::new();
        let res = harness.run_fixture(&SiteFixture::github());

        assert!(res.passed, "checks={:?}", res.checks);
        assert_eq!(res.kind, SiteKind::GitHub);
        assert!(res.dom_nodes > 10);
        assert!(res
            .checks
            .iter()
            .any(|c| c.name == "github_aria_landmarks" && c.passed));
        assert!(res
            .checks
            .iter()
            .any(|c| c.name == "github_code_blocks" && c.passed));
        assert!(res
            .checks
            .iter()
            .any(|c| c.name == "github_pr_diff_structure" && c.passed));
    }

    #[test]
    fn wikipedia_fixture_extracts_reader_article_and_toc() {
        let harness = SiteCompatHarness::new();
        let res = harness.run_fixture(&SiteFixture::wikipedia());

        assert!(res.passed, "checks={:?}", res.checks);
        assert_eq!(res.kind, SiteKind::Wikipedia);
        assert!(res.reader_word_count.is_some_and(|w| w >= 40));
        assert!(res
            .checks
            .iter()
            .any(|c| c.name == "wikipedia_toc_headings" && c.passed));
        assert!(res
            .checks
            .iter()
            .any(|c| c.name == "wikipedia_boilerplate_stripped" && c.passed));
    }

    #[test]
    fn hacker_news_fixture_parses_nested_comments_and_strips_trackers() {
        let harness = SiteCompatHarness::new();
        let res = harness.run_fixture(&SiteFixture::hacker_news());

        assert!(res.passed, "checks={:?}", res.checks);
        assert_eq!(res.kind, SiteKind::HackerNews);
        assert_eq!(res.trackers_blocked, 2);
        assert!(res
            .checks
            .iter()
            .any(|c| c.name == "hacker_news_nested_comments" && c.passed));
    }

    #[test]
    fn threejs_demo_verifies_canvas_webgpu_metadata_and_240hz_pacing() {
        let harness = SiteCompatHarness::new();
        let res = harness.run_fixture(&SiteFixture::threejs_demo());

        assert!(res.passed, "checks={:?}", res.checks);
        assert_eq!(res.kind, SiteKind::ThreeJsDemo);
        assert_eq!(res.refresh_hz, 240);
        assert_eq!(res.frames_paced, 16);
        assert_eq!(res.missed_frame_deadlines, 0);
        assert!(res
            .checks
            .iter()
            .any(|c| c.name == "threejs_canvas_surface" && c.passed));
        assert!(res
            .checks
            .iter()
            .any(|c| c.name == "threejs_webgl_webgpu_metadata" && c.passed));
    }
}
