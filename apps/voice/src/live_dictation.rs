// SPDX-License-Identifier: GPL-3.0-only
//! Unified live Push-to-Talk dictation pipeline (`VoiceDictationPipeline`).
//!
//! Pure `no_std` + `alloc` with `#![forbid(unsafe_code)]`, wiring:
//! - [`PttController`] (`Hold V` / `Super+Space` trigger & utterance endpointing)
//! - [`StreamVad`] (adaptive minimum-statistics noise floor + pre-roll syllable capture)
//! - [`SpectralDenoiser`] (256-point 50%-overlap STFT Wiener noise suppression)
//! - [`VoiceCommandParser`] (natural punctuation expansion & OS desktop voice actions)
//! - [`VoiceIntentRouter`] (multimodal SexOS app intent routing)
//! - [`DictationStats`] (utterance, pre-roll, denoising, command, and latency telemetry).

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use crate::ptt_router::{
    AbortReason, PttAction, PttController, PttKeyEvent, PttState, PttTrigger, RoutedVoiceCommand,
    VadConfig, VoiceIntentRouter,
};
use crate::spectral_denoise::{SpectralDenoiser, SpectralDenoiserConfig, HOP_SIZE};
use crate::vad_stream::{StreamVad, StreamVadConfig, VadState};

/// Threshold below unity gain (`1.0`) indicating active Wiener spectral attenuation.
const SUPPRESSION_GAIN_THRESHOLD: f32 = 0.999;

/// OS-level desktop actions recognized by [`VoiceCommandParser`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopVoiceAction {
    /// Undo the most recent user action ("undo that", "scratch that").
    Undo,
    /// Open the OS-wide Spotlight launcher ("open spotlight", "show spotlight").
    OpenSpotlight,
    /// Toggle Do Not Disturb mode ("toggle do not disturb", "do not disturb").
    ToggleDoNotDisturb,
    /// Mute system audio output ("mute audio", "mute sound", "mute volume").
    MuteAudio,
}

impl DesktopVoiceAction {
    /// Human-readable canonical label for logging and UI feedback.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Undo => "undo_that",
            Self::OpenSpotlight => "open_spotlight",
            Self::ToggleDoNotDisturb => "toggle_do_not_disturb",
            Self::MuteAudio => "mute_audio",
        }
    }
}

/// Post-processed transcript produced by [`VoiceCommandParser::parse`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedTranscript {
    /// Clean prose with natural punctuation expanded, ready for the focused
    /// application's text input. Empty when the utterance only contained
    /// desktop voice actions.
    pub text_input: String,
    /// Ordered OS desktop voice actions extracted from the utterance.
    pub actions: Vec<DesktopVoiceAction>,
    /// Number of spoken punctuation phrases expanded (e.g. `"period"` -> `.`).
    pub punctuation_expansions: u32,
}

impl ParsedTranscript {
    /// Returns `true` when there is prose to inject into the focused app.
    #[inline]
    pub fn has_text(&self) -> bool {
        !self.text_input.is_empty()
    }

    /// Returns `true` when at least one OS desktop voice action was extracted.
    #[inline]
    pub fn has_actions(&self) -> bool {
        !self.actions.is_empty()
    }

    /// Returns `true` when neither prose nor desktop actions were produced.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.text_input.is_empty() && self.actions.is_empty()
    }
}

/// Natural punctuation and OS desktop voice-action post-processor.
#[derive(Clone, Copy, Debug, Default)]
pub struct VoiceCommandParser;

impl VoiceCommandParser {
    /// Creates a new [`VoiceCommandParser`].
    pub const fn new() -> Self {
        Self
    }

    /// Parses a raw ASR transcript into clean focused-app prose (with spoken
    /// punctuation expanded) plus any extracted OS desktop voice actions.
    pub fn parse(&self, raw_transcript: &str) -> ParsedTranscript {
        let tokens: Vec<&str> = raw_transcript.split_whitespace().collect();
        if tokens.is_empty() {
            return ParsedTranscript {
                text_input: String::new(),
                actions: Vec::new(),
                punctuation_expansions: 0,
            };
        }

        let norm: Vec<String> = tokens.iter().map(|t| normalize_token(t)).collect();
        let mut text_input = String::with_capacity(raw_transcript.len());
        let mut actions = Vec::new();
        let mut punctuation_expansions: u32 = 0;

        let mut i = 0usize;
        while i < tokens.len() {
            // 1. Check 4-word desktop actions.
            if i + 4 <= tokens.len()
                && norm[i] == "toggle"
                && norm[i + 1] == "do"
                && norm[i + 2] == "not"
                && norm[i + 3] == "disturb"
            {
                actions.push(DesktopVoiceAction::ToggleDoNotDisturb);
                i += 4;
                continue;
            }

            // 2. Check 3-word desktop actions.
            if i + 3 <= tokens.len()
                && norm[i] == "do"
                && norm[i + 1] == "not"
                && norm[i + 2] == "disturb"
            {
                actions.push(DesktopVoiceAction::ToggleDoNotDisturb);
                i += 3;
                continue;
            }

            // 3. Check 2-word desktop actions and 2-word punctuation.
            if i + 2 <= tokens.len() {
                match (norm[i].as_str(), norm[i + 1].as_str()) {
                    ("undo", "that") | ("scratch", "that") => {
                        actions.push(DesktopVoiceAction::Undo);
                        i += 2;
                        continue;
                    }
                    ("open", "spotlight") | ("show", "spotlight") | ("launch", "spotlight") => {
                        actions.push(DesktopVoiceAction::OpenSpotlight);
                        i += 2;
                        continue;
                    }
                    ("mute", "audio") | ("mute", "sound") | ("mute", "volume") => {
                        actions.push(DesktopVoiceAction::MuteAudio);
                        i += 2;
                        continue;
                    }
                    ("new", "line") | ("next", "line") => {
                        push_newline(&mut text_input, "\n");
                        punctuation_expansions = punctuation_expansions.saturating_add(1);
                        i += 2;
                        continue;
                    }
                    ("new", "paragraph") => {
                        push_newline(&mut text_input, "\n\n");
                        punctuation_expansions = punctuation_expansions.saturating_add(1);
                        i += 2;
                        continue;
                    }
                    ("question", "mark") => {
                        push_attached_punct(&mut text_input, '?');
                        punctuation_expansions = punctuation_expansions.saturating_add(1);
                        i += 2;
                        continue;
                    }
                    ("exclamation", "mark") | ("exclamation", "point") => {
                        push_attached_punct(&mut text_input, '!');
                        punctuation_expansions = punctuation_expansions.saturating_add(1);
                        i += 2;
                        continue;
                    }
                    _ => {}
                }
            }

            // 4. Check 1-word natural punctuation.
            match norm[i].as_str() {
                "period" | "fullstop" => {
                    push_attached_punct(&mut text_input, '.');
                    punctuation_expansions = punctuation_expansions.saturating_add(1);
                    i += 1;
                    continue;
                }
                "comma" => {
                    push_attached_punct(&mut text_input, ',');
                    punctuation_expansions = punctuation_expansions.saturating_add(1);
                    i += 1;
                    continue;
                }
                "colon" => {
                    push_attached_punct(&mut text_input, ':');
                    punctuation_expansions = punctuation_expansions.saturating_add(1);
                    i += 1;
                    continue;
                }
                "semicolon" => {
                    push_attached_punct(&mut text_input, ';');
                    punctuation_expansions = punctuation_expansions.saturating_add(1);
                    i += 1;
                    continue;
                }
                "newline" => {
                    push_newline(&mut text_input, "\n");
                    punctuation_expansions = punctuation_expansions.saturating_add(1);
                    i += 1;
                    continue;
                }
                _ => {}
            }

            // 5. Normal prose token: preserve original casing and spacing.
            if !text_input.is_empty() && !text_input.ends_with('\n') && !text_input.ends_with(' ') {
                text_input.push(' ');
            }
            text_input.push_str(tokens[i]);
            i += 1;
        }

        // Trim any trailing spaces while preserving intentional trailing newlines.
        while text_input.ends_with(' ') {
            text_input.pop();
        }

        ParsedTranscript {
            text_input,
            actions,
            punctuation_expansions,
        }
    }
}

fn normalize_token(token: &str) -> String {
    let trimmed = token.trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | '"' | '\''));
    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        out.push(ch.to_ascii_lowercase());
    }
    out
}

fn push_attached_punct(out: &mut String, ch: char) {
    while out.ends_with(' ') {
        out.pop();
    }
    out.push(ch);
}

fn push_newline(out: &mut String, nl: &str) {
    while out.ends_with(' ') {
        out.pop();
    }
    out.push_str(nl);
}

/// Cumulative statistics tracked by [`VoiceDictationPipeline`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DictationStats {
    /// Total completed utterances transcribed and dispatched.
    pub utterances: u64,
    /// Total pre-roll frames rescued from [`StreamVad`] on speech onset.
    pub pre_roll_frames_rescued: u64,
    /// Total 128-sample hops where [`SpectralDenoiser`] applied Wiener noise suppression.
    pub noise_suppressed_frames: u64,
    /// Total OS desktop voice actions executed across all utterances.
    pub commands_executed: u64,
    /// Running average end-to-end transcription latency in milliseconds.
    pub avg_latency_ms: f32,
    total_latency_ms: u64,
    latency_samples: u64,
}

impl DictationStats {
    /// Records an utterance transcription latency observation and updates `avg_latency_ms`.
    pub fn record_latency_ms(&mut self, latency_ms: u32) {
        self.total_latency_ms = self.total_latency_ms.saturating_add(latency_ms as u64);
        self.latency_samples = self.latency_samples.saturating_add(1);
        self.avg_latency_ms = (self.total_latency_ms as f32) / (self.latency_samples as f32);
    }

    /// Returns total accumulated latency in milliseconds.
    #[inline]
    pub const fn total_latency_ms(&self) -> u64 {
        self.total_latency_ms
    }

    /// Returns total latency observations recorded.
    #[inline]
    pub const fn latency_samples(&self) -> u64 {
        self.latency_samples
    }
}

/// Configuration for [`VoiceDictationPipeline`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceDictationConfig {
    /// Push-to-Talk & endpointing configuration (`Hold V` / `Super+Space`).
    pub ptt_vad: VadConfig,
    /// Streaming adaptive VAD configuration (`frame_samples` is locked to [`HOP_SIZE`]).
    pub stream_vad: StreamVadConfig,
    /// STFT Wiener spectral denoiser configuration.
    pub denoiser: SpectralDenoiserConfig,
}

impl Default for VoiceDictationConfig {
    fn default() -> Self {
        Self {
            ptt_vad: VadConfig::default(),
            stream_vad: StreamVadConfig {
                frame_samples: HOP_SIZE,
                ..StreamVadConfig::default()
            },
            denoiser: SpectralDenoiserConfig::default(),
        }
    }
}

/// Lifecycle event emitted by [`VoiceDictationPipeline::on_key`] or
/// [`VoiceDictationPipeline::push_audio`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictationEvent {
    /// No external state transition required.
    None,
    /// Capture started (`Hold V` or `Super+Space`).
    Started {
        utterance_id: u64,
        trigger: PttTrigger,
    },
    /// Utterance committed with denoised speech PCM ready for ASR.
    /// Read audio via [`VoiceDictationPipeline::ready_pcm`] and complete with
    /// [`VoiceDictationPipeline::complete_transcription`].
    UtteranceReady {
        utterance_id: u64,
        speech_ms: u32,
        total_ms: u32,
        sample_count: usize,
        pre_roll_frames_rescued: usize,
    },
    /// Active listening or processing was cancelled via `Esc`.
    Cancelled { utterance_id: u64 },
    /// Capture ended without usable speech (silence rejected).
    Aborted {
        utterance_id: u64,
        reason: AbortReason,
    },
}

/// Final post-processed dictation output returned by
/// [`VoiceDictationPipeline::complete_transcription`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictationOutcome {
    /// Utterance identifier assigned by [`PttController`].
    pub utterance_id: u64,
    /// Raw ASR transcript prior to post-processing.
    pub raw_transcript: String,
    /// Clean prose destined for the focused application's text input.
    pub text_input: String,
    /// OS desktop voice actions extracted from the utterance.
    pub actions: Vec<DesktopVoiceAction>,
    /// Number of natural punctuation phrases expanded.
    pub punctuation_expansions: u32,
    /// Optional multimodal intent routed via [`VoiceIntentRouter`] when
    /// `text_input` is non-empty and no desktop action was extracted.
    pub routed_intent: Option<RoutedVoiceCommand>,
    /// Reported transcription latency in milliseconds.
    pub latency_ms: u32,
}

/// Unified live Push-to-Talk dictation pipeline wiring `PttController`,
/// `StreamVad`, `SpectralDenoiser`, and `VoiceCommandParser`.
#[derive(Clone, Debug)]
pub struct VoiceDictationPipeline {
    ptt: PttController,
    vad: StreamVad,
    denoiser: SpectralDenoiser,
    parser: VoiceCommandParser,
    intent_router: VoiceIntentRouter,
    stats: DictationStats,
    pending_pcm: Vec<i16>,
    utterance_pcm: Vec<i16>,
    pre_roll_rescued_this_utterance: bool,
    utterance_pre_roll_rescued: usize,
}

impl VoiceDictationPipeline {
    /// Creates a new [`VoiceDictationPipeline`] with the given configuration.
    pub fn new(mut config: VoiceDictationConfig) -> Self {
        config.stream_vad.frame_samples = HOP_SIZE;
        Self {
            ptt: PttController::new(config.ptt_vad),
            vad: StreamVad::new(config.stream_vad),
            denoiser: SpectralDenoiser::new(config.denoiser),
            parser: VoiceCommandParser::new(),
            intent_router: VoiceIntentRouter::new(),
            stats: DictationStats::default(),
            pending_pcm: Vec::new(),
            utterance_pcm: Vec::new(),
            pre_roll_rescued_this_utterance: false,
            utterance_pre_roll_rescued: 0,
        }
    }

    /// Creates a [`VoiceDictationPipeline`] with [`VoiceDictationConfig::default`].
    pub fn with_defaults() -> Self {
        Self::new(VoiceDictationConfig::default())
    }

    /// Returns the current Push-to-Talk state.
    #[inline]
    pub const fn state(&self) -> PttState {
        self.ptt.state()
    }

    /// Returns the active Push-to-Talk trigger, if listening.
    #[inline]
    pub const fn active_trigger(&self) -> Option<PttTrigger> {
        self.ptt.active_trigger()
    }

    /// Returns the current [`StreamVad`] state.
    #[inline]
    pub const fn vad_state(&self) -> VadState {
        self.vad.state()
    }

    /// Returns the current tracked adaptive noise floor in dBFS.
    #[inline]
    pub fn noise_floor_db(&self) -> f32 {
        self.vad.noise_floor_db()
    }

    /// Returns `true` once [`SpectralDenoiser`] has seeded its noise PSD.
    #[inline]
    pub const fn is_noise_initialized(&self) -> bool {
        self.denoiser.is_noise_initialized()
    }

    /// Returns a snapshot of cumulative [`DictationStats`].
    #[inline]
    pub const fn stats(&self) -> DictationStats {
        self.stats
    }

    /// Returns the denoised mono 16-bit PCM buffer captured for the active or
    /// committed utterance (including any rescued pre-roll frames).
    #[inline]
    pub fn ready_pcm(&self) -> &[i16] {
        &self.utterance_pcm
    }

    /// Resets the entire pipeline, including VAD, denoiser, PTT controller, and stats.
    pub fn reset(&mut self) {
        let cfg = self.ptt.vad_config();
        self.ptt = PttController::new(cfg);
        self.vad.reset();
        self.denoiser.reset();
        self.stats = DictationStats::default();
        self.pending_pcm.clear();
        self.utterance_pcm.clear();
        self.pre_roll_rescued_this_utterance = false;
        self.utterance_pre_roll_rescued = 0;
    }

    /// Maps a PS/2 set-1 scancode + `Super` modifier into a [`PttKeyEvent`] and
    /// feeds it into [`Self::on_key`].
    pub fn on_scancode(&mut self, code: u8, super_held: bool, pressed: bool) -> DictationEvent {
        match PttKeyEvent::from_scancode(code, super_held, pressed) {
            Some(ev) => self.on_key(ev),
            None => DictationEvent::None,
        }
    }

    /// Handles a Push-to-Talk key event (`Hold V`, `Super+Space`, or `Esc`).
    pub fn on_key(&mut self, event: PttKeyEvent) -> DictationEvent {
        let action = self.ptt.on_key(event);
        match action {
            PttAction::None => DictationEvent::None,
            PttAction::Started {
                utterance_id,
                trigger,
            } => {
                self.utterance_pcm.clear();
                self.pre_roll_rescued_this_utterance = false;
                self.utterance_pre_roll_rescued = 0;
                DictationEvent::Started {
                    utterance_id,
                    trigger,
                }
            }
            PttAction::CommitUtterance {
                utterance_id,
                speech_ms,
                total_ms,
                ..
            } => {
                self.pending_pcm.clear();
                DictationEvent::UtteranceReady {
                    utterance_id,
                    speech_ms,
                    total_ms,
                    sample_count: self.utterance_pcm.len(),
                    pre_roll_frames_rescued: self.utterance_pre_roll_rescued,
                }
            }
            PttAction::Cancelled { utterance_id } => {
                self.clear_active_buffers();
                DictationEvent::Cancelled { utterance_id }
            }
            PttAction::Aborted {
                utterance_id,
                reason,
            } => {
                self.clear_active_buffers();
                DictationEvent::Aborted {
                    utterance_id,
                    reason,
                }
            }
        }
    }

    /// Streams mono 16-bit PCM audio through the pipeline in 128-sample STFT hops.
    ///
    /// - While `Idle`: continuously updates [`StreamVad`]'s adaptive noise floor,
    ///   fills the pre-roll ring buffer, and trains [`SpectralDenoiser`]'s noise PSD.
    /// - While `Listening` / `TrailingSilence`: rescues pre-roll frames on speech
    ///   onset, applies STFT Wiener noise suppression, buffers clean speech PCM,
    ///   and drives [`PttController`] endpointing.
    /// - While `Processing`: ignores incoming frames until transcription completes.
    pub fn push_audio(&mut self, samples: &[i16]) -> DictationEvent {
        if samples.is_empty() || self.ptt.state() == PttState::Processing {
            return DictationEvent::None;
        }

        self.pending_pcm.extend_from_slice(samples);
        let mut hop = [0i16; HOP_SIZE];

        while self.pending_pcm.len() >= HOP_SIZE {
            hop.copy_from_slice(&self.pending_pcm[..HOP_SIZE]);
            self.pending_pcm.drain(..HOP_SIZE);

            match self.ptt.state() {
                PttState::Idle => {
                    let dec = self.vad.process_frame(&hop);
                    let _ = self.denoiser.process_hop_i16(&hop, dec.is_speech);
                    self.record_suppression_if_active();
                }
                PttState::Listening | PttState::TrailingSilence => {
                    let dec = self.vad.process_frame(&hop);

                    // Rescue pre-roll syllable frames once on speech onset.
                    if !self.pre_roll_rescued_this_utterance
                        && dec.is_speech
                        && self.vad.pre_roll_len_frames() > 0
                    {
                        let pre_roll = self.vad.take_pre_roll();
                        let rescued_frames = pre_roll.len() / HOP_SIZE;
                        self.pre_roll_rescued_this_utterance = true;
                        self.utterance_pre_roll_rescued = rescued_frames;
                        self.stats.pre_roll_frames_rescued = self
                            .stats
                            .pre_roll_frames_rescued
                            .saturating_add(rescued_frames as u64);

                        let mut pre_hop = [0i16; HOP_SIZE];
                        for chunk in pre_roll.chunks_exact(HOP_SIZE) {
                            pre_hop.copy_from_slice(chunk);
                            let denoised_pre = self.denoiser.process_hop_i16(&pre_hop, true);
                            self.record_suppression_if_active();
                            self.utterance_pcm.extend_from_slice(&denoised_pre);
                            let action = self.ptt.push_audio(&denoised_pre);
                            if let Some(ev) = self.handle_ptt_audio_action(action) {
                                return ev;
                            }
                        }
                    }

                    let denoised = self.denoiser.process_hop_i16(&hop, dec.is_speech);
                    self.record_suppression_if_active();

                    let ptt_action = if dec.is_speech {
                        self.utterance_pcm.extend_from_slice(&denoised);
                        self.ptt.push_audio(&denoised)
                    } else {
                        // Feed silence into PttController so adaptive VAD noise rejection
                        // is authoritative even when ambient noise rises above static RMS.
                        let silence = [0i16; HOP_SIZE];
                        self.ptt.push_audio(&silence)
                    };

                    if let Some(ev) = self.handle_ptt_audio_action(ptt_action) {
                        return ev;
                    }
                }
                PttState::Processing => {
                    self.pending_pcm.clear();
                    return DictationEvent::None;
                }
            }
        }

        DictationEvent::None
    }

    /// Completes `Processing` with a raw ASR transcript and latency measurement,
    /// runs [`VoiceCommandParser`], updates [`DictationStats`], and returns to `Idle`.
    pub fn complete_transcription(
        &mut self,
        raw_transcript: &str,
        latency_ms: u32,
    ) -> Option<DictationOutcome> {
        if self.ptt.state() != PttState::Processing {
            return None;
        }

        let utterance_id = self.ptt.utterance_id();
        self.ptt.finish_processing();
        self.clear_active_buffers();

        let parsed = self.parser.parse(raw_transcript);
        let routed_intent = if !parsed.has_actions() && parsed.has_text() {
            self.intent_router.route(utterance_id, &parsed.text_input)
        } else {
            None
        };

        self.stats.utterances = self.stats.utterances.saturating_add(1);
        self.stats.commands_executed = self
            .stats
            .commands_executed
            .saturating_add(parsed.actions.len() as u64);
        self.stats.record_latency_ms(latency_ms);

        Some(DictationOutcome {
            utterance_id,
            raw_transcript: String::from(raw_transcript),
            text_input: parsed.text_input,
            actions: parsed.actions,
            punctuation_expansions: parsed.punctuation_expansions,
            routed_intent,
            latency_ms,
        })
    }

    /// Aborts an in-flight transcription (e.g. ASR worker error) and returns to `Idle`.
    pub fn abort_transcription(&mut self) {
        self.ptt.finish_processing();
        self.clear_active_buffers();
    }

    fn record_suppression_if_active(&mut self) {
        if self.denoiser.is_noise_initialized()
            && self
                .denoiser
                .last_gains()
                .iter()
                .any(|&g| g < SUPPRESSION_GAIN_THRESHOLD)
        {
            self.stats.noise_suppressed_frames =
                self.stats.noise_suppressed_frames.saturating_add(1);
        }
    }

    fn handle_ptt_audio_action(&mut self, action: PttAction) -> Option<DictationEvent> {
        match action {
            PttAction::None | PttAction::Started { .. } => None,
            PttAction::CommitUtterance {
                utterance_id,
                speech_ms,
                total_ms,
                ..
            } => {
                self.pending_pcm.clear();
                Some(DictationEvent::UtteranceReady {
                    utterance_id,
                    speech_ms,
                    total_ms,
                    sample_count: self.utterance_pcm.len(),
                    pre_roll_frames_rescued: self.utterance_pre_roll_rescued,
                })
            }
            PttAction::Aborted {
                utterance_id,
                reason,
            } => {
                self.clear_active_buffers();
                Some(DictationEvent::Aborted {
                    utterance_id,
                    reason,
                })
            }
            PttAction::Cancelled { utterance_id } => {
                self.clear_active_buffers();
                Some(DictationEvent::Cancelled { utterance_id })
            }
        }
    }

    fn clear_active_buffers(&mut self) {
        self.pending_pcm.clear();
        self.utterance_pcm.clear();
        self.pre_roll_rescued_this_utterance = false;
        self.utterance_pre_roll_rescued = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use crate::ptt_router::{SCANCODE_ESC, SCANCODE_SPACE, SCANCODE_V};

    /// Deterministic voice-like 400 Hz triangle wave (ZCR ≈ 0.05 at 16 kHz).
    fn speech_pcm(len: usize, amplitude: i16, phase_offset: usize) -> Vec<i16> {
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            let idx = (phase_offset + i) % 40;
            let v = if idx < 10 {
                (idx as f32) / 10.0
            } else if idx < 30 {
                1.0 - ((idx - 10) as f32) / 10.0
            } else {
                -1.0 + ((idx - 30) as f32) / 10.0
            };
            out.push((v * (amplitude as f32)) as i16);
        }
        out
    }

    /// Deterministic broadband noise using a 64-bit LCG.
    fn noise_pcm(len: usize, amplitude: i16, seed: &mut u64) -> Vec<i16> {
        let mut out = Vec::with_capacity(len);
        let amp = amplitude as i64;
        for _ in 0..len {
            *seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let raw = ((*seed >> 33) as i64) - (1i64 << 30);
            let sample = (raw * amp) / (1i64 << 30);
            out.push(sample.clamp(i16::MIN as i64, i16::MAX as i64) as i16);
        }
        out
    }

    /// Mixes speech and broadband noise with saturation clamping.
    fn mix_pcm(a: &[i16], b: &[i16]) -> Vec<i16> {
        a.iter()
            .zip(b.iter())
            .map(|(&x, &y)| (x as i32 + y as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16)
            .collect()
    }

    #[test]
    fn ptt_hold_v_end_to_end_with_preroll_and_spectral_denoising() {
        let cfg = VoiceDictationConfig {
            stream_vad: StreamVadConfig {
                frame_samples: HOP_SIZE,
                trigger_frames: 3,
                pre_roll_frames: 6,
                hangover_frames: 4,
                ..StreamVadConfig::default()
            },
            ..VoiceDictationConfig::default()
        };
        let mut pipe = VoiceDictationPipeline::new(cfg);
        let mut seed = 0x1122_3344_5566_7788u64;

        // 1. Feed ambient noise while Idle to calibrate adaptive noise floor,
        //    seed SpectralDenoiser noise PSD, and fill pre-roll ring.
        let ambient = noise_pcm(20 * HOP_SIZE, 120, &mut seed);
        assert_eq!(pipe.push_audio(&ambient), DictationEvent::None);
        assert_eq!(pipe.state(), PttState::Idle);
        assert!(pipe.is_noise_initialized());
        assert!(pipe.stats().noise_suppressed_frames > 0);

        // 2. Press Hold V via scancode.
        assert_eq!(
            pipe.on_scancode(SCANCODE_V, false, true),
            DictationEvent::Started {
                utterance_id: 1,
                trigger: PttTrigger::HoldV,
            }
        );
        assert_eq!(pipe.state(), PttState::Listening);

        // 3. Stream 30 hops (240 ms) of speech mixed with background noise.
        let speech = speech_pcm(30 * HOP_SIZE, 9000, 0);
        let bg = noise_pcm(30 * HOP_SIZE, 120, &mut seed);
        let noisy_speech = mix_pcm(&speech, &bg);
        assert_eq!(pipe.push_audio(&noisy_speech), DictationEvent::None);

        // 4. Release Hold V -> commits utterance with rescued pre-roll frames.
        let ev = pipe.on_scancode(SCANCODE_V, false, false);
        match ev {
            DictationEvent::UtteranceReady {
                utterance_id,
                speech_ms,
                sample_count,
                pre_roll_frames_rescued,
                ..
            } => {
                assert_eq!(utterance_id, 1);
                assert!(speech_ms >= 120, "expected >= 120 ms speech, got {speech_ms}");
                assert_eq!(pre_roll_frames_rescued, 6);
                assert_eq!(sample_count, pipe.ready_pcm().len());
                // Rescued pre-roll (6 hops) + active speech hops (>= 28 hops).
                assert!(sample_count >= 30 * HOP_SIZE);
            }
            other => panic!("expected UtteranceReady, got {other:?}"),
        }
        assert_eq!(pipe.state(), PttState::Processing);

        // 5. Complete transcription with prose + natural punctuation.
        let outcome = pipe
            .complete_transcription("Hello world comma this is live dictation period", 42)
            .expect("processing outcome");
        assert_eq!(outcome.utterance_id, 1);
        assert_eq!(outcome.text_input, "Hello world, this is live dictation.");
        assert!(outcome.actions.is_empty());
        assert_eq!(outcome.punctuation_expansions, 2);
        assert_eq!(outcome.latency_ms, 42);
        assert_eq!(pipe.state(), PttState::Idle);
        assert!(pipe.ready_pcm().is_empty());

        let stats = pipe.stats();
        assert_eq!(stats.utterances, 1);
        assert_eq!(stats.pre_roll_frames_rescued, 6);
        assert!(stats.noise_suppressed_frames >= 20);
        assert_eq!(stats.commands_executed, 0);
        assert!((stats.avg_latency_ms - 42.0).abs() < 1.0e-4);
    }

    #[test]
    fn silence_and_stationary_noise_are_rejected_without_committing() {
        let mut pipe = VoiceDictationPipeline::with_defaults();
        let mut seed = 0xCAFE_BABE_1234u64;

        // Warm up with elevated stationary background noise (amplitude 600).
        let warmup = noise_pcm(40 * HOP_SIZE, 600, &mut seed);
        assert_eq!(pipe.push_audio(&warmup), DictationEvent::None);
        assert!(pipe.is_noise_initialized());

        // Start Hold V and feed only more of the same stationary noise + pure silence.
        assert_eq!(
            pipe.on_key(PttKeyEvent::HoldVDown),
            DictationEvent::Started {
                utterance_id: 1,
                trigger: PttTrigger::HoldV,
            }
        );
        let more_noise = noise_pcm(25 * HOP_SIZE, 600, &mut seed);
        assert_eq!(pipe.push_audio(&more_noise), DictationEvent::None);
        let zeros = vec![0i16; 10 * HOP_SIZE];
        assert_eq!(pipe.push_audio(&zeros), DictationEvent::None);

        // Releasing Hold V must abort as EmptyUtterance (no speech captured).
        assert_eq!(
            pipe.on_key(PttKeyEvent::HoldVUp),
            DictationEvent::Aborted {
                utterance_id: 1,
                reason: AbortReason::EmptyUtterance,
            }
        );
        assert_eq!(pipe.state(), PttState::Idle);
        assert!(pipe.ready_pcm().is_empty());
        assert_eq!(pipe.stats().utterances, 0);
        assert_eq!(pipe.stats().pre_roll_frames_rescued, 0);
    }

    #[test]
    fn voice_command_parser_expands_natural_punctuation() {
        let parser = VoiceCommandParser::new();

        let p1 = parser.parse("Hello comma world period");
        assert_eq!(p1.text_input, "Hello, world.");
        assert!(p1.actions.is_empty());
        assert_eq!(p1.punctuation_expansions, 2);

        let p2 = parser.parse("First line period new line Second line question mark");
        assert_eq!(p2.text_input, "First line.\nSecond line?");
        assert!(p2.actions.is_empty());
        assert_eq!(p2.punctuation_expansions, 3);

        let p3 = parser.parse(
            "Ship it exclamation mark new paragraph Note colon tests pass semicolon zero warnings period",
        );
        assert_eq!(
            p3.text_input,
            "Ship it!\n\nNote: tests pass; zero warnings."
        );
        assert_eq!(p3.punctuation_expansions, 5);

        // Normal prose without keywords passes through untouched.
        let p4 = parser.parse("SexOS kernel compiles cleanly");
        assert_eq!(p4.text_input, "SexOS kernel compiles cleanly");
        assert_eq!(p4.punctuation_expansions, 0);
        assert!(p4.actions.is_empty());
    }

    #[test]
    fn voice_command_parser_extracts_os_desktop_actions() {
        let parser = VoiceCommandParser::new();

        let undo = parser.parse("undo that");
        assert_eq!(undo.text_input, "");
        assert_eq!(undo.actions, vec![DesktopVoiceAction::Undo]);
        assert!(!undo.has_text());
        assert!(undo.has_actions());

        let spotlight = parser.parse("Open Spotlight.");
        assert_eq!(spotlight.text_input, "");
        assert_eq!(spotlight.actions, vec![DesktopVoiceAction::OpenSpotlight]);

        let dnd = parser.parse("Toggle Do Not Disturb!");
        assert_eq!(dnd.text_input, "");
        assert_eq!(dnd.actions, vec![DesktopVoiceAction::ToggleDoNotDisturb]);

        let mute = parser.parse("mute audio");
        assert_eq!(mute.text_input, "");
        assert_eq!(mute.actions, vec![DesktopVoiceAction::MuteAudio]);

        // Mixed prose + trailing OS action in a single utterance.
        let mixed = parser.parse("Draft saved period open spotlight");
        assert_eq!(mixed.text_input, "Draft saved.");
        assert_eq!(mixed.actions, vec![DesktopVoiceAction::OpenSpotlight]);
        assert_eq!(mixed.punctuation_expansions, 1);

        // Chained OS actions.
        let chained = parser.parse("mute audio toggle do not disturb");
        assert_eq!(chained.text_input, "");
        assert_eq!(
            chained.actions,
            vec![
                DesktopVoiceAction::MuteAudio,
                DesktopVoiceAction::ToggleDoNotDisturb,
            ]
        );
    }

    #[test]
    fn super_space_auto_endpoints_and_stats_account_across_multiple_utterances() {
        let cfg = VoiceDictationConfig {
            ptt_vad: VadConfig {
                min_speech_ms: 80,
                trailing_silence_ms: 160,
                ..VadConfig::default()
            },
            stream_vad: StreamVadConfig {
                frame_samples: HOP_SIZE,
                trigger_frames: 2,
                hangover_frames: 2,
                pre_roll_frames: 4,
                ..StreamVadConfig::default()
            },
            ..VoiceDictationConfig::default()
        };
        let mut pipe = VoiceDictationPipeline::new(cfg);
        let mut seed = 0xDEAD_BEEF_9999u64;

        // Ambient calibration.
        let ambient = noise_pcm(16 * HOP_SIZE, 80, &mut seed);
        pipe.push_audio(&ambient);

        // Utterance 1: Super+Space hands-free capture with auto trailing-silence commit.
        assert_eq!(
            pipe.on_scancode(SCANCODE_SPACE, true, true),
            DictationEvent::Started {
                utterance_id: 1,
                trigger: PttTrigger::SuperSpace,
            }
        );

        let speech1 = speech_pcm(20 * HOP_SIZE, 8500, 0);
        assert_eq!(pipe.push_audio(&speech1), DictationEvent::None);

        // Feed trailing noise/silence until auto-endpoint triggers.
        let tail = noise_pcm(30 * HOP_SIZE, 80, &mut seed);
        let ev1 = pipe.push_audio(&tail);
        assert!(
            matches!(
                ev1,
                DictationEvent::UtteranceReady {
                    utterance_id: 1,
                    pre_roll_frames_rescued: 4,
                    ..
                }
            ),
            "expected auto-endpoint UtteranceReady, got {ev1:?}"
        );

        let out1 = pipe
            .complete_transcription("toggle do not disturb", 30)
            .expect("outcome 1");
        assert_eq!(out1.actions, vec![DesktopVoiceAction::ToggleDoNotDisturb]);
        assert!(out1.text_input.is_empty());
        assert!(out1.routed_intent.is_none());

        // Utterance 2: Hold V with prose + command, plus latency averaging.
        let idle_gap = noise_pcm(10 * HOP_SIZE, 80, &mut seed);
        pipe.push_audio(&idle_gap);

        assert_eq!(
            pipe.on_key(PttKeyEvent::HoldVDown),
            DictationEvent::Started {
                utterance_id: 2,
                trigger: PttTrigger::HoldV,
            }
        );
        let speech2 = speech_pcm(20 * HOP_SIZE, 8500, 128);
        assert_eq!(pipe.push_audio(&speech2), DictationEvent::None);
        let ev2 = pipe.on_key(PttKeyEvent::HoldVUp);
        assert!(matches!(
            ev2,
            DictationEvent::UtteranceReady {
                utterance_id: 2,
                pre_roll_frames_rescued: 4,
                ..
            }
        ));

        let out2 = pipe
            .complete_transcription("undo that mute audio", 50)
            .expect("outcome 2");
        assert_eq!(
            out2.actions,
            vec![DesktopVoiceAction::Undo, DesktopVoiceAction::MuteAudio]
        );

        // Verify cumulative stats accounting.
        let stats = pipe.stats();
        assert_eq!(stats.utterances, 2);
        assert_eq!(stats.pre_roll_frames_rescued, 8);
        assert!(stats.noise_suppressed_frames > 0);
        assert_eq!(stats.commands_executed, 3);
        assert_eq!(stats.total_latency_ms(), 80);
        assert_eq!(stats.latency_samples(), 2);
        assert!((stats.avg_latency_ms - 40.0).abs() < 1.0e-4);
    }

    #[test]
    fn esc_cancels_and_reset_clears_pipeline_state() {
        let mut pipe = VoiceDictationPipeline::with_defaults();
        let mut seed = 0x7777_8888u64;

        pipe.push_audio(&noise_pcm(12 * HOP_SIZE, 50, &mut seed));
        assert_eq!(
            pipe.on_scancode(SCANCODE_V, false, true),
            DictationEvent::Started {
                utterance_id: 1,
                trigger: PttTrigger::HoldV,
            }
        );
        pipe.push_audio(&speech_pcm(10 * HOP_SIZE, 8000, 0));

        assert_eq!(
            pipe.on_scancode(SCANCODE_ESC, false, true),
            DictationEvent::Cancelled { utterance_id: 1 }
        );
        assert_eq!(pipe.state(), PttState::Idle);
        assert!(pipe.ready_pcm().is_empty());
        assert_eq!(pipe.stats().utterances, 0);

        pipe.reset();
        assert!(!pipe.is_noise_initialized());
        assert_eq!(pipe.stats(), DictationStats::default());
    }
}
