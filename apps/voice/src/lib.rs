// SPDX-License-Identifier: GPL-3.0-only
//! Voice library surface: Push-to-Talk (`Hold V` / `Super+Space`) controller, RMS + ZCR
//! VAD endpointing, and multimodal intent router. The Voice program and the Shell don't
//! use it yet.
#![cfg_attr(feature = "sexos", no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod live_dictation;
pub mod ptt_router;
pub mod spectral_denoise;
pub mod vad_stream;

pub use live_dictation::{
    DesktopVoiceAction, DictationEvent, DictationOutcome, DictationStats, ParsedTranscript,
    VoiceCommandParser, VoiceDictationConfig, VoiceDictationPipeline,
};
pub use ptt_router::{
    analyze_pcm_frame, isqrt_u64, AbortReason, IntentTarget, JotIntent, PttAction, PttController,
    PttKeyEvent, PttState, PttTrigger, RoutedVoiceCommand, SilkShellIntent, SplicyIntent,
    SpindleIntent, VadConfig, VadDetector, VadFrameMetrics, VegavisIntent, VoiceIntent,
    VoiceIntentRouter, DEFAULT_MAX_UTTERANCE_MS, DEFAULT_MIN_SPEECH_MS, DEFAULT_RMS_THRESHOLD,
    DEFAULT_SAMPLE_RATE_HZ, DEFAULT_TRAILING_SILENCE_MS, DEFAULT_ZCR_MAX_PERMILLE,
    DEFAULT_ZCR_MIN_PERMILLE, SCANCODE_ESC, SCANCODE_SPACE, SCANCODE_V,
};
pub use spectral_denoise::{
    SpectralDenoiser, SpectralDenoiserConfig, DEFAULT_DD_ALPHA, DEFAULT_MIN_GAIN_DB,
    DEFAULT_NOISE_ALPHA, DEFAULT_OVERSUBTRACTION, FFT_SIZE, HOP_SIZE, NUM_BINS,
};
pub use vad_stream::{
    frame_log_energy_db, frame_zcr, FrameStats, StreamVad, StreamVadConfig, VadDecision, VadState,
    DEFAULT_FRAME_SAMPLES, DEFAULT_HANGOVER_FRAMES, DEFAULT_MIN_SPEECH_ENERGY_DB,
    DEFAULT_NOISE_BIAS_DB, DEFAULT_NOISE_WINDOW_FRAMES, DEFAULT_PRE_ROLL_FRAMES,
    DEFAULT_SNR_THRESHOLD_DB, DEFAULT_TRIGGER_FRAMES, DEFAULT_ZCR_MAX, DEFAULT_ZCR_MIN,
};
