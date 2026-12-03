// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

/// Minimal Collar service constant shim for `servers/collar/src/ai_agent_guard.rs`.
#[allow(dead_code)]
mod service {
    pub const SILK_SHELL_PD: u32 = 3;
}

#[allow(dead_code)]
#[path = "../../crates/sex-speech/src/mel_spectrogram.rs"]
mod mel_spectrogram;

#[allow(dead_code)]
#[path = "../../crates/sex-speech/src/whisper_decoder.rs"]
mod whisper_decoder;

#[allow(dead_code)]
#[path = "../../crates/sex-voice/src/phoneme_g2p.rs"]
mod phoneme_g2p;

#[allow(dead_code)]
#[path = "../../crates/sex-voice/src/tts_synthesizer.rs"]
mod tts_synthesizer;

#[allow(dead_code)]
#[path = "../../servers/collar/src/ai_agent_guard.rs"]
mod ai_agent_guard;

use ai_agent_guard::{
    AgentActionKind, AiAgentGuard, GuardDecision, SessionBudget, TaintLevel, UndoOperation,
};
use mel_spectrogram::{
    compute_log_mel, compute_log_mel_i16, fft_radix2_in_place, hz_to_mel_slaney,
    mel_to_hz_slaney, MelFilterbank,
};
use phoneme_g2p::{expand_integer, normalize_text_for_tts, text_to_phonemes};
use splicy::brand_style::BrandStyle;
use splicy::local_ai_captions::{
    detect_auto_chapters, format_auto_chapters_youtube, is_filler_word, CaptionLayoutStyle,
    LocalCaptionEngine, SpeakerChangeBehavior, TextTilingConfig, TimedWord,
};
use tts_synthesizer::{TtsEngine, VoiceProfile};
use whisper_decoder::{
    cosine_distance, format_timestamp_token, is_timestamp_token, ms_to_timestamp_token,
    parse_timestamped_segments, timestamp_token_to_ms, BeamDecoder, BeamDecoderConfig,
    DiarizerConfig, SliceVocab, SpeakerDiarizer, TOKEN_EOT, TOKEN_NO_TIMESTAMPS, TOKEN_SOT,
    TOKEN_TIMESTAMP_BEGIN,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_i16(&mut self) -> i16 {
        i16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_u64(&mut self) -> u64 {
        let lo = self.next_u32() as u64;
        let hi = self.next_u32() as u64;
        lo | (hi << 32)
    }

    fn next_f32_raw(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_f32_bounded(&mut self, scale: f32) -> f32 {
        let raw = self.next_i16() as f32;
        (raw / 32768.0) * scale
    }

    fn next_ascii_string(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            let ch = match b % 44 {
                0..=25 => (b'a' + (b % 26)) as char,
                26..=35 => (b'0' + (b % 10)) as char,
                36 => ' ',
                37 => '/',
                38 => '_',
                39 => '.',
                40 => '-',
                41 => ',',
                42 => '?',
                _ => '!',
            };
            s.push(ch);
        }
        s
    }

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }
}

fn fuzz_mel_spectrogram(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Slaney mel conversions on arbitrary f32 bit patterns.
    for _ in 0..8 {
        let hz = cur.next_f32_raw();
        let mel = hz_to_mel_slaney(hz);
        let _ = mel_to_hz_slaney(mel);
        let _ = mel_to_hz_slaney(cur.next_f32_raw());
    }

    // 2. Radix-2 FFT on bounded power-of-two lengths.
    let fft_exp = ((cur.next_u8() as usize) % 5) + 1; // 2..=32
    let fft_len = 1usize << fft_exp;
    let mut re: Vec<f32> = (0..fft_len).map(|_| cur.next_f32_bounded(2.0)).collect();
    let mut im: Vec<f32> = (0..fft_len).map(|_| cur.next_f32_bounded(2.0)).collect();
    fft_radix2_in_place(&mut re, &mut im);

    // 3. Custom small MelFilterbank + compute_log_mel / compute_log_mel_i16.
    let n_fft = match cur.next_u8() % 3 {
        0 => 32,
        1 => 64,
        _ => 128,
    };
    let win_length = (n_fft / 2).max(4);
    let hop_length = (win_length / 2).max(2);
    let n_mels = ((cur.next_u8() as usize) % 12) + 4;
    let fb = MelFilterbank::new(16_000, n_fft, win_length, hop_length, n_mels, 0.0, 8_000.0);

    let n_samples = (cur.next_u8() as usize).min(256);
    let pcm_f32: Vec<f32> = (0..n_samples)
        .map(|_| cur.next_f32_bounded(1.5))
        .collect();
    let spec = compute_log_mel(&pcm_f32, &fb);
    if spec.n_frames > 0 && spec.n_mels > 0 {
        let _ = spec.get(0, 0);
        let _ = spec.mel_band(spec.n_mels - 1);
    }

    let pcm_i16: Vec<i16> = (0..n_samples).map(|_| cur.next_i16()).collect();
    let _ = compute_log_mel_i16(&pcm_i16, &fb);

    // 4. Default Whisper filterbank on a small slice.
    let default_fb = MelFilterbank::whisper_default();
    let short_n = n_samples.min(192);
    let _ = compute_log_mel(&pcm_f32[..short_n], &default_fb);
}

fn fuzz_whisper_decoder_and_diarizer(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Timestamp token helpers on arbitrary u32 values.
    for _ in 0..8 {
        let raw = cur.next_u32();
        let _ = is_timestamp_token(raw);
        let _ = timestamp_token_to_ms(raw);
        let _ = ms_to_timestamp_token(raw);
        let _ = format_timestamp_token(raw);
    }

    static VOCAB_ENTRIES: &[(u32, &str)] = &[
        (1, " Hello"),
        (2, " world"),
        (3, "!"),
        (4, " SexOS"),
        (5, " local"),
        (6, " speech"),
        (7, " decoder"),
        (8, "."),
    ];
    let vocab = SliceVocab(VOCAB_ENTRIES);

    // 2. Direct parse_timestamped_segments on fuzzed token/prob stream.
    let n_toks = ((cur.next_u8() as usize) % 24) + 1;
    let mut tokens = Vec::with_capacity(n_toks);
    let mut probs = Vec::with_capacity(n_toks);
    for _ in 0..n_toks {
        let sel = cur.next_u8();
        let tok = match sel % 12 {
            0..=7 => ((sel % 8) as u32) + 1,
            8 => TOKEN_TIMESTAMP_BEGIN + ((cur.next_u16() as u32) % 1501),
            9 => TOKEN_SOT,
            10 => TOKEN_EOT,
            _ => TOKEN_NO_TIMESTAMPS,
        };
        tokens.push(tok);
        probs.push(cur.next_f32_bounded(1.0).abs());
    }
    let segs = parse_timestamped_segments(&tokens, &probs, &vocab, cur.next_u32() % 60_000);

    // 3. BeamDecoder greedy & bounded beam search with deterministic fuzzed logits.
    let cfg = BeamDecoderConfig {
        beam_size: ((cur.next_u8() as usize) % 3) + 1,
        max_tokens: ((cur.next_u8() as usize) % 10) + 2,
        length_penalty: cur.next_f32_bounded(2.0).abs(),
        repetition_window: ((cur.next_u8() as usize) % 8) + 2,
        max_ngram_repeat: ((cur.next_u8() as usize) % 3) + 1,
        repetition_penalty: cur.next_f32_bounded(4.0).abs(),
        suppress_repetition_loops: cur.next_bool(),
        window_offset_ms: cur.next_u32() % 10_000,
    };
    let decoder = BeamDecoder::new(cfg);
    let seed = cur.next_u64();
    let mut step_counter = 0u64;
    let transcript = decoder.decode(&[TOKEN_SOT], &vocab, |seq| {
        step_counter = step_counter.wrapping_add(1);
        let h = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(step_counter)
            .wrapping_add(seq.len() as u64);
        let t1 = ((h % 8) as u32) + 1;
        let t2 = TOKEN_TIMESTAMP_BEGIN + ((h as u32) % 50);
        vec![
            (t1, ((h & 0xff) as f32) * 0.05 - 2.0),
            (t2, (((h >> 8) & 0xff) as f32) * 0.05 - 2.5),
            (TOKEN_EOT, (((h >> 16) & 0xff) as f32) * 0.05 - 3.0),
        ]
    });

    // 4. SpeakerDiarizer + cosine_distance.
    let dim = ((cur.next_u8() as usize) % 4) + 4;
    let diar_cfg = DiarizerConfig {
        max_cosine_distance: (cur.next_f32_bounded(1.0).abs()).clamp(0.05, 1.5),
        max_speakers: ((cur.next_u8() as usize) % 4) + 1,
        min_segment_ms: (cur.next_u16() as u32) % 1000,
    };
    let mut diarizer = SpeakerDiarizer::new(diar_cfg);
    let n_turns = ((cur.next_u8() as usize) % 8) + 1;
    let mut turns = Vec::with_capacity(n_turns);
    let mut prev_emb = vec![0.0f32; dim];
    let mut t_ms = 0u32;
    for _ in 0..n_turns {
        let emb: Vec<f32> = (0..dim).map(|_| cur.next_f32_bounded(2.0)).collect();
        let _ = cosine_distance(&prev_emb, &emb);
        let dur = ((cur.next_u16() as u32) % 1500) + 50;
        turns.push(diarizer.assign(&emb, t_ms, t_ms.saturating_add(dur)));
        t_ms = t_ms.saturating_add(dur);
        prev_emb = emb;
    }
    let smoothed = diarizer.smooth_turns(&turns);
    let mut segs_mut = if !segs.is_empty() {
        segs
    } else {
        transcript.segments
    };
    let embs: Vec<Vec<f32>> = (0..segs_mut.len())
        .map(|_| (0..dim).map(|_| cur.next_f32_bounded(2.0)).collect())
        .collect();
    let emb_slices: Vec<&[f32]> = embs.iter().map(|v| v.as_slice()).collect();
    let _ = diarizer.diarize_segments(&mut segs_mut, &emb_slices);
    let _ = smoothed.len();
    diarizer.reset();
}

fn fuzz_phoneme_g2p_and_tts(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Integer expansion & text normalization.
    for _ in 0..4 {
        let _ = expand_integer(cur.next_u32());
    }

    let profile = VoiceProfile {
        base_pitch_hz: cur.next_f32_raw(),
        speaking_rate: cur.next_f32_raw(),
        formant_scale: cur.next_f32_raw(),
        breathiness: cur.next_f32_raw(),
        gain: cur.next_f32_raw(),
    };
    let sanitized = profile.sanitized();
    let engine = TtsEngine::new(sanitized);

    let rem = cur.remaining();
    let full_text = String::from_utf8_lossy(&rem[..rem.len().min(192)]);
    let _ = normalize_text_for_tts(&full_text);
    let phonemes = text_to_phonemes(&full_text);
    let frames = engine.plan_prosody(&phonemes);
    // Cap synthesized frame count so libFuzzer stays fast (<1ms per input).
    let capped_frames = &frames[..frames.len().min(10)];
    let _ = engine.synthesize_prosody(capped_frames);

    // Short direct text -> f32 / i16 PCM synthesis.
    let short_text: String = full_text.chars().take(24).collect();
    let _ = engine.synthesize_text(&short_text);
    let _ = engine.synthesize_text_i16(&short_text);
}

fn fuzz_splicy_local_ai_captions(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    let layout = match cur.next_u8() % 3 {
        0 => CaptionLayoutStyle::WordHighlightKaraoke,
        1 => CaptionLayoutStyle::TwoLineBroadcastSafe,
        _ => CaptionLayoutStyle::VerticalShorts9x16,
    };
    let speaker_change = if cur.next_bool() {
        SpeakerChangeBehavior::NewCue
    } else {
        SpeakerChangeBehavior::DialogueLineBreak
    };
    let strip_fillers = cur.next_bool();
    let max_cps = ((cur.next_u8() as u32) % 30) + 5;

    let engine = LocalCaptionEngine::new(layout, BrandStyle::default())
        .with_strip_fillers(strip_fillers)
        .with_max_cps(max_cps)
        .with_speaker_change(speaker_change);

    let n_words = ((cur.next_u8() as usize) % 36) + 1;
    let mut words = Vec::with_capacity(n_words);
    let mut cursor_ms = 0u64;
    for _ in 0..n_words {
        let text = match cur.next_u8() % 10 {
            0 => "um".to_string(),
            1 => "uh".to_string(),
            2 => "like".to_string(),
            _ => cur.next_ascii_string(12),
        };
        let _ = is_filler_word(&text);
        let gap = (cur.next_u16() as u64) % 2500;
        let dur = ((cur.next_u16() as u64) % 800) + 40;
        let start = cursor_ms.saturating_add(gap);
        let end = start.saturating_add(dur);
        cursor_ms = end;
        let speaker_id = (cur.next_u8() as u32) % 6;
        words.push(TimedWord::new(text, start, end, speaker_id));
    }

    let output = engine.generate_captions(&words);
    for cue in output.cues.iter().take(16) {
        let _ = cue.duration_ms();
        let _ = cue.visible_char_count();
        let _ = cue.cps_x100();
        let _ = cue.exceeds_cps(max_cps);
        let _ = cue.active_word_at(cue.start_ms);
        let _ = cue.to_subtitle_cue();
    }
    let _ = output.to_subtitle_track();

    let tiling_cfg = TextTilingConfig {
        block_words: ((cur.next_u8() as usize) % 8) + 2,
        window_blocks: ((cur.next_u8() as usize) % 3) + 1,
        min_depth_score: (cur.next_f32_bounded(1.0).abs()) as f64,
        threshold_sigma: (cur.next_f32_bounded(2.0).abs()) as f64,
        min_chapter_gap_ms: ((cur.next_u16() as u64) % 20_000).max(1_000),
        max_chapters: ((cur.next_u8() as usize) % 8) + 1,
        max_title_words: ((cur.next_u8() as usize) % 4) + 1,
    };
    let chapters = detect_auto_chapters(&words, &tiling_cfg);
    let _ = format_auto_chapters_youtube(&chapters);
}

fn fuzz_collar_ai_agent_guard(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    let mut guard = AiAgentGuard::new();
    let mut sessions: Vec<u64> = Vec::new();
    let mut now_secs = 1_000u64;

    let actions = [
        AgentActionKind::ReadLocal,
        AgentActionKind::WriteLocal,
        AgentActionKind::NetworkEgress,
        AgentActionKind::SystemPrune,
        AgentActionKind::SystemGraft,
        AgentActionKind::ClipboardRead,
        AgentActionKind::LaunchApp,
    ];
    let taints = [
        TaintLevel::TrustedUser,
        TaintLevel::LocalWorkspace,
        TaintLevel::UntrustedExternal,
    ];

    let ops = ((cur.next_u8() as usize) % 40) + 1;
    for _ in 0..ops {
        now_secs = now_secs.saturating_add((cur.next_u8() as u64) % 30);
        let op = cur.next_u8() % 9;
        let _ = TaintLevel::from_u8(cur.next_u8());
        let _ = AgentActionKind::from_u8(cur.next_u8());

        match op {
            0 => {
                let pd = ((cur.next_u8() as u32) % 8) + 10;
                let budget = SessionBudget::new(
                    ((cur.next_u8() as u32) % 32) + 1,
                    ((cur.next_u8() as u32) % 12) + 1,
                    ((cur.next_u8() as u32) % 8) + 1,
                    (cur.next_u8() as u64) % 120,
                    ((cur.next_u8() as u32) % 16) + 1,
                );
                let sid = guard.start_session(pd, budget, now_secs);
                if sessions.len() < 8 {
                    sessions.push(sid);
                }
            }
            1 => {
                let pd = ((cur.next_u8() as u32) % 8) + 10;
                let sid = guard.ensure_pd_session(pd, now_secs);
                if !sessions.contains(&sid) && sessions.len() < 8 {
                    sessions.push(sid);
                }
            }
            2 => {
                if !sessions.is_empty() {
                    let sid = sessions[(cur.next_u8() as usize) % sessions.len()];
                    let before = guard.session_taint(sid);
                    let obs = taints[(cur.next_u8() as usize) % taints.len()];
                    let src = cur.next_ascii_string(16);
                    let after = guard.record_taint(sid, obs, &src);
                    // Security invariant: taint is strictly monotonic.
                    if let (Some(b), Some(a)) = (before, after) {
                        assert!(a >= b, "taint level must never decrease");
                    }
                }
            }
            3 => {
                if !sessions.is_empty() {
                    let sid = sessions[(cur.next_u8() as usize) % sessions.len()];
                    let approver = if cur.next_bool() {
                        service::SILK_SHELL_PD
                    } else {
                        (cur.next_u8() as u32) % 16
                    };
                    let act = actions[(cur.next_u8() as usize) % actions.len()];
                    let target = cur.next_ascii_string(16);
                    let ttl = (cur.next_u16() as u64) % 600;
                    let _ = guard.grant_human_consent(approver, sid, act, &target, ttl, now_secs);
                }
            }
            4 | 5 => {
                let sid = if !sessions.is_empty() && cur.next_bool() {
                    sessions[(cur.next_u8() as usize) % sessions.len()]
                } else {
                    999_999
                };
                let act = actions[(cur.next_u8() as usize) % actions.len()];
                let target = cur.next_ascii_string(16);
                let _ = guard.evaluate_action(sid, act, &target, now_secs);
            }
            6 => {
                if !sessions.is_empty() {
                    let sid = sessions[(cur.next_u8() as usize) % sessions.len()];
                    let act = actions[(cur.next_u8() as usize) % actions.len()];
                    let target = cur.next_ascii_string(16);
                    let inv = match cur.next_u8() % 4 {
                        0 => UndoOperation::RestoreBytes {
                            path: target.clone(),
                            previous_bytes: vec![cur.next_u8(); 4],
                        },
                        1 => UndoOperation::RemoveCreated {
                            path: target.clone(),
                        },
                        2 => UndoOperation::MoveBack {
                            current_path: target.clone(),
                            original_path: cur.next_ascii_string(12),
                        },
                        _ => UndoOperation::RevertState {
                            target: target.clone(),
                            inverse_payload: vec![cur.next_u8(); 4],
                        },
                    };
                    let (decision, entry_id) =
                        guard.evaluate_and_journal(sid, act, &target, Some(inv), now_secs);
                    if decision != GuardDecision::Allow {
                        assert!(entry_id.is_none());
                    }
                }
            }
            7 => {
                if !sessions.is_empty() {
                    let sid = sessions[(cur.next_u8() as usize) % sessions.len()];
                    let _ = guard.rollback_session(sid);
                }
            }
            _ => {
                if cur.next_bool() {
                    let _ = guard.on_session_lock(now_secs);
                } else {
                    let pd = ((cur.next_u8() as u32) % 8) + 10;
                    let _ = guard.prune_pd_sessions(pd);
                }
            }
        }
    }

    let _ = guard.posture(now_secs);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    match data[0] % 5 {
        0 => fuzz_mel_spectrogram(&data[1..]),
        1 => fuzz_whisper_decoder_and_diarizer(&data[1..]),
        2 => fuzz_phoneme_g2p_and_tts(&data[1..]),
        3 => fuzz_splicy_local_ai_captions(&data[1..]),
        _ => fuzz_collar_ai_agent_guard(&data[1..]),
    }
});
