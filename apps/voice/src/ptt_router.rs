// SPDX-License-Identifier: GPL-3.0-only
//! Push-to-Talk (`Hold V` / `Super+Space`) controller, RMS + ZCR voice
//! activity detector (VAD), and multimodal voice command intent router.
//!
//! Pure `no_std` + `alloc` with `#![forbid(unsafe_code)]` and integer-only DSP
//! so it compiles identically on bare-metal SexOS (`x86_64-sex-app`) and on the
//! host for unit testing.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Default PCM sample rate for voice capture (16 kHz mono 16-bit signed).
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 16_000;
/// Default RMS energy threshold (i16 scale, ~ -37 dBFS).
pub const DEFAULT_RMS_THRESHOLD: u16 = 450;
/// Default minimum zero-crossing rate in permille (2.0%, rejects DC/rumble).
pub const DEFAULT_ZCR_MIN_PERMILLE: u16 = 20;
/// Default maximum zero-crossing rate in permille (45.0%, rejects wideband hiss).
pub const DEFAULT_ZCR_MAX_PERMILLE: u16 = 450;
/// Default minimum voiced duration before an utterance is considered non-empty.
pub const DEFAULT_MIN_SPEECH_MS: u32 = 120;
/// Default trailing silence duration before automatic end-of-utterance commit.
pub const DEFAULT_TRAILING_SILENCE_MS: u32 = 700;
/// Default hard cap on a single utterance length (30 seconds).
pub const DEFAULT_MAX_UTTERANCE_MS: u32 = 30_000;

/// PS/2 set-1 scancodes used for OS-wide Push-to-Talk triggers.
pub const SCANCODE_ESC: u8 = 0x01;
pub const SCANCODE_V: u8 = 0x2F;
pub const SCANCODE_SPACE: u8 = 0x39;

/// Push-to-Talk state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PttState {
    Idle,
    Listening,
    TrailingSilence,
    Processing,
}

/// Which OS-wide trigger started the active capture session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PttTrigger {
    /// Press-and-hold `V`: release commits immediately if speech was captured.
    HoldV,
    /// `Super+Space` toggle: hands-free capture with automatic VAD endpointing.
    SuperSpace,
}

/// Keyboard events consumed by [`PttController`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PttKeyEvent {
    HoldVDown,
    HoldVUp,
    SuperSpacePress,
    CancelEsc,
}

impl PttKeyEvent {
    /// Maps a PS/2 set-1 scancode + modifier state into a [`PttKeyEvent`].
    pub const fn from_scancode(code: u8, super_held: bool, pressed: bool) -> Option<Self> {
        match (code, super_held, pressed) {
            (SCANCODE_ESC, _, true) => Some(Self::CancelEsc),
            (SCANCODE_SPACE, true, true) => Some(Self::SuperSpacePress),
            (SCANCODE_V, false, true) => Some(Self::HoldVDown),
            (SCANCODE_V, false, false) => Some(Self::HoldVUp),
            _ => None,
        }
    }
}

/// Reason an utterance was aborted without committing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbortReason {
    /// Key was released or toggled off before `min_speech_ms` of speech was detected.
    EmptyUtterance,
    /// Capture hit `max_utterance_ms` with no speech detected.
    TimeoutNoSpeech,
}

/// Action emitted by [`PttController`] in response to a key or audio frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PttAction {
    /// No external state change required.
    None,
    /// Capture started; UI should show the active listening indicator.
    Started {
        utterance_id: u64,
        trigger: PttTrigger,
    },
    /// Utterance ended (via VAD trailing silence, `Hold V` release, or cap);
    /// caller should transcribe `controller.captured_pcm()` and invoke
    /// [`PttController::complete_processing`].
    CommitUtterance {
        utterance_id: u64,
        speech_ms: u32,
        total_ms: u32,
        sample_count: usize,
    },
    /// Active listening or processing was cancelled via `Esc`.
    Cancelled { utterance_id: u64 },
    /// Capture ended without usable speech.
    Aborted {
        utterance_id: u64,
        reason: AbortReason,
    },
}

/// Configuration for RMS + Zero-Crossing-Rate voice activity detection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VadConfig {
    pub sample_rate_hz: u32,
    pub rms_threshold: u16,
    pub zcr_min_permille: u16,
    pub zcr_max_permille: u16,
    pub min_speech_ms: u32,
    pub trailing_silence_ms: u32,
    pub max_utterance_ms: u32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            sample_rate_hz: DEFAULT_SAMPLE_RATE_HZ,
            rms_threshold: DEFAULT_RMS_THRESHOLD,
            zcr_min_permille: DEFAULT_ZCR_MIN_PERMILLE,
            zcr_max_permille: DEFAULT_ZCR_MAX_PERMILLE,
            min_speech_ms: DEFAULT_MIN_SPEECH_MS,
            trailing_silence_ms: DEFAULT_TRAILING_SILENCE_MS,
            max_utterance_ms: DEFAULT_MAX_UTTERANCE_MS,
        }
    }
}

/// Measurements computed for a single mono 16-bit PCM audio frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VadFrameMetrics {
    /// Root-mean-square amplitude in `[0, 32768]`.
    pub rms: u16,
    /// Peak absolute amplitude in `[0, 32768]`.
    pub peak: u16,
    /// Zero-crossing rate in permille (`0..=1000`, crossings per 1000 sample transitions).
    pub zcr_permille: u16,
    /// Frame duration in milliseconds.
    pub duration_ms: u32,
}

/// Integer square root of a `u64` (floor), deterministic and `no_std`-safe.
pub const fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = 1u64 << ((64 - n.leading_zeros()).div_ceil(2));
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// Computes RMS energy, peak amplitude, zero-crossing rate, and duration for a PCM frame.
pub fn analyze_pcm_frame(samples: &[i16], sample_rate_hz: u32) -> VadFrameMetrics {
    if samples.is_empty() {
        return VadFrameMetrics {
            rms: 0,
            peak: 0,
            zcr_permille: 0,
            duration_ms: 0,
        };
    }

    let mut sum_sq: u128 = 0;
    let mut peak: u16 = 0;
    let mut crossings: u64 = 0;
    let mut prev = samples[0];

    for (idx, &sample) in samples.iter().enumerate() {
        let abs = sample.unsigned_abs();
        if abs > peak {
            peak = abs;
        }
        let s = sample as i64;
        sum_sq += (s * s) as u128;
        if idx > 0 && ((prev >= 0 && sample < 0) || (prev < 0 && sample >= 0)) {
            crossings += 1;
        }
        prev = sample;
    }

    let mean_sq = (sum_sq / (samples.len() as u128)) as u64;
    let rms = isqrt_u64(mean_sq).min(u16::MAX as u64) as u16;
    let zcr_permille = if samples.len() > 1 {
        ((crossings * 1000) / ((samples.len() - 1) as u64)).min(1000) as u16
    } else {
        0
    };
    let rate = sample_rate_hz.max(1) as u64;
    let duration_ms = ((samples.len() as u64 * 1000) / rate) as u32;

    VadFrameMetrics {
        rms,
        peak,
        zcr_permille,
        duration_ms,
    }
}

/// Stateless RMS + ZCR speech classifier backed by [`VadConfig`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VadDetector {
    config: VadConfig,
}

impl VadDetector {
    pub const fn new(config: VadConfig) -> Self {
        Self { config }
    }

    pub const fn config(&self) -> VadConfig {
        self.config
    }

    /// Returns `true` when the frame's RMS exceeds `rms_threshold` and its
    /// zero-crossing rate falls inside the voiced speech band.
    pub const fn is_speech(&self, metrics: &VadFrameMetrics) -> bool {
        metrics.rms >= self.config.rms_threshold
            && metrics.zcr_permille >= self.config.zcr_min_permille
            && metrics.zcr_permille <= self.config.zcr_max_permille
    }

    /// Convenience helper that analyzes `samples` and classifies speech in one step.
    pub fn classify(&self, samples: &[i16]) -> (VadFrameMetrics, bool) {
        let metrics = analyze_pcm_frame(samples, self.config.sample_rate_hz);
        let voiced = self.is_speech(&metrics);
        (metrics, voiced)
    }
}

/// OS-wide Push-to-Talk & VAD endpointing controller.
#[derive(Clone, Debug)]
pub struct PttController {
    state: PttState,
    trigger: Option<PttTrigger>,
    vad: VadDetector,
    speech_ms: u32,
    silence_ms: u32,
    total_ms: u32,
    // Durations are counted in samples and converted once, so per-frame truncation to
    // whole milliseconds can't add up (a 128-sample frame at 48 kHz is 2.67 ms, not 2).
    speech_samples: u64,
    silence_samples: u64,
    total_samples: u64,
    utterance_id: u64,
    captured_samples: Vec<i16>,
    last_metrics: VadFrameMetrics,
}

impl PttController {
    pub fn new(config: VadConfig) -> Self {
        Self {
            state: PttState::Idle,
            trigger: None,
            vad: VadDetector::new(config),
            speech_ms: 0,
            silence_ms: 0,
            total_ms: 0,
            speech_samples: 0,
            silence_samples: 0,
            total_samples: 0,
            utterance_id: 0,
            captured_samples: Vec::new(),
            last_metrics: VadFrameMetrics {
                rms: 0,
                peak: 0,
                zcr_permille: 0,
                duration_ms: 0,
            },
        }
    }

    pub const fn state(&self) -> PttState {
        self.state
    }

    pub const fn active_trigger(&self) -> Option<PttTrigger> {
        self.trigger
    }

    pub const fn vad_config(&self) -> VadConfig {
        self.vad.config()
    }

    pub const fn utterance_id(&self) -> u64 {
        self.utterance_id
    }

    pub const fn speech_ms(&self) -> u32 {
        self.speech_ms
    }

    pub const fn trailing_silence_ms(&self) -> u32 {
        self.silence_ms
    }

    pub const fn last_metrics(&self) -> VadFrameMetrics {
        self.last_metrics
    }

    pub fn captured_pcm(&self) -> &[i16] {
        &self.captured_samples
    }

    fn max_samples(&self) -> usize {
        let cfg = self.vad.config();
        let samples = (cfg.sample_rate_hz.max(1) as u64 * cfg.max_utterance_ms as u64) / 1000;
        samples as usize
    }

    fn reset_to_idle(&mut self) {
        self.state = PttState::Idle;
        self.trigger = None;
        self.speech_ms = 0;
        self.silence_ms = 0;
        self.total_ms = 0;
        self.speech_samples = 0;
        self.silence_samples = 0;
        self.total_samples = 0;
        self.captured_samples.clear();
    }

    fn start_capture(&mut self, trigger: PttTrigger) -> PttAction {
        self.utterance_id = self.utterance_id.wrapping_add(1).max(1);
        self.state = PttState::Listening;
        self.trigger = Some(trigger);
        self.speech_ms = 0;
        self.silence_ms = 0;
        self.total_ms = 0;
        self.speech_samples = 0;
        self.silence_samples = 0;
        self.total_samples = 0;
        self.captured_samples.clear();
        PttAction::Started {
            utterance_id: self.utterance_id,
            trigger,
        }
    }

    fn commit_current(&mut self) -> PttAction {
        self.state = PttState::Processing;
        self.trigger = None;
        PttAction::CommitUtterance {
            utterance_id: self.utterance_id,
            speech_ms: self.speech_ms,
            total_ms: self.total_ms,
            sample_count: self.captured_samples.len(),
        }
    }

    /// Handles a Push-to-Talk key event (`Hold V`, `Super+Space`, or `Esc`).
    pub fn on_key(&mut self, event: PttKeyEvent) -> PttAction {
        match event {
            PttKeyEvent::CancelEsc => {
                if self.state == PttState::Idle {
                    return PttAction::None;
                }
                let id = self.utterance_id;
                self.reset_to_idle();
                PttAction::Cancelled { utterance_id: id }
            }
            PttKeyEvent::HoldVDown => {
                if self.state == PttState::Idle {
                    self.start_capture(PttTrigger::HoldV)
                } else {
                    PttAction::None
                }
            }
            PttKeyEvent::HoldVUp => {
                if matches!(self.state, PttState::Listening | PttState::TrailingSilence)
                    && self.trigger == Some(PttTrigger::HoldV)
                {
                    if self.speech_ms >= self.vad.config().min_speech_ms {
                        self.commit_current()
                    } else {
                        let id = self.utterance_id;
                        self.reset_to_idle();
                        PttAction::Aborted {
                            utterance_id: id,
                            reason: AbortReason::EmptyUtterance,
                        }
                    }
                } else {
                    PttAction::None
                }
            }
            PttKeyEvent::SuperSpacePress => match self.state {
                PttState::Idle => self.start_capture(PttTrigger::SuperSpace),
                PttState::Listening | PttState::TrailingSilence => {
                    if self.speech_ms >= self.vad.config().min_speech_ms {
                        self.commit_current()
                    } else {
                        let id = self.utterance_id;
                        self.reset_to_idle();
                        PttAction::Aborted {
                            utterance_id: id,
                            reason: AbortReason::EmptyUtterance,
                        }
                    }
                }
                PttState::Processing => PttAction::None,
            },
        }
    }

    /// Feeds a mono 16-bit PCM frame into the active capture and VAD state machine.
    pub fn push_audio(&mut self, samples: &[i16]) -> PttAction {
        if !matches!(self.state, PttState::Listening | PttState::TrailingSilence)
            || samples.is_empty()
        {
            return PttAction::None;
        }

        let max_samples = self.max_samples();
        let remaining = max_samples.saturating_sub(self.captured_samples.len());
        let take = samples.len().min(remaining);
        if take > 0 {
            self.captured_samples.extend_from_slice(&samples[..take]);
        }

        let (metrics, is_speech) = self.vad.classify(samples);
        self.last_metrics = metrics;
        let cfg = self.vad.config();
        let rate = cfg.sample_rate_hz.max(1) as u64;
        let to_ms = |n: u64| (n.saturating_mul(1000) / rate).min(u32::MAX as u64) as u32;
        let n = samples.len() as u64;
        self.total_samples = self.total_samples.saturating_add(n);
        self.total_ms = to_ms(self.total_samples);

        if is_speech {
            self.speech_samples = self.speech_samples.saturating_add(n);
            self.speech_ms = to_ms(self.speech_samples);
            self.silence_samples = 0;
            self.silence_ms = 0;
            self.state = PttState::Listening;
        } else if self.speech_ms >= cfg.min_speech_ms {
            self.silence_samples = self.silence_samples.saturating_add(n);
            self.silence_ms = to_ms(self.silence_samples);
            self.state = PttState::TrailingSilence;
            if self.silence_ms >= cfg.trailing_silence_ms {
                return self.commit_current();
            }
        }

        if self.total_ms >= cfg.max_utterance_ms {
            if self.speech_ms >= cfg.min_speech_ms {
                return self.commit_current();
            }
            let id = self.utterance_id;
            self.reset_to_idle();
            return PttAction::Aborted {
                utterance_id: id,
                reason: AbortReason::TimeoutNoSpeech,
            };
        }

        PttAction::None
    }

    /// Completes `Processing` with a transcribed utterance, resets to `Idle`,
    /// and classifies the utterance with `router`.
    pub fn complete_processing(
        &mut self,
        transcript: &str,
        router: &VoiceIntentRouter,
    ) -> Option<RoutedVoiceCommand> {
        if self.state != PttState::Processing {
            return None;
        }
        let id = self.utterance_id;
        self.reset_to_idle();
        router.route(id, transcript)
    }

    /// Returns from `Processing` to `Idle` without routing (e.g. worker error).
    pub fn finish_processing(&mut self) {
        if self.state == PttState::Processing {
            self.reset_to_idle();
        }
    }
}

/// Destination subsystem or application for a classified voice intent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntentTarget {
    Splicy,
    Spindle,
    Jot,
    SilkShell,
    Vegavis,
}

impl IntentTarget {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Splicy => "Splicy",
            Self::Spindle => "Spindle",
            Self::Jot => "Jot",
            Self::SilkShell => "Silk Shell",
            Self::Vegavis => "Vegavis",
        }
    }
}

/// Structured intents targeting **Splicy** (the SexOS video editor).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SplicyIntent {
    CutDeadAir,
    MakeVerticalShort,
    SwitchCamera { camera: u8 },
    RemoveFillers,
    MarkIn,
    MarkOut,
    BladeCut,
}

/// Structured intents targeting **Spindle** (the SexOS terminal & command surface).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpindleIntent {
    Run { command: String },
    Graft { package: String },
    Prune { package: String },
    Hotswap,
    Reboot,
}

/// Structured intents targeting **Jot** (the SexOS notepad).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JotIntent {
    Dictate { text: String },
}

/// Structured intents targeting **Silk Shell** (desktop shell & workspaces).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SilkShellIntent {
    SwitchSpace { space: String },
    SetNightShift { enabled: bool },
    LockScreen,
    OpenApp { name: String },
}

/// Structured fallback intent targeting **Vegavis** (OS AI assistant).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VegavisIntent {
    Query { prompt: String },
}

/// Unified multimodal voice intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceIntent {
    Splicy(SplicyIntent),
    Spindle(SpindleIntent),
    Jot(JotIntent),
    SilkShell(SilkShellIntent),
    Vegavis(VegavisIntent),
}

impl VoiceIntent {
    pub const fn target(&self) -> IntentTarget {
        match self {
            Self::Splicy(_) => IntentTarget::Splicy,
            Self::Spindle(_) => IntentTarget::Spindle,
            Self::Jot(_) => IntentTarget::Jot,
            Self::SilkShell(_) => IntentTarget::SilkShell,
            Self::Vegavis(_) => IntentTarget::Vegavis,
        }
    }
}

/// A classified voice command ready for dispatch over PDX IPC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedVoiceCommand {
    pub utterance_id: u64,
    pub target: IntentTarget,
    pub intent: VoiceIntent,
    pub raw_transcript: String,
    /// Confidence in basis points (`0..=10000`).
    pub confidence_bps: u16,
}

/// Deterministic, allocation-light multimodal intent classifier.
#[derive(Clone, Copy, Debug, Default)]
pub struct VoiceIntentRouter;

impl VoiceIntentRouter {
    pub const fn new() -> Self {
        Self
    }

    /// Classifies `transcript` into a [`RoutedVoiceCommand`].
    /// Returns `None` if `transcript` is empty or contains only punctuation/whitespace.
    pub fn route(&self, utterance_id: u64, transcript: &str) -> Option<RoutedVoiceCommand> {
        let trimmed = transcript.trim();
        if trimmed.is_empty() {
            return None;
        }

        let normalized = normalize_utterance(trimmed);
        if normalized.is_empty() {
            return None;
        }

        // 1. Jot dictation (`dictate: ...`, `dictate ...`, `jot: ...`, `note: ...`)
        if let Some(text) = strip_case_insensitive_prefix_payload(
            trimmed,
            &["dictate:", "dictate ", "jot:", "note:"],
        ) {
            return Some(build_command(
                utterance_id,
                VoiceIntent::Jot(JotIntent::Dictate {
                    text: String::from(text),
                }),
                trimmed,
                9_700,
            ));
        }

        // 2. Splicy video editing intents
        if let Some(splicy) = match_splicy(&normalized) {
            return Some(build_command(
                utterance_id,
                VoiceIntent::Splicy(splicy),
                trimmed,
                9_500,
            ));
        }

        // 3. Silk Shell desktop & workspace intents
        if let Some(shell) = match_silk_shell(&normalized, trimmed) {
            return Some(build_command(
                utterance_id,
                VoiceIntent::SilkShell(shell),
                trimmed,
                9_400,
            ));
        }

        // 4. Spindle command & package management intents
        if let Some(spindle) = match_spindle(&normalized, trimmed) {
            return Some(build_command(
                utterance_id,
                VoiceIntent::Spindle(spindle),
                trimmed,
                9_400,
            ));
        }

        // 5. Fallback to Vegavis AI query
        Some(build_command(
            utterance_id,
            VoiceIntent::Vegavis(VegavisIntent::Query {
                prompt: String::from(trimmed),
            }),
            trimmed,
            6_500,
        ))
    }
}

fn build_command(
    utterance_id: u64,
    intent: VoiceIntent,
    raw_transcript: &str,
    confidence_bps: u16,
) -> RoutedVoiceCommand {
    let target = intent.target();
    RoutedVoiceCommand {
        utterance_id,
        target,
        intent,
        raw_transcript: String::from(raw_transcript),
        confidence_bps,
    }
}

/// Lowercases ASCII, collapses whitespace, and strips trailing sentence punctuation.
fn normalize_utterance(input: &str) -> String {
    let stripped = input
        .trim()
        .trim_end_matches(|c: char| matches!(c, '.' | '!' | '?' | ',' | ';'));
    let mut out = String::with_capacity(stripped.len());
    let mut prev_space = true;
    for ch in stripped.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Matches any prefix case-insensitively on `raw` and returns the trimmed remainder
/// with original casing preserved.
fn strip_case_insensitive_prefix_payload<'a>(raw: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    let raw_bytes = raw.as_bytes();
    for &prefix in prefixes {
        let p_bytes = prefix.as_bytes();
        if raw_bytes.len() >= p_bytes.len()
            && raw_bytes[..p_bytes.len()].eq_ignore_ascii_case(p_bytes)
        {
            let rest = raw[p_bytes.len()..].trim();
            if !rest.is_empty() {
                return Some(rest);
            }
        }
    }
    None
}

fn parse_camera_number(token: &str) -> Option<u8> {
    let clean = token.trim_matches(|c: char| matches!(c, '.' | '!' | '?' | ',' | '#'));
    if let Ok(n) = clean.parse::<u8>() {
        if (1..=16).contains(&n) {
            return Some(n);
        }
    }
    match clean {
        "one" => Some(1),
        "two" => Some(2),
        "three" => Some(3),
        "four" => Some(4),
        "five" => Some(5),
        "six" => Some(6),
        "seven" => Some(7),
        "eight" => Some(8),
        _ => None,
    }
}

fn match_splicy(norm: &str) -> Option<SplicyIntent> {
    match norm {
        "cut dead air"
        | "remove dead air"
        | "trim dead air"
        | "cut silences"
        | "remove silences" => return Some(SplicyIntent::CutDeadAir),
        "make a vertical short"
        | "make vertical short"
        | "create vertical short"
        | "create a vertical short"
        | "export vertical short"
        | "make a short" => return Some(SplicyIntent::MakeVerticalShort),
        "remove fillers" | "remove filler words" | "cut fillers" | "cut filler words" => {
            return Some(SplicyIntent::RemoveFillers);
        }
        "mark in" => return Some(SplicyIntent::MarkIn),
        "mark out" => return Some(SplicyIntent::MarkOut),
        "blade cut" | "split clip" | "cut here" => return Some(SplicyIntent::BladeCut),
        _ => {}
    }

    for prefix in [
        "switch to camera ",
        "switch camera ",
        "cut to camera ",
        "camera ",
    ] {
        if let Some(rest) = norm.strip_prefix(prefix) {
            if let Some(cam) = parse_camera_number(rest.trim()) {
                return Some(SplicyIntent::SwitchCamera { camera: cam });
            }
        }
    }

    None
}

fn match_silk_shell(norm: &str, raw: &str) -> Option<SilkShellIntent> {
    match norm {
        "enable night shift" | "turn on night shift" | "night shift on" => {
            return Some(SilkShellIntent::SetNightShift { enabled: true });
        }
        "disable night shift" | "turn off night shift" | "night shift off" => {
            return Some(SilkShellIntent::SetNightShift { enabled: false });
        }
        "lock screen" | "lock the screen" | "lock workstation" => {
            return Some(SilkShellIntent::LockScreen);
        }
        _ => {}
    }

    for prefix in ["switch to space ", "go to space ", "workspace "] {
        if let Some(rest) = norm.strip_prefix(prefix) {
            let space = rest.trim();
            if !space.is_empty() {
                return Some(SilkShellIntent::SwitchSpace {
                    space: String::from(space),
                });
            }
        }
    }

    if let Some(app) = strip_case_insensitive_prefix_payload(raw, &["open ", "launch "]) {
        let cleaned = app.trim_end_matches(|c: char| matches!(c, '.' | '!' | '?'));
        if !cleaned.is_empty() {
            return Some(SilkShellIntent::OpenApp {
                name: String::from(cleaned),
            });
        }
    }

    None
}

fn match_spindle(norm: &str, raw: &str) -> Option<SpindleIntent> {
    match norm {
        "hotswap" | "hotswap kernel" | "hotswap system" => return Some(SpindleIntent::Hotswap),
        "reboot" | "reboot system" => return Some(SpindleIntent::Reboot),
        _ => {}
    }

    if let Some(cmd) = strip_case_insensitive_prefix_payload(raw, &["run "]) {
        let cleaned = cmd.trim_end_matches(|c: char| matches!(c, '.' | '!' | '?'));
        if !cleaned.is_empty() {
            return Some(SpindleIntent::Run {
                command: String::from(cleaned),
            });
        }
    }

    // "graft" is the canon SexOS verb; "install" stays as a spoken alias.
    if let Some(pkg) = strip_case_insensitive_prefix_payload(raw, &["graft ", "install "]) {
        let cleaned = pkg.trim_end_matches(|c: char| matches!(c, '.' | '!' | '?'));
        if !cleaned.is_empty() {
            return Some(SpindleIntent::Graft {
                package: String::from(cleaned),
            });
        }
    }

    // "prune" is the canon SexOS verb; "uninstall" / "remove package" stay as aliases.
    if let Some(pkg) =
        strip_case_insensitive_prefix_payload(raw, &["prune ", "uninstall ", "remove package "])
    {
        let cleaned = pkg.trim_end_matches(|c: char| matches!(c, '.' | '!' | '?'));
        if !cleaned.is_empty() {
            return Some(SpindleIntent::Prune {
                package: String::from(cleaned),
            });
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Generates a deterministic square/triangle speech-band PCM frame at `freq_hz`.
    /// At 16 kHz, 500 Hz produces 1000 zero crossings/sec = 62.5 permille ZCR.
    fn synth_tone_frame(sample_rate_hz: u32, duration_ms: u32, freq_hz: u32, amp: i16) -> Vec<i16> {
        let count = (sample_rate_hz * duration_ms / 1000) as usize;
        let half_period = (sample_rate_hz / (freq_hz * 2).max(1)).max(1) as usize;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let phase = (i / half_period) % 2;
            out.push(if phase == 0 { amp } else { -amp });
        }
        out
    }

    fn synth_silence_frame(sample_rate_hz: u32, duration_ms: u32) -> Vec<i16> {
        let count = (sample_rate_hz * duration_ms / 1000) as usize;
        vec![0i16; count]
    }

    #[test]
    fn timeout_counts_samples_not_truncated_frame_milliseconds() {
        // 128-sample frames at 48 kHz are 2.67 ms each; the 30 s timeout must fire after
        // 30 s of audio (11_250 frames), not after 15_000 frames counted as 2 ms.
        let cfg = VadConfig { sample_rate_hz: 48_000, ..VadConfig::default() };
        let mut ptt = PttController::new(cfg);
        let _ = ptt.on_key(PttKeyEvent::HoldVDown);
        let frame = vec![0i16; 128];
        let limit_frames = (cfg.max_utterance_ms as u64 * 48_000 / 1000).div_ceil(128) as usize;
        let mut fired_at = None;
        for f in 1..=limit_frames + 10 {
            if ptt.push_audio(&frame) != PttAction::None {
                fired_at = Some(f);
                break;
            }
        }
        assert_eq!(fired_at, Some(limit_frames), "timeout after {fired_at:?} frames");
    }

    #[test]
    fn vad_distinguishes_speech_silence_rumble_and_hiss() {
        let vad = VadDetector::new(VadConfig::default());

        // 1. Pure silence
        let silence = synth_silence_frame(16_000, 100);
        let (m_sil, voiced_sil) = vad.classify(&silence);
        assert_eq!(m_sil.rms, 0);
        assert_eq!(m_sil.zcr_permille, 0);
        assert_eq!(m_sil.duration_ms, 100);
        assert!(!voiced_sil);

        // 2. Voiced speech-band tone (500 Hz, amp 4000 -> RMS ~ 4000, ZCR ~ 62 permille)
        let speech = synth_tone_frame(16_000, 100, 500, 4000);
        let (m_sp, voiced_sp) = vad.classify(&speech);
        assert_eq!(m_sp.rms, 4000);
        assert!(m_sp.zcr_permille >= 50 && m_sp.zcr_permille <= 80);
        assert!(voiced_sp);

        // 3. DC offset / low-frequency rumble (high RMS, 0 ZCR -> rejected)
        let dc = vec![5000i16; 1600];
        let (m_dc, voiced_dc) = vad.classify(&dc);
        assert_eq!(m_dc.rms, 5000);
        assert_eq!(m_dc.zcr_permille, 0);
        assert!(!voiced_dc);

        // 4. Nyquist alternating hiss (high RMS, 1000 permille ZCR -> rejected)
        let hiss: Vec<i16> = (0..1600)
            .map(|i| if i % 2 == 0 { 4000 } else { -4000 })
            .collect();
        let (m_hiss, voiced_hiss) = vad.classify(&hiss);
        assert_eq!(m_hiss.rms, 4000);
        assert_eq!(m_hiss.zcr_permille, 1000);
        assert!(!voiced_hiss);
    }

    #[test]
    fn ptt_hold_v_commits_on_release_and_aborts_when_empty() {
        let mut ptt = PttController::new(VadConfig::default());
        assert_eq!(ptt.state(), PttState::Idle);

        // Hold V -> Listening
        let started = ptt.on_key(PttKeyEvent::HoldVDown);
        assert_eq!(
            started,
            PttAction::Started {
                utterance_id: 1,
                trigger: PttTrigger::HoldV
            }
        );
        assert_eq!(ptt.state(), PttState::Listening);

        // Release immediately without speech -> Aborted
        let aborted = ptt.on_key(PttKeyEvent::HoldVUp);
        assert_eq!(
            aborted,
            PttAction::Aborted {
                utterance_id: 1,
                reason: AbortReason::EmptyUtterance
            }
        );
        assert_eq!(ptt.state(), PttState::Idle);

        // Hold V again, speak 200 ms, then release -> CommitUtterance
        assert!(matches!(
            ptt.on_key(PttKeyEvent::HoldVDown),
            PttAction::Started {
                utterance_id: 2,
                trigger: PttTrigger::HoldV
            }
        ));
        let speech = synth_tone_frame(16_000, 200, 500, 3500);
        assert_eq!(ptt.push_audio(&speech), PttAction::None);
        assert_eq!(ptt.speech_ms(), 200);

        let commit = ptt.on_key(PttKeyEvent::HoldVUp);
        assert_eq!(
            commit,
            PttAction::CommitUtterance {
                utterance_id: 2,
                speech_ms: 200,
                total_ms: 200,
                sample_count: 3200,
            }
        );
        assert_eq!(ptt.state(), PttState::Processing);
        assert_eq!(ptt.captured_pcm().len(), 3200);
    }

    #[test]
    fn ptt_super_space_auto_endpoints_after_trailing_silence_and_recovers_mid_pause() {
        let cfg = VadConfig {
            min_speech_ms: 100,
            trailing_silence_ms: 400,
            ..VadConfig::default()
        };
        let mut ptt = PttController::new(cfg);

        assert_eq!(
            ptt.on_key(PttKeyEvent::SuperSpacePress),
            PttAction::Started {
                utterance_id: 1,
                trigger: PttTrigger::SuperSpace
            }
        );

        let speech = synth_tone_frame(16_000, 150, 500, 3000);
        let silence = synth_silence_frame(16_000, 200);

        // Speech -> stays Listening
        assert_eq!(ptt.push_audio(&speech), PttAction::None);
        assert_eq!(ptt.state(), PttState::Listening);

        // 200 ms silence (< 400 ms) -> TrailingSilence, not committed yet
        assert_eq!(ptt.push_audio(&silence), PttAction::None);
        assert_eq!(ptt.state(), PttState::TrailingSilence);
        assert_eq!(ptt.trailing_silence_ms(), 200);

        // Speech resumes -> resets trailing silence, back to Listening
        assert_eq!(ptt.push_audio(&speech), PttAction::None);
        assert_eq!(ptt.state(), PttState::Listening);
        assert_eq!(ptt.trailing_silence_ms(), 0);

        // 200 ms + 200 ms silence (= 400 ms) -> auto-commit into Processing
        assert_eq!(ptt.push_audio(&silence), PttAction::None);
        assert_eq!(ptt.state(), PttState::TrailingSilence);
        let action = ptt.push_audio(&silence);
        assert_eq!(
            action,
            PttAction::CommitUtterance {
                utterance_id: 1,
                speech_ms: 300,
                total_ms: 900,
                sample_count: 14_400,
            }
        );
        assert_eq!(ptt.state(), PttState::Processing);
    }

    #[test]
    fn ptt_esc_cancels_listening_trailing_silence_and_processing() {
        let mut ptt = PttController::new(VadConfig::default());
        let speech = synth_tone_frame(16_000, 200, 500, 3000);
        let silence = synth_silence_frame(16_000, 200);

        // Cancel during Listening
        ptt.on_key(PttKeyEvent::HoldVDown);
        ptt.push_audio(&speech);
        assert_eq!(
            ptt.on_key(PttKeyEvent::CancelEsc),
            PttAction::Cancelled { utterance_id: 1 }
        );
        assert_eq!(ptt.state(), PttState::Idle);
        assert!(ptt.captured_pcm().is_empty());

        // Cancel during TrailingSilence
        ptt.on_key(PttKeyEvent::SuperSpacePress);
        ptt.push_audio(&speech);
        ptt.push_audio(&silence);
        assert_eq!(ptt.state(), PttState::TrailingSilence);
        assert_eq!(
            ptt.on_key(PttKeyEvent::CancelEsc),
            PttAction::Cancelled { utterance_id: 2 }
        );
        assert_eq!(ptt.state(), PttState::Idle);

        // Cancel during Processing
        ptt.on_key(PttKeyEvent::HoldVDown);
        ptt.push_audio(&speech);
        ptt.on_key(PttKeyEvent::HoldVUp);
        assert_eq!(ptt.state(), PttState::Processing);
        assert_eq!(
            ptt.on_key(PttKeyEvent::CancelEsc),
            PttAction::Cancelled { utterance_id: 3 }
        );
        assert_eq!(ptt.state(), PttState::Idle);
    }

    #[test]
    fn scancode_mapping_covers_hold_v_super_space_and_esc() {
        assert_eq!(
            PttKeyEvent::from_scancode(SCANCODE_V, false, true),
            Some(PttKeyEvent::HoldVDown)
        );
        assert_eq!(
            PttKeyEvent::from_scancode(SCANCODE_V, false, false),
            Some(PttKeyEvent::HoldVUp)
        );
        assert_eq!(
            PttKeyEvent::from_scancode(SCANCODE_SPACE, true, true),
            Some(PttKeyEvent::SuperSpacePress)
        );
        assert_eq!(PttKeyEvent::from_scancode(SCANCODE_SPACE, false, true), None);
        assert_eq!(
            PttKeyEvent::from_scancode(SCANCODE_ESC, false, true),
            Some(PttKeyEvent::CancelEsc)
        );
    }

    #[test]
    fn intent_router_classifies_splicy_commands() {
        let router = VoiceIntentRouter::new();

        let cut = router.route(1, "Cut dead air.").unwrap();
        assert_eq!(cut.target, IntentTarget::Splicy);
        assert_eq!(cut.intent, VoiceIntent::Splicy(SplicyIntent::CutDeadAir));

        let short = router.route(2, "Make a vertical short!").unwrap();
        assert_eq!(short.target, IntentTarget::Splicy);
        assert_eq!(
            short.intent,
            VoiceIntent::Splicy(SplicyIntent::MakeVerticalShort)
        );

        let cam2 = router.route(3, "switch to camera 2").unwrap();
        assert_eq!(
            cam2.intent,
            VoiceIntent::Splicy(SplicyIntent::SwitchCamera { camera: 2 })
        );

        let cam3 = router.route(4, "Switch to camera three").unwrap();
        assert_eq!(
            cam3.intent,
            VoiceIntent::Splicy(SplicyIntent::SwitchCamera { camera: 3 })
        );

        let fillers = router.route(5, "remove filler words").unwrap();
        assert_eq!(
            fillers.intent,
            VoiceIntent::Splicy(SplicyIntent::RemoveFillers)
        );
    }

    #[test]
    fn intent_router_classifies_spindle_commands_with_sexos_verbs() {
        let router = VoiceIntentRouter::new();

        let run = router.route(10, "run +net voice").unwrap();
        assert_eq!(run.target, IntentTarget::Spindle);
        assert_eq!(
            run.intent,
            VoiceIntent::Spindle(SpindleIntent::Run {
                command: String::from("+net voice")
            })
        );

        let graft = router.route(11, "graft splicy").unwrap();
        assert_eq!(
            graft.intent,
            VoiceIntent::Spindle(SpindleIntent::Graft {
                package: String::from("splicy")
            })
        );

        // Spoken alias "install" normalizes to canon "Graft".
        let graft_alias = router.route(12, "install patchwork").unwrap();
        assert_eq!(
            graft_alias.intent,
            VoiceIntent::Spindle(SpindleIntent::Graft {
                package: String::from("patchwork")
            })
        );

        let prune = router.route(13, "prune legacy-demo").unwrap();
        assert_eq!(
            prune.intent,
            VoiceIntent::Spindle(SpindleIntent::Prune {
                package: String::from("legacy-demo")
            })
        );

        assert_eq!(
            router.route(14, "hotswap").unwrap().intent,
            VoiceIntent::Spindle(SpindleIntent::Hotswap)
        );
        assert_eq!(
            router.route(15, "Reboot").unwrap().intent,
            VoiceIntent::Spindle(SpindleIntent::Reboot)
        );
    }

    #[test]
    fn intent_router_classifies_jot_silk_shell_and_vegavis_fallback() {
        let router = VoiceIntentRouter::new();

        // Jot dictation preserves original casing and punctuation.
        let jot = router
            .route(20, "dictate: Meet Andreas at 14:00 to review PKU gates.")
            .unwrap();
        assert_eq!(jot.target, IntentTarget::Jot);
        assert_eq!(
            jot.intent,
            VoiceIntent::Jot(JotIntent::Dictate {
                text: String::from("Meet Andreas at 14:00 to review PKU gates.")
            })
        );

        // Silk Shell intents
        let space = router.route(21, "switch to space 2").unwrap();
        assert_eq!(space.target, IntentTarget::SilkShell);
        assert_eq!(
            space.intent,
            VoiceIntent::SilkShell(SilkShellIntent::SwitchSpace {
                space: String::from("2")
            })
        );

        let night_on = router.route(22, "enable night shift").unwrap();
        assert_eq!(
            night_on.intent,
            VoiceIntent::SilkShell(SilkShellIntent::SetNightShift { enabled: true })
        );

        let night_off = router.route(23, "disable night shift").unwrap();
        assert_eq!(
            night_off.intent,
            VoiceIntent::SilkShell(SilkShellIntent::SetNightShift { enabled: false })
        );

        let lock = router.route(24, "lock screen").unwrap();
        assert_eq!(
            lock.intent,
            VoiceIntent::SilkShell(SilkShellIntent::LockScreen)
        );

        // Vegavis AI fallback
        let ai = router
            .route(25, "How does PKU isolate organs in SexOS?")
            .unwrap();
        assert_eq!(ai.target, IntentTarget::Vegavis);
        assert_eq!(
            ai.intent,
            VoiceIntent::Vegavis(VegavisIntent::Query {
                prompt: String::from("How does PKU isolate organs in SexOS?")
            })
        );
        assert!(ai.confidence_bps < cut_confidence(&router));

        // Blank / punctuation-only utterances return None
        assert!(router.route(26, "   ").is_none());
        assert!(router.route(27, "...").is_none());
    }

    fn cut_confidence(router: &VoiceIntentRouter) -> u16 {
        router.route(99, "cut dead air").unwrap().confidence_bps
    }

    #[test]
    fn end_to_end_ptt_endpoint_and_route_pipeline() {
        let cfg = VadConfig {
            min_speech_ms: 100,
            trailing_silence_ms: 300,
            ..VadConfig::default()
        };
        let mut ptt = PttController::new(cfg);
        let router = VoiceIntentRouter::new();

        ptt.on_key(PttKeyEvent::SuperSpacePress);
        ptt.push_audio(&synth_tone_frame(16_000, 200, 600, 4000));
        let commit = ptt.push_audio(&synth_silence_frame(16_000, 300));
        assert!(matches!(commit, PttAction::CommitUtterance { utterance_id: 1, .. }));
        assert_eq!(ptt.state(), PttState::Processing);

        let cmd = ptt
            .complete_processing("Switch to camera 2", &router)
            .expect("expected routed command");
        assert_eq!(ptt.state(), PttState::Idle);
        assert_eq!(cmd.utterance_id, 1);
        assert_eq!(cmd.target, IntentTarget::Splicy);
        assert_eq!(
            cmd.intent,
            VoiceIntent::Splicy(SplicyIntent::SwitchCamera { camera: 2 })
        );
    }

    #[test]
    fn ptt_max_utterance_cap_and_super_space_manual_toggle() {
        let cfg = VadConfig {
            min_speech_ms: 100,
            trailing_silence_ms: 500,
            max_utterance_ms: 300,
            ..VadConfig::default()
        };
        let mut ptt = PttController::new(cfg);
        let speech = synth_tone_frame(16_000, 150, 500, 3200);
        let silence = synth_silence_frame(16_000, 150);

        // Hit max_utterance_ms with only silence -> TimeoutNoSpeech
        ptt.on_key(PttKeyEvent::SuperSpacePress);
        assert_eq!(ptt.push_audio(&silence), PttAction::None);
        assert_eq!(
            ptt.push_audio(&silence),
            PttAction::Aborted {
                utterance_id: 1,
                reason: AbortReason::TimeoutNoSpeech,
            }
        );
        assert_eq!(ptt.state(), PttState::Idle);

        // Hit max_utterance_ms with continuous speech -> CommitUtterance
        ptt.on_key(PttKeyEvent::SuperSpacePress);
        assert_eq!(ptt.push_audio(&speech), PttAction::None);
        assert_eq!(
            ptt.push_audio(&speech),
            PttAction::CommitUtterance {
                utterance_id: 2,
                speech_ms: 300,
                total_ms: 300,
                sample_count: 4800,
            }
        );
        assert_eq!(ptt.state(), PttState::Processing);
        ptt.finish_processing();
        assert_eq!(ptt.state(), PttState::Idle);

        // Super+Space manual toggle off after speech -> CommitUtterance
        ptt.on_key(PttKeyEvent::SuperSpacePress);
        ptt.push_audio(&speech);
        assert!(matches!(
            ptt.on_key(PttKeyEvent::SuperSpacePress),
            PttAction::CommitUtterance { utterance_id: 3, .. }
        ));
    }

    #[test]
    fn isqrt_and_pcm_frame_edge_cases() {
        assert_eq!(isqrt_u64(0), 0);
        assert_eq!(isqrt_u64(1), 1);
        assert_eq!(isqrt_u64(2), 1);
        assert_eq!(isqrt_u64(4), 2);
        assert_eq!(isqrt_u64(1_000_000), 1000);
        assert_eq!(isqrt_u64(u64::MAX), 4_294_967_295);

        let empty = analyze_pcm_frame(&[], 16_000);
        assert_eq!(empty.rms, 0);
        assert_eq!(empty.duration_ms, 0);

        let single = analyze_pcm_frame(&[i16::MIN], 16_000);
        assert_eq!(single.peak, 32_768);
        assert_eq!(single.rms, 32_768);
        assert_eq!(single.zcr_permille, 0);
    }

    #[test]
    fn intent_router_handles_extra_splicy_spindle_and_shell_variants() {
        let router = VoiceIntentRouter::new();
        assert_eq!(
            router.route(30, "mark in").unwrap().intent,
            VoiceIntent::Splicy(SplicyIntent::MarkIn)
        );
        assert_eq!(
            router.route(31, "mark out").unwrap().intent,
            VoiceIntent::Splicy(SplicyIntent::MarkOut)
        );
        assert_eq!(
            router.route(32, "blade cut").unwrap().intent,
            VoiceIntent::Splicy(SplicyIntent::BladeCut)
        );
        assert_eq!(
            router.route(33, "uninstall old-demo").unwrap().intent,
            VoiceIntent::Spindle(SpindleIntent::Prune {
                package: String::from("old-demo")
            })
        );
        assert_eq!(
            router.route(34, "open Splicy").unwrap().intent,
            VoiceIntent::SilkShell(SilkShellIntent::OpenApp {
                name: String::from("Splicy")
            })
        );
    }
}
