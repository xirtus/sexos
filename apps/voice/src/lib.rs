// SPDX-License-Identifier: GPL-3.0-only
//! Voice library surface: OS-wide Push-to-Talk (`Hold V` / `Super+Space`)
//! controller, RMS + ZCR VAD endpointing, and multimodal intent router.
#![cfg_attr(feature = "sexos", no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod ptt_router;

pub use ptt_router::{
    analyze_pcm_frame, isqrt_u64, AbortReason, IntentTarget, JotIntent, PttAction, PttController,
    PttKeyEvent, PttState, PttTrigger, RoutedVoiceCommand, SilkShellIntent, SplicyIntent,
    SpindleIntent, VadConfig, VadDetector, VadFrameMetrics, VegavisIntent, VoiceIntent,
    VoiceIntentRouter, DEFAULT_MAX_UTTERANCE_MS, DEFAULT_MIN_SPEECH_MS, DEFAULT_RMS_THRESHOLD,
    DEFAULT_SAMPLE_RATE_HZ, DEFAULT_TRAILING_SILENCE_MS, DEFAULT_ZCR_MAX_PERMILLE,
    DEFAULT_ZCR_MIN_PERMILLE, SCANCODE_ESC, SCANCODE_SPACE, SCANCODE_V,
};
