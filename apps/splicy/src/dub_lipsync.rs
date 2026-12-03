// SPDX-License-Identifier: GPL-3.0-only
//! AI Dubbing & Viseme Lip-Sync Aligner for Splicy.
//!
//! Designed for `no_std` + `alloc` + `#![forbid(unsafe_code)]`:
//! - **12-Viseme Preston-Blair / Oculus Mapping** ([`VisemeId`], [`map_phoneme_to_viseme`]):
//!   maps both ARPAbet (with optional stress digits `0`/`1`/`2`) and IPA symbols to 12
//!   standard mouth shapes (`Sil`, `PP`, `FF`, `TH`, `DD`, `KK`, `CH`, `SS`, `RR`, `AA`,
//!   `EE`, `OO`).
//! - **Smooth Co-Articulated Viseme Curves** ([`VisemeCurve`]): generates overlapping
//!   anticipatory lead-in and release smoothstep blend weights with `O(log N)` timeline
//!   evaluation.
//! - **Cadence-Aligned Dubbing** ([`align_dub_segment`]): matches translated dub segments
//!   to the original speaker's timeline slot using bounded tempo-stretch ratios
//!   (`0.80..=1.25`) with centered silence padding when shorter than the slot.
//! - **Multi-Language Track Switching** ([`DubProject`], [`DubTrack`]): manages original
//!   and dubbed audio tracks alongside independent or paired subtitle language switching.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

/// Number of standard Preston-Blair / Oculus viseme shapes.
pub const VISEME_COUNT: usize = 12;
/// Minimum allowed dub tempo-stretch ratio (slowest: 0.80× speed).
pub const MIN_TEMPO_RATIO: f32 = 0.80;
/// Maximum allowed dub tempo-stretch ratio (fastest: 1.25× speed).
pub const MAX_TEMPO_RATIO: f32 = 1.25;

// ---------------------------------------------------------------------------
// Pure `no_std` helpers
// ---------------------------------------------------------------------------

#[inline]
fn round_u64(x: f64) -> u64 {
    if x <= 0.0 || !x.is_finite() {
        0
    } else {
        (x + 0.5) as u64
    }
}

#[inline]
fn smoothstep(u: f32) -> f32 {
    let t = u.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn normalize_lang_code(code: &str) -> String {
    code.trim()
        .chars()
        .map(|c| {
            if c == '_' {
                '-'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 12 standard Preston-Blair / Oculus visemes
// ---------------------------------------------------------------------------

/// 12 standard Preston-Blair / Oculus viseme mouth shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum VisemeId {
    /// Rest / closed neutral mouth (`SIL`, `SP`, silence).
    Sil = 0,
    /// Bilabial stops & nasal (`P`, `B`, `M`).
    PP = 1,
    /// Labiodental fricatives (`F`, `V`).
    FF = 2,
    /// Dental fricatives (`TH`, `DH` / `θ`, `ð`).
    TH = 3,
    /// Alveolar stops, nasal & lateral (`T`, `D`, `N`, `L`).
    DD = 4,
    /// Velar / glottal stops & glides (`K`, `G`, `NG`, `HH`, `Y`).
    KK = 5,
    /// Postalveolar affricates & fricatives (`CH`, `JH`, `SH`, `ZH`).
    CH = 6,
    /// Alveolar sibilants (`S`, `Z`).
    SS = 7,
    /// Rhotics (`R`, `ER`).
    RR = 8,
    /// Open vowels (`AA`, `AE`, `AH`, `AW`, `AY`).
    AA = 9,
    /// Front / spread vowels (`IY`, `IH`, `EH`, `EY`).
    EE = 10,
    /// Rounded back vowels & glide (`OW`, `OY`, `UH`, `UW`, `AO`, `W`).
    OO = 11,
}

impl VisemeId {
    /// All 12 visemes in canonical index order.
    pub const ALL: [VisemeId; VISEME_COUNT] = [
        VisemeId::Sil,
        VisemeId::PP,
        VisemeId::FF,
        VisemeId::TH,
        VisemeId::DD,
        VisemeId::KK,
        VisemeId::CH,
        VisemeId::SS,
        VisemeId::RR,
        VisemeId::AA,
        VisemeId::EE,
        VisemeId::OO,
    ];

    /// Returns the array index (`0..12`) of this viseme.
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Converts an index (`0..12`) back into a [`VisemeId`].
    #[inline]
    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(VisemeId::Sil),
            1 => Some(VisemeId::PP),
            2 => Some(VisemeId::FF),
            3 => Some(VisemeId::TH),
            4 => Some(VisemeId::DD),
            5 => Some(VisemeId::KK),
            6 => Some(VisemeId::CH),
            7 => Some(VisemeId::SS),
            8 => Some(VisemeId::RR),
            9 => Some(VisemeId::AA),
            10 => Some(VisemeId::EE),
            11 => Some(VisemeId::OO),
            _ => None,
        }
    }

    /// Short canonical label for debugging or UI overlays.
    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            VisemeId::Sil => "sil",
            VisemeId::PP => "PP",
            VisemeId::FF => "FF",
            VisemeId::TH => "TH",
            VisemeId::DD => "DD",
            VisemeId::KK => "KK",
            VisemeId::CH => "CH",
            VisemeId::SS => "SS",
            VisemeId::RR => "RR",
            VisemeId::AA => "AA",
            VisemeId::EE => "EE",
            VisemeId::OO => "OO",
        }
    }
}

/// Maps an ARPAbet (e.g., `"AA1"`, `"TH"`, `"SH"`, `"IY0"`) or IPA (e.g., `"θ"`, `"tʃ"`,
/// `"ɑː"`, `"i"`, `"u"`) phoneme symbol to one of the 12 standard [`VisemeId`] shapes.
pub fn map_phoneme_to_viseme(symbol: &str) -> VisemeId {
    // Strip wrappers, whitespace, IPA stress/length/tie marks, and ARPAbet stress digits.
    let mut cleaned = String::new();
    for ch in symbol.trim().chars() {
        match ch {
            '/' | '[' | ']' | 'ˈ' | 'ˌ' | 'ː' | 'ˑ' | '͡' | '‿' | '0' | '1' | '2' => continue,
            _ => cleaned.push(ch),
        }
    }
    if cleaned.is_empty() {
        return VisemeId::Sil;
    }

    // First check exact IPA symbols (case-sensitive where Unicode IPA differs from ASCII).
    match cleaned.as_str() {
        "θ" | "ð" => return VisemeId::TH,
        "ʃ" | "ʒ" | "tʃ" | "dʒ" | "ʧ" | "ʤ" => return VisemeId::CH,
        "ŋ" | "ɡ" | "ʔ" | "x" | "ɣ" | "j" => return VisemeId::KK,
        "ɾ" | "ɲ" | "ʎ" => return VisemeId::DD,
        "ɹ" | "ɻ" | "ʁ" | "ɚ" | "ɝ" | "r" => return VisemeId::RR,
        "ɑ" | "æ" | "ʌ" | "ə" | "ɐ" | "a" | "aʊ" | "aɪ" => return VisemeId::AA,
        "i" | "ɪ" | "ɛ" | "e" | "eɪ" | "æɪ" => return VisemeId::EE,
        "o" | "oʊ" | "ɔ" | "ɔɪ" | "ʊ" | "u" | "ø" | "y" | "w" => return VisemeId::OO,
        "p" | "b" | "m" => return VisemeId::PP,
        "f" | "v" => return VisemeId::FF,
        "t" | "d" | "n" | "l" => return VisemeId::DD,
        "k" | "g" | "h" => return VisemeId::KK,
        "s" | "z" => return VisemeId::SS,
        "_" | "-" | "." | "…" => return VisemeId::Sil,
        _ => {}
    }

    // Normalize to uppercase ASCII for ARPAbet lookup.
    let upper: String = cleaned.chars().map(|c| c.to_ascii_uppercase()).collect();
    match upper.as_str() {
        "SIL" | "SP" | "SPN" | "PAU" | "NSN" => VisemeId::Sil,
        "P" | "B" | "M" => VisemeId::PP,
        "F" | "V" => VisemeId::FF,
        "TH" | "DH" => VisemeId::TH,
        "T" | "D" | "N" | "L" | "DX" | "EL" | "EN" => VisemeId::DD,
        "K" | "G" | "NG" | "HH" | "H" | "Y" | "Q" => VisemeId::KK,
        "CH" | "JH" | "SH" | "ZH" => VisemeId::CH,
        "S" | "Z" => VisemeId::SS,
        "R" | "ER" | "AXR" => VisemeId::RR,
        "AA" | "AE" | "AH" | "AX" | "AW" | "AY" | "A" => VisemeId::AA,
        "IY" | "IH" | "IX" | "EH" | "EY" | "E" | "I" => VisemeId::EE,
        "OW" | "OY" | "UH" | "UW" | "UX" | "AO" | "W" | "WH" | "O" | "U" => VisemeId::OO,
        _ => VisemeId::Sil,
    }
}

// ---------------------------------------------------------------------------
// Phoneme events & co-articulated viseme curves
// ---------------------------------------------------------------------------

/// A timed phoneme event (in milliseconds).
#[derive(Clone, Debug, PartialEq)]
pub struct PhonemeEvent {
    pub symbol: String,
    pub start_ms: u64,
    pub end_ms: u64,
    /// Relative vocal emphasis in `[0.0, 1.0]`.
    pub intensity: f32,
}

impl PhonemeEvent {
    /// Creates a new `PhonemeEvent` with clamped intensity.
    pub fn new(symbol: &str, start_ms: u64, end_ms: u64, intensity: f32) -> Self {
        Self {
            symbol: symbol.to_string(),
            start_ms,
            end_ms: end_ms.max(start_ms),
            intensity: intensity.clamp(0.0, 1.0),
        }
    }

    /// Maps this event's phoneme symbol to its corresponding [`VisemeId`].
    #[inline]
    pub fn viseme(&self) -> VisemeId {
        map_phoneme_to_viseme(&self.symbol)
    }
}

/// Configuration for co-articulated viseme curve synthesis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoarticulationConfig {
    /// Anticipatory lead-in ramp duration before phoneme onset (ms).
    pub lead_in_ms: u64,
    /// Smooth release decay duration after phoneme offset (ms).
    pub release_ms: u64,
    /// Sampling interval for the generated curve (ms).
    pub sample_step_ms: u64,
    /// When true, weights are normalized to sum to `1.0` with `Sil` absorbing remaining rest.
    pub normalize_weights: bool,
}

impl Default for CoarticulationConfig {
    fn default() -> Self {
        Self {
            lead_in_ms: 40,
            release_ms: 55,
            sample_step_ms: 16,
            normalize_weights: true,
        }
    }
}

/// A single evaluated frame of 12 viseme blend weights at `time_ms`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisemeSample {
    pub time_ms: u64,
    pub weights: [f32; VISEME_COUNT],
}

impl VisemeSample {
    /// Returns a pure-silence sample (`Sil = 1.0`).
    #[inline]
    pub const fn silence(time_ms: u64) -> Self {
        let mut weights = [0.0f32; VISEME_COUNT];
        weights[VisemeId::Sil.index()] = 1.0;
        Self { time_ms, weights }
    }

    /// Returns the blend weight for `viseme`.
    #[inline]
    pub const fn weight(&self, viseme: VisemeId) -> f32 {
        self.weights[viseme.index()]
    }

    /// Returns the dominant viseme and its weight.
    pub fn dominant(&self) -> (VisemeId, f32) {
        let mut best_idx = 0usize;
        let mut best_w = self.weights[0];
        for (i, &w) in self.weights.iter().enumerate().skip(1) {
            if w > best_w {
                best_w = w;
                best_idx = i;
            }
        }
        (VisemeId::from_index(best_idx).unwrap_or(VisemeId::Sil), best_w)
    }
}

/// Smooth co-articulated viseme blend curve over `[0, duration_ms]`.
#[derive(Clone, Debug, PartialEq)]
pub struct VisemeCurve {
    pub duration_ms: u64,
    pub config: CoarticulationConfig,
    pub samples: Vec<VisemeSample>,
}

impl VisemeCurve {
    /// Synthesizes a co-articulated viseme curve from timed phoneme events.
    pub fn from_phonemes(
        events: &[PhonemeEvent],
        duration_ms: u64,
        config: CoarticulationConfig,
    ) -> Self {
        let step = config.sample_step_ms.max(1);
        let mut samples = Vec::new();
        let mut t = 0u64;
        loop {
            samples.push(sample_coarticulated_at(events, t, config));
            if t >= duration_ms {
                break;
            }
            let next = t.saturating_add(step);
            t = if next > duration_ms { duration_ms } else { next };
        }
        Self {
            duration_ms,
            config,
            samples,
        }
    }

    /// Evaluates the viseme curve at an arbitrary `time_ms` via `O(log N)` binary search
    /// and linear interpolation between adjacent samples.
    pub fn evaluate_at(&self, time_ms: u64) -> VisemeSample {
        if self.samples.is_empty() {
            return VisemeSample::silence(time_ms);
        }
        if time_ms <= self.samples[0].time_ms {
            let mut s = self.samples[0];
            s.time_ms = time_ms;
            return s;
        }
        let last = self.samples.len() - 1;
        if time_ms >= self.samples[last].time_ms {
            let mut s = self.samples[last];
            s.time_ms = time_ms;
            return s;
        }
        let idx = self.samples.partition_point(|s| s.time_ms <= time_ms);
        let a = &self.samples[idx - 1];
        let b = &self.samples[idx];
        let span = b.time_ms.saturating_sub(a.time_ms);
        if span == 0 {
            let mut s = *a;
            s.time_ms = time_ms;
            return s;
        }
        let alpha = (time_ms - a.time_ms) as f32 / span as f32;
        let mut weights = [0.0f32; VISEME_COUNT];
        for (i, w) in weights.iter_mut().enumerate() {
            *w = a.weights[i] + (b.weights[i] - a.weights[i]) * alpha;
        }
        VisemeSample { time_ms, weights }
    }
}

fn sample_coarticulated_at(
    events: &[PhonemeEvent],
    t_ms: u64,
    config: CoarticulationConfig,
) -> VisemeSample {
    let mut weights = [0.0f32; VISEME_COUNT];

    for ev in events {
        let viseme = ev.viseme();
        if viseme == VisemeId::Sil || ev.intensity <= 0.0 {
            continue;
        }
        let start = ev.start_ms;
        let end = ev.end_ms.max(start.saturating_add(1));
        let attack_start = start.saturating_sub(config.lead_in_ms);
        let release_end = end.saturating_add(config.release_ms);

        if t_ms < attack_start || t_ms > release_end {
            continue;
        }

        let env = if t_ms < start {
            // Anticipatory co-articulation lead-in ramp.
            let span = start - attack_start;
            if span == 0 {
                1.0
            } else {
                smoothstep((t_ms - attack_start) as f32 / span as f32)
            }
        } else if t_ms <= end {
            1.0
        } else {
            // Smooth co-articulation release tail.
            let span = release_end - end;
            if span == 0 {
                0.0
            } else {
                1.0 - smoothstep((t_ms - end) as f32 / span as f32)
            }
        };

        let contrib = env * ev.intensity.clamp(0.0, 1.0);
        let slot = &mut weights[viseme.index()];
        // Combine overlapping same-viseme events softly (max-blend avoids double-counting).
        if contrib > *slot {
            *slot = contrib;
        }
    }

    let non_sil_sum: f32 = weights[1..].iter().sum();
    if config.normalize_weights {
        if non_sil_sum <= 1e-6 {
            weights[VisemeId::Sil.index()] = 1.0;
        } else if non_sil_sum <= 1.0 {
            weights[VisemeId::Sil.index()] = 1.0 - non_sil_sum;
        } else {
            let inv = 1.0 / non_sil_sum;
            for w in &mut weights[1..] {
                *w *= inv;
            }
            weights[VisemeId::Sil.index()] = 0.0;
        }
    } else {
        weights[VisemeId::Sil.index()] = (1.0 - non_sil_sum).clamp(0.0, 1.0);
    }

    VisemeSample {
        time_ms: t_ms,
        weights,
    }
}

// ---------------------------------------------------------------------------
// Cadence alignment with bounded tempo stretch (0.80..=1.25) & silence padding
// ---------------------------------------------------------------------------

/// A translated dubbing segment targeted at an original speaker's timeline slot.
#[derive(Clone, Debug, PartialEq)]
pub struct DubSegment {
    pub id: u32,
    /// Original speaker cadence window start on the master timeline (ms).
    pub source_start_ms: u64,
    /// Original speaker cadence window end on the master timeline (ms).
    pub source_end_ms: u64,
    /// Translated text for subtitles / display.
    pub translated_text: String,
    /// Natural synthesized/recorded duration of the translated dub audio before stretching (ms).
    pub raw_dub_duration_ms: u64,
    /// Phoneme timeline relative to `0..raw_dub_duration_ms`.
    pub phonemes: Vec<PhonemeEvent>,
}

/// Result of aligning a [`DubSegment`] to its original speaker cadence window.
#[derive(Clone, Debug, PartialEq)]
pub struct AlignedSegment {
    pub segment_id: u32,
    pub timeline_start_ms: u64,
    pub timeline_end_ms: u64,
    /// Tempo-stretch factor clamped to [`MIN_TEMPO_RATIO`]..=[`MAX_TEMPO_RATIO`] (`0.80..=1.25`).
    /// Values `> 1.0` speed up audio to fit shorter slots; `< 1.0` slow down audio.
    pub tempo_ratio: f32,
    /// Resulting speech duration after applying `tempo_ratio` (ms).
    pub aligned_speech_ms: u64,
    /// Centered leading silence padding added inside the slot (ms).
    pub leading_silence_ms: u64,
    /// Trailing silence padding added inside the slot (ms).
    pub trailing_silence_ms: u64,
    /// Remaining duration exceeding the target slot if even `1.25×` tempo cannot fit (ms).
    pub overflow_ms: u64,
    /// Phonemes time-stretched by `1 / tempo_ratio` and placed on the master timeline.
    pub aligned_phonemes: Vec<PhonemeEvent>,
}

/// Aligns a translated [`DubSegment`] to `[source_start_ms, source_end_ms]` using a
/// bounded tempo-stretch ratio in `0.80..=1.25` and centered silence padding.
pub fn align_dub_segment(seg: &DubSegment) -> AlignedSegment {
    let slot_ms = seg.source_end_ms.saturating_sub(seg.source_start_ms);
    if slot_ms == 0 || seg.raw_dub_duration_ms == 0 {
        return AlignedSegment {
            segment_id: seg.id,
            timeline_start_ms: seg.source_start_ms,
            timeline_end_ms: seg.source_end_ms,
            tempo_ratio: 1.0,
            aligned_speech_ms: 0,
            leading_silence_ms: 0,
            trailing_silence_ms: slot_ms,
            overflow_ms: 0,
            aligned_phonemes: Vec::new(),
        };
    }

    let ideal_ratio = seg.raw_dub_duration_ms as f32 / slot_ms as f32;
    let tempo_ratio = ideal_ratio.clamp(MIN_TEMPO_RATIO, MAX_TEMPO_RATIO);
    let inv_tempo = 1.0f64 / tempo_ratio as f64;
    let aligned_speech_ms = round_u64(seg.raw_dub_duration_ms as f64 * inv_tempo);

    let (leading_silence_ms, trailing_silence_ms, overflow_ms) = if aligned_speech_ms <= slot_ms {
        let pad = slot_ms - aligned_speech_ms;
        let lead = pad / 2;
        (lead, pad - lead, 0)
    } else {
        (0, 0, aligned_speech_ms - slot_ms)
    };

    let speech_origin = seg.source_start_ms.saturating_add(leading_silence_ms);
    let aligned_phonemes = seg
        .phonemes
        .iter()
        .map(|ph| {
            let s = speech_origin.saturating_add(round_u64(ph.start_ms as f64 * inv_tempo));
            let e = speech_origin.saturating_add(round_u64(ph.end_ms as f64 * inv_tempo));
            PhonemeEvent {
                symbol: ph.symbol.clone(),
                start_ms: s,
                end_ms: e.max(s),
                intensity: ph.intensity,
            }
        })
        .collect();

    AlignedSegment {
        segment_id: seg.id,
        timeline_start_ms: seg.source_start_ms,
        timeline_end_ms: seg.source_end_ms,
        tempo_ratio,
        aligned_speech_ms,
        leading_silence_ms,
        trailing_silence_ms,
        overflow_ms,
        aligned_phonemes,
    }
}

// ---------------------------------------------------------------------------
// Multi-language audio & subtitle track management
// ---------------------------------------------------------------------------

/// A subtitle cue associated with a [`DubTrack`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DubSubtitleCue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// Errors produced by [`DubProject`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DubError {
    EmptyLanguageCode,
    DuplicateLanguage,
    UnknownLanguage,
    CannotRemoveSourceLanguage,
}

/// A single language track containing dubbed segments, voice metadata, and subtitles.
#[derive(Clone, Debug, PartialEq)]
pub struct DubTrack {
    pub language_code: String,
    pub display_name: String,
    pub voice_profile: String,
    pub is_original: bool,
    pub segments: Vec<DubSegment>,
    pub subtitles: Vec<DubSubtitleCue>,
}

impl DubTrack {
    /// Creates a new language track.
    pub fn new(
        language_code: &str,
        display_name: &str,
        voice_profile: &str,
        is_original: bool,
    ) -> Self {
        Self {
            language_code: normalize_lang_code(language_code),
            display_name: display_name.to_string(),
            voice_profile: voice_profile.to_string(),
            is_original,
            segments: Vec::new(),
            subtitles: Vec::new(),
        }
    }

    /// Adds a segment and automatically appends a matching subtitle cue if non-empty.
    pub fn add_segment(&mut self, segment: DubSegment) {
        if !segment.translated_text.trim().is_empty() {
            self.subtitles.push(DubSubtitleCue {
                start_ms: segment.source_start_ms,
                end_ms: segment.source_end_ms,
                text: segment.translated_text.clone(),
            });
            self.subtitles.sort_by_key(|c| (c.start_ms, c.end_ms));
        }
        self.segments.push(segment);
        self.segments.sort_by_key(|s| (s.source_start_ms, s.id));
    }

    /// Aligns all segments on this track to their original speaker cadence slots.
    pub fn align_all_segments(&self) -> Vec<AlignedSegment> {
        self.segments.iter().map(align_dub_segment).collect()
    }

    /// Builds a smooth co-articulated [`VisemeCurve`] across all aligned segments on this track.
    pub fn build_viseme_curve(&self, duration_ms: u64, config: CoarticulationConfig) -> VisemeCurve {
        let mut all_phonemes = Vec::new();
        for aligned in self.align_all_segments() {
            all_phonemes.extend(aligned.aligned_phonemes);
        }
        all_phonemes.sort_by_key(|p| (p.start_ms, p.end_ms));
        VisemeCurve::from_phonemes(&all_phonemes, duration_ms, config)
    }

    /// Returns the subtitle cue active at `time_ms`, if any.
    pub fn subtitle_at(&self, time_ms: u64) -> Option<&DubSubtitleCue> {
        self.subtitles
            .iter()
            .find(|c| c.start_ms <= time_ms && time_ms < c.end_ms)
    }
}

/// Multi-language dubbing project coordinating audio tracks, subtitles, and lip-sync curves.
#[derive(Clone, Debug, PartialEq)]
pub struct DubProject {
    pub source_language: String,
    pub duration_ms: u64,
    tracks: BTreeMap<String, DubTrack>,
    active_audio_lang: String,
    active_subtitle_lang: Option<String>,
}

impl DubProject {
    /// Creates a new dubbing project with an initial original-language track.
    pub fn new(
        source_language: &str,
        source_display_name: &str,
        duration_ms: u64,
    ) -> Result<Self, DubError> {
        let norm = normalize_lang_code(source_language);
        if norm.is_empty() {
            return Err(DubError::EmptyLanguageCode);
        }
        let mut tracks = BTreeMap::new();
        tracks.insert(
            norm.clone(),
            DubTrack::new(&norm, source_display_name, "original", true),
        );
        Ok(Self {
            source_language: norm.clone(),
            duration_ms,
            tracks,
            active_audio_lang: norm.clone(),
            active_subtitle_lang: Some(norm),
        })
    }

    /// Adds a dubbed (or replacement) language track to the project.
    pub fn add_track(&mut self, mut track: DubTrack) -> Result<(), DubError> {
        let norm = normalize_lang_code(&track.language_code);
        if norm.is_empty() {
            return Err(DubError::EmptyLanguageCode);
        }
        if self.tracks.contains_key(&norm) {
            return Err(DubError::DuplicateLanguage);
        }
        track.language_code = norm.clone();
        self.tracks.insert(norm, track);
        Ok(())
    }

    /// Returns a mutable reference to a language track by language code.
    pub fn track_mut(&mut self, lang: &str) -> Option<&mut DubTrack> {
        let norm = normalize_lang_code(lang);
        self.tracks.get_mut(&norm)
    }

    /// Returns an immutable reference to a language track by language code.
    pub fn track(&self, lang: &str) -> Option<&DubTrack> {
        let norm = normalize_lang_code(lang);
        self.tracks.get(&norm)
    }

    /// Removes a non-source language track, falling back to `source_language` if it was active.
    pub fn remove_track(&mut self, lang: &str) -> Result<DubTrack, DubError> {
        let norm = normalize_lang_code(lang);
        if norm == self.source_language {
            return Err(DubError::CannotRemoveSourceLanguage);
        }
        let removed = self.tracks.remove(&norm).ok_or(DubError::UnknownLanguage)?;
        if self.active_audio_lang == norm {
            self.active_audio_lang = self.source_language.clone();
        }
        if self.active_subtitle_lang.as_deref() == Some(norm.as_str()) {
            self.active_subtitle_lang = Some(self.source_language.clone());
        }
        Ok(removed)
    }

    /// Lists all available language codes in deterministic sorted order.
    pub fn available_languages(&self) -> Vec<&str> {
        self.tracks.keys().map(String::as_str).collect()
    }

    /// Switches only the active audio dubbing language (subtitles remain independent).
    pub fn switch_audio_language(&mut self, lang: &str) -> Result<&DubTrack, DubError> {
        let norm = normalize_lang_code(lang);
        if !self.tracks.contains_key(&norm) {
            return Err(DubError::UnknownLanguage);
        }
        self.active_audio_lang = norm.clone();
        Ok(&self.tracks[&norm])
    }

    /// Switches only the active subtitle language (`None` turns subtitles off).
    pub fn switch_subtitle_language(
        &mut self,
        lang: Option<&str>,
    ) -> Result<Option<&DubTrack>, DubError> {
        match lang {
            None => {
                self.active_subtitle_lang = None;
                Ok(None)
            }
            Some(code) => {
                let norm = normalize_lang_code(code);
                if !self.tracks.contains_key(&norm) {
                    return Err(DubError::UnknownLanguage);
                }
                self.active_subtitle_lang = Some(norm.clone());
                Ok(self.tracks.get(&norm))
            }
        }
    }

    /// Switches both audio and subtitle tracks together to `lang`.
    pub fn switch_language_pair(&mut self, lang: &str) -> Result<&DubTrack, DubError> {
        let norm = normalize_lang_code(lang);
        if !self.tracks.contains_key(&norm) {
            return Err(DubError::UnknownLanguage);
        }
        self.active_audio_lang = norm.clone();
        self.active_subtitle_lang = Some(norm.clone());
        Ok(&self.tracks[&norm])
    }

    /// Returns the active audio language code.
    pub fn active_audio_language(&self) -> &str {
        &self.active_audio_lang
    }

    /// Returns the active subtitle language code, or `None` when disabled.
    pub fn active_subtitle_language(&self) -> Option<&str> {
        self.active_subtitle_lang.as_deref()
    }

    /// Returns the currently active audio [`DubTrack`].
    pub fn active_audio_track(&self) -> Option<&DubTrack> {
        self.tracks.get(&self.active_audio_lang)
    }

    /// Returns the currently active subtitle [`DubTrack`], or `None` if subtitles are off.
    pub fn active_subtitle_track(&self) -> Option<&DubTrack> {
        self.active_subtitle_lang
            .as_deref()
            .and_then(|lang| self.tracks.get(lang))
    }

    /// Returns the active subtitle cue at `time_ms`, if subtitles are enabled and a cue matches.
    pub fn active_subtitle_at(&self, time_ms: u64) -> Option<&DubSubtitleCue> {
        self.active_subtitle_track()
            .and_then(|track| track.subtitle_at(time_ms))
    }

    /// Builds the co-articulated [`VisemeCurve`] for the currently active audio language.
    pub fn active_viseme_curve(&self, config: CoarticulationConfig) -> Option<VisemeCurve> {
        self.active_audio_track()
            .map(|t| t.build_viseme_curve(self.duration_ms, config))
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_arpabet_and_ipa_phonemes_to_all_12_visemes() {
        let cases = [
            ("SIL", VisemeId::Sil),
            ("SP", VisemeId::Sil),
            ("P", VisemeId::PP),
            ("b", VisemeId::PP),
            ("M", VisemeId::PP),
            ("F", VisemeId::FF),
            ("v", VisemeId::FF),
            ("TH", VisemeId::TH),
            ("θ", VisemeId::TH),
            ("ð", VisemeId::TH),
            ("D", VisemeId::DD),
            ("l", VisemeId::DD),
            ("K", VisemeId::KK),
            ("ŋ", VisemeId::KK),
            ("CH", VisemeId::CH),
            ("tʃ", VisemeId::CH),
            ("SH", VisemeId::CH),
            ("S", VisemeId::SS),
            ("z", VisemeId::SS),
            ("R", VisemeId::RR),
            ("ER0", VisemeId::RR),
            ("ɹ", VisemeId::RR),
            ("AA1", VisemeId::AA),
            ("ɑː", VisemeId::AA),
            ("IY1", VisemeId::EE),
            ("ɛ", VisemeId::EE),
            ("UW1", VisemeId::OO),
            ("oʊ", VisemeId::OO),
        ];

        let mut seen = [false; VISEME_COUNT];
        for (sym, expected) in cases {
            let got = map_phoneme_to_viseme(sym);
            assert_eq!(got, expected, "phoneme {sym:?} mapped to {got:?}");
            seen[got.index()] = true;
        }
        assert!(seen.iter().all(|&s| s), "all 12 visemes should be covered");
    }

    #[test]
    fn phoneme_to_viseme_curve_has_smooth_coarticulation_and_normalization() {
        let events = vec![
            PhonemeEvent::new("P", 100, 180, 1.0),
            PhonemeEvent::new("AA1", 180, 320, 1.0),
            PhonemeEvent::new("UW1", 320, 440, 0.9),
        ];
        let cfg = CoarticulationConfig {
            lead_in_ms: 40,
            release_ms: 50,
            sample_step_ms: 10,
            normalize_weights: true,
        };
        let curve = VisemeCurve::from_phonemes(&events, 600, cfg);

        // Before lead-in: pure silence.
        let s0 = curve.evaluate_at(20);
        assert_eq!(s0.dominant().0, VisemeId::Sil);
        assert!((s0.weight(VisemeId::Sil) - 1.0).abs() < 1e-5);

        // During anticipatory lead-in for P (at 80 ms, halfway between 60 and 100): PP rising smoothly.
        let s_lead = curve.evaluate_at(80);
        assert!(s_lead.weight(VisemeId::PP) > 0.3 && s_lead.weight(VisemeId::PP) < 0.7);
        assert!(s_lead.weight(VisemeId::Sil) > 0.3);

        // Co-articulation overlap at 180 ms boundary: both PP and AA are active and normalized to 1.0.
        let s_overlap = curve.evaluate_at(180);
        assert!(s_overlap.weight(VisemeId::PP) > 0.25);
        assert!(s_overlap.weight(VisemeId::AA) > 0.25);
        let sum: f32 = s_overlap.weights.iter().sum();
        assert!((sum - 1.0).abs() < 1e-4, "weights should sum to 1.0, got {sum}");

        // Mid-vowel peak at 250 ms: AA dominates.
        let s_mid = curve.evaluate_at(250);
        assert_eq!(s_mid.dominant().0, VisemeId::AA);
        assert!(s_mid.weight(VisemeId::AA) > 0.9);

        // After release tail (at 550 ms): returns to Sil.
        let s_end = curve.evaluate_at(550);
        assert_eq!(s_end.dominant().0, VisemeId::Sil);
        assert!((s_end.weight(VisemeId::Sil) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn bounded_dub_tempo_stretching_respects_080_to_125_and_pads_silence() {
        // Case 1: Within bounds (1200 ms raw into 1000 ms slot -> 1.20x speed, zero padding/overflow).
        let seg_fit = DubSegment {
            id: 1,
            source_start_ms: 1000,
            source_end_ms: 2000,
            translated_text: "Hola mundo".to_string(),
            raw_dub_duration_ms: 1200,
            phonemes: vec![
                PhonemeEvent::new("OW1", 0, 600, 1.0),
                PhonemeEvent::new("AA1", 600, 1200, 1.0),
            ],
        };
        let aligned_fit = align_dub_segment(&seg_fit);
        assert!((aligned_fit.tempo_ratio - 1.20).abs() < 1e-4);
        assert_eq!(aligned_fit.aligned_speech_ms, 1000);
        assert_eq!(aligned_fit.leading_silence_ms, 0);
        assert_eq!(aligned_fit.trailing_silence_ms, 0);
        assert_eq!(aligned_fit.overflow_ms, 0);
        assert_eq!(aligned_fit.aligned_phonemes[0].start_ms, 1000);
        assert_eq!(aligned_fit.aligned_phonemes[0].end_ms, 1500);
        assert_eq!(aligned_fit.aligned_phonemes[1].end_ms, 2000);

        // Case 2: Much shorter dub (600 ms raw into 1000 ms slot -> clamped to 0.80x -> 750 ms speech + 250 ms pad).
        let seg_short = DubSegment {
            id: 2,
            source_start_ms: 3000,
            source_end_ms: 4000,
            translated_text: "Si".to_string(),
            raw_dub_duration_ms: 600,
            phonemes: vec![PhonemeEvent::new("S", 0, 200, 1.0), PhonemeEvent::new("IY1", 200, 600, 1.0)],
        };
        let aligned_short = align_dub_segment(&seg_short);
        assert!((aligned_short.tempo_ratio - MIN_TEMPO_RATIO).abs() < 1e-5);
        assert_eq!(aligned_short.aligned_speech_ms, 750);
        assert_eq!(aligned_short.leading_silence_ms, 125);
        assert_eq!(aligned_short.trailing_silence_ms, 125);
        assert_eq!(aligned_short.overflow_ms, 0);
        assert_eq!(
            aligned_short.leading_silence_ms
                + aligned_short.aligned_speech_ms
                + aligned_short.trailing_silence_ms,
            1000
        );
        // First phoneme starts after leading silence padding.
        assert_eq!(aligned_short.aligned_phonemes[0].start_ms, 3125);
        assert_eq!(aligned_short.aligned_phonemes[1].end_ms, 3875);

        // Case 3: Much longer dub (1600 ms raw into 1000 ms slot -> clamped to 1.25x -> 1280 ms speech, 280 ms overflow).
        let seg_long = DubSegment {
            id: 3,
            source_start_ms: 5000,
            source_end_ms: 6000,
            translated_text: "Esta traduccion es bastante mas larga".to_string(),
            raw_dub_duration_ms: 1600,
            phonemes: vec![PhonemeEvent::new("EH1", 0, 1600, 1.0)],
        };
        let aligned_long = align_dub_segment(&seg_long);
        assert!((aligned_long.tempo_ratio - MAX_TEMPO_RATIO).abs() < 1e-5);
        assert_eq!(aligned_long.aligned_speech_ms, 1280);
        assert_eq!(aligned_long.overflow_ms, 280);
        assert_eq!(aligned_long.leading_silence_ms, 0);
        assert_eq!(aligned_long.trailing_silence_ms, 0);
    }

    #[test]
    fn multi_language_project_switches_audio_subtitles_and_visemes_cleanly() {
        let mut proj = DubProject::new("en-US", "English (US)", 4000).unwrap();
        proj.track_mut("en-US").unwrap().add_segment(DubSegment {
            id: 1,
            source_start_ms: 500,
            source_end_ms: 1500,
            translated_text: "Hello world".to_string(),
            raw_dub_duration_ms: 1000,
            phonemes: vec![PhonemeEvent::new("HH", 0, 300, 1.0), PhonemeEvent::new("OW1", 300, 1000, 1.0)],
        });

        let mut es = DubTrack::new("es_ES", "Spanish (Spain)", "scarlet-es-v1", false);
        es.add_segment(DubSegment {
            id: 1,
            source_start_ms: 500,
            source_end_ms: 1500,
            translated_text: "Hola mundo".to_string(),
            raw_dub_duration_ms: 1000,
            phonemes: vec![PhonemeEvent::new("AA1", 0, 500, 1.0), PhonemeEvent::new("M", 500, 1000, 1.0)],
        });
        proj.add_track(es).unwrap();

        assert_eq!(proj.available_languages(), vec!["en-us", "es-es"]);

        // Independent audio vs subtitle switching: Spanish audio + English subtitles.
        proj.switch_audio_language("ES-ES").unwrap();
        assert_eq!(proj.active_audio_language(), "es-es");
        assert_eq!(proj.active_subtitle_language(), Some("en-us"));
        assert_eq!(proj.active_subtitle_at(800).unwrap().text, "Hello world");

        // Active viseme curve follows Spanish audio (AA dominates at 750 ms).
        let es_curve = proj.active_viseme_curve(CoarticulationConfig::default()).unwrap();
        assert_eq!(es_curve.evaluate_at(750).dominant().0, VisemeId::AA);

        // Paired switch moves both audio and subtitles to Spanish.
        proj.switch_language_pair("es-es").unwrap();
        assert_eq!(proj.active_subtitle_at(800).unwrap().text, "Hola mundo");

        // Turning subtitles off returns None.
        proj.switch_subtitle_language(None).unwrap();
        assert!(proj.active_subtitle_at(800).is_none());

        // Removing the active non-source track falls back safely to source_language.
        proj.remove_track("es-es").unwrap();
        assert_eq!(proj.active_audio_language(), "en-us");
        assert_eq!(proj.remove_track("en-us").unwrap_err(), DubError::CannotRemoveSourceLanguage);
    }
}
