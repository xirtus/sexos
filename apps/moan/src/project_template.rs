// SPDX-License-Identifier: GPL-3.0-only
//! Instant DAW Session Template Builder (`#![no_std]` + `alloc`).
//!
//! Provides five production-ready templates ([`TemplateKind`]):
//! - [`TemplateKind::Electronic`]: 128 BPM 4/4, Drums/Bass/Synths/FX buses, ClubLoud master.
//! - [`TemplateKind::RockBand`]: 116 BPM 4/4, Drums/Bass/Guitars/Vocals buses, RockGlue master.
//! - [`TemplateKind::PodcastInterview`]: 100 BPM 4/4, Host/Guest/Music/SFX buses, BroadcastVoice master.
//! - [`TemplateKind::FilmScore`]: 84 BPM 4/4, Strings/Brass/Woodwinds/Percussion/Synth buses, FilmDynamic master.
//! - [`TemplateKind::MasteringSuite`]: 120 BPM 4/4, Mix Print + Reference A/B routing, Transparent master.
//!
//! Each [`SessionTemplate`] pre-configures named tracks, bus routing, aux sends,
//! default BPM and time signature, a calibrated [`MasteringPreset`] / [`MasteringConfig`],
//! and a delivery [`LoudnessStandard`] target.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::mastering_chain::{MasteringChain, MasteringConfig, MasteringPreset};
use crate::stem_exchange::LoudnessStandard;
use crate::track_colors;

/// Canonical master bus identifier.
pub const MASTER_BUS_NAME: &str = "Master";

/// Available instant DAW session templates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateKind {
    /// Electronic / EDM / House production template (128 BPM, `-14 LUFS`, ClubLoud).
    Electronic,
    /// Full live rock band template (116 BPM, `-14 LUFS`, RockGlue).
    RockBand,
    /// Two-mic podcast / broadcast interview template (100 BPM, `-16 LUFS`, BroadcastVoice).
    PodcastInterview,
    /// Orchestral / hybrid film score template (84 BPM, `-23 LUFS`, FilmDynamic).
    FilmScore,
    /// Dedicated stereo mastering & reference A/B suite (120 BPM, `-14 LUFS`, Transparent).
    MasteringSuite,
}

impl TemplateKind {
    /// All five built-in DAW session templates in menu display order.
    pub const ALL: [TemplateKind; 5] = [
        TemplateKind::Electronic,
        TemplateKind::RockBand,
        TemplateKind::PodcastInterview,
        TemplateKind::FilmScore,
        TemplateKind::MasteringSuite,
    ];

    /// Human-readable template name for the New Project dialog.
    #[inline]
    pub const fn display_name(self) -> &'static str {
        match self {
            TemplateKind::Electronic => "Electronic",
            TemplateKind::RockBand => "Rock Band",
            TemplateKind::PodcastInterview => "Podcast Interview",
            TemplateKind::FilmScore => "Film Score",
            TemplateKind::MasteringSuite => "Mastering Suite",
        }
    }

    /// Short description shown in the template browser.
    #[inline]
    pub const fn description(self) -> &'static str {
        match self {
            TemplateKind::Electronic => {
                "128 BPM 4/4 with Drums/Bass/Synths buses, sidechain/reverb sends, and ClubLoud mastering."
            }
            TemplateKind::RockBand => {
                "116 BPM 4/4 with live Drums/Bass/Guitars/Vocals stems, room/plate sends, and RockGlue mastering."
            }
            TemplateKind::PodcastInterview => {
                "100 BPM 4/4 with Host/Guest vocal buses, intro music/SFX beds, and -16 LUFS broadcast mastering."
            }
            TemplateKind::FilmScore => {
                "84 BPM 4/4 with Strings/Brass/Woodwinds/Percussion stems, concert hall send, and -23 LUFS EBU R128 mastering."
            }
            TemplateKind::MasteringSuite => {
                "Stereo mix print + Reference A/B comparison routing with Transparent brickwall mastering strip."
            }
        }
    }
}

/// Musical time signature (`numerator / denominator`, e.g., `4/4` or `6/8`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeSignature {
    /// Beats per measure (`1..=16`).
    pub numerator: u8,
    /// Beat note value (`2`, `4`, `8`, or `16`).
    pub denominator: u8,
}

impl TimeSignature {
    /// Standard 4/4 common time.
    pub const COMMON_4_4: Self = Self {
        numerator: 4,
        denominator: 4,
    };

    /// Validate that numerator is in `1..=16` and denominator is a power of two in `2..=16`.
    #[inline]
    pub const fn is_valid(self) -> bool {
        self.numerator >= 1
            && self.numerator <= 16
            && matches!(self.denominator, 2 | 4 | 8 | 16)
    }
}

/// Content type of a pre-configured template track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    /// Stereo or mono audio track.
    Audio,
    /// MIDI instrument / synthesizer track.
    Midi,
    /// Spoken or sung vocal track.
    Vocal,
    /// Reference A/B comparison track (routed directly to monitor/master bypass).
    Reference,
}

/// Role of a mixer bus in the template routing graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusKind {
    /// Stem / submix group bus (e.g., `Drums Bus`, `Vocals Bus`).
    Group,
    /// Parallel auxiliary FX return bus (e.g., `Plate Reverb`, `Ping-Pong Delay`).
    AuxFx,
    /// Final stereo master output bus hosting the [`MasteringChain`].
    Master,
}

/// Aux / FX send from a track or bus to a target [`TemplateBus`].
#[derive(Clone, Debug, PartialEq)]
pub struct TemplateSend {
    /// Name of the destination bus (must match a bus in [`SessionTemplate::buses`]).
    pub target_bus: String,
    /// Send level in dB (e.g., `-12.0` dB).
    pub level_db: f32,
    /// Whether the send taps pre-fader (`true`) or post-fader (`false`).
    pub pre_fader: bool,
}

impl TemplateSend {
    /// Create a post-fader send to `target_bus` at `level_db`.
    pub fn post_fader(target_bus: &str, level_db: f32) -> Self {
        Self {
            target_bus: target_bus.to_string(),
            level_db,
            pre_fader: false,
        }
    }

    /// Create a pre-fader send to `target_bus` at `level_db`.
    pub fn pre_fader(target_bus: &str, level_db: f32) -> Self {
        Self {
            target_bus: target_bus.to_string(),
            level_db,
            pre_fader: true,
        }
    }
}

/// Pre-configured mixer track inside a [`SessionTemplate`].
#[derive(Clone, Debug, PartialEq)]
pub struct TemplateTrack {
    /// Track display name (e.g., `"Kick"`, `"Lead Vocal"`).
    pub name: String,
    /// Track content kind.
    pub kind: TrackKind,
    /// RGB accent color (`0xRRGGBB`, aligned with [`crate::track_colors`]).
    pub color_rgb: u32,
    /// Initial fader gain in dB (`0.0` = unity).
    pub gain_db: f32,
    /// Initial stereo pan (`-1.0` = hard left, `0.0` = center, `+1.0` = hard right).
    pub pan: f32,
    /// Destination bus name (group bus or [`MASTER_BUS_NAME`]).
    pub output_bus: String,
    /// Auxiliary sends from this track.
    pub sends: Vec<TemplateSend>,
    /// Whether the track starts muted (e.g., Reference A/B track).
    pub muted: bool,
    /// Whether the track starts record-armed.
    pub record_armed: bool,
}

/// Pre-configured mixer bus inside a [`SessionTemplate`].
#[derive(Clone, Debug, PartialEq)]
pub struct TemplateBus {
    /// Unique bus name (e.g., `"Drums Bus"`, `"Hall Reverb"`, `"Master"`).
    pub name: String,
    /// Bus role (`Group`, `AuxFx`, or `Master`).
    pub kind: BusKind,
    /// Initial bus fader gain in dB.
    pub gain_db: f32,
    /// Downstream routing destination (`None` for the terminal `Master` bus).
    pub routes_to: Option<String>,
    /// Optional built-in FX insert tag (e.g., `"ConvReverb:ConcertHall"`, `"PingPongDelay"`).
    pub insert_fx: Option<String>,
}

/// Complete instant DAW session template produced by [`SessionTemplate::from_kind`].
#[derive(Clone, Debug, PartialEq)]
pub struct SessionTemplate {
    /// Source template kind.
    pub kind: TemplateKind,
    /// Session title.
    pub title: String,
    /// Default project tempo in beats per minute (`30.0..=300.0`).
    pub bpm: f32,
    /// Default musical time signature.
    pub time_signature: TimeSignature,
    /// Pre-configured tracks in mixer order.
    pub tracks: Vec<TemplateTrack>,
    /// Pre-configured group, aux FX, and master buses.
    pub buses: Vec<TemplateBus>,
    /// Selected mastering strip preset.
    pub mastering_preset: MasteringPreset,
    /// Full mastering strip configuration (customizable per session).
    pub mastering_config: MasteringConfig,
    /// Target delivery loudness standard (LUFS + true-peak ceiling).
    pub loudness_target: LoudnessStandard,
}

impl SessionTemplate {
    /// Build a complete, validated [`SessionTemplate`] for the requested [`TemplateKind`].
    pub fn from_kind(kind: TemplateKind) -> Self {
        match kind {
            TemplateKind::Electronic => Self::build_electronic(),
            TemplateKind::RockBand => Self::build_rock_band(),
            TemplateKind::PodcastInterview => Self::build_podcast_interview(),
            TemplateKind::FilmScore => Self::build_film_score(),
            TemplateKind::MasteringSuite => Self::build_mastering_suite(),
        }
    }

    /// Override session title (builder pattern).
    pub fn with_title(mut self, title: &str) -> Self {
        self.title = title.to_string();
        self
    }

    /// Override default BPM, clamped to `30.0..=300.0` (builder pattern).
    pub fn with_bpm(mut self, bpm: f32) -> Self {
        if bpm.is_finite() {
            self.bpm = bpm.clamp(30.0, 300.0);
        }
        self
    }

    /// Override time signature if valid (builder pattern).
    pub fn with_time_signature(mut self, ts: TimeSignature) -> Self {
        if ts.is_valid() {
            self.time_signature = ts;
        }
        self
    }

    /// Override mastering preset and synchronize [`Self::mastering_config`] (builder pattern).
    pub fn with_mastering_preset(mut self, preset: MasteringPreset) -> Self {
        self.mastering_preset = preset;
        self.mastering_config = preset.config();
        self
    }

    /// Override delivery loudness target (builder pattern).
    pub fn with_loudness_target(mut self, target: LoudnessStandard) -> Self {
        self.loudness_target = target;
        self
    }

    /// Target integrated loudness in LUFS for this template.
    #[inline]
    pub fn target_lufs(&self) -> f32 {
        self.loudness_target.target_lufs()
    }

    /// Configured brickwall true-peak ceiling in dBTP.
    #[inline]
    pub fn ceiling_dbtp(&self) -> f32 {
        self.mastering_config.limiter.ceiling_dbtp
    }

    /// Instantiate a ready-to-run zero-alloc [`MasteringChain`] configured for this template.
    pub fn build_mastering_chain(&self, sample_rate: f32) -> MasteringChain {
        MasteringChain::new(sample_rate, self.mastering_config)
    }

    /// Validate structural integrity of the template:
    /// - BPM in `30.0..=300.0` and valid time signature.
    /// - At least one track and a terminal `Master` bus.
    /// - Every track `output_bus`, every bus `routes_to`, and every send `target_bus`
    ///   resolves to a defined bus in `self.buses`.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !self.bpm.is_finite() || self.bpm < 30.0 || self.bpm > 300.0 {
            return Err("BPM out of range 30..=300");
        }
        if !self.time_signature.is_valid() {
            return Err("Invalid time signature");
        }
        if self.tracks.is_empty() {
            return Err("Template must contain at least one track");
        }
        let has_master = self
            .buses
            .iter()
            .any(|b| b.kind == BusKind::Master && b.name == MASTER_BUS_NAME && b.routes_to.is_none());
        if !has_master {
            return Err("Template must define a terminal Master bus");
        }
        for bus in &self.buses {
            if let Some(dest) = &bus.routes_to {
                if dest == &bus.name || !self.buses.iter().any(|b| &b.name == dest) {
                    return Err("Bus routes_to references unknown or self bus");
                }
            }
        }
        for track in &self.tracks {
            if !self.buses.iter().any(|b| b.name == track.output_bus) {
                return Err("Track output_bus references unknown bus");
            }
            if !track.pan.is_finite() || track.pan < -1.0 || track.pan > 1.0 {
                return Err("Track pan out of range -1.0..=1.0");
            }
            for send in &track.sends {
                if !self.buses.iter().any(|b| b.name == send.target_bus) {
                    return Err("Track send target_bus references unknown bus");
                }
            }
        }
        Ok(())
    }

    fn make_track(
        index: usize,
        name: &str,
        kind: TrackKind,
        gain_db: f32,
        pan: f32,
        output_bus: &str,
        sends: Vec<TemplateSend>,
        muted: bool,
        record_armed: bool,
    ) -> TemplateTrack {
        TemplateTrack {
            name: name.to_string(),
            kind,
            color_rgb: track_colors::accent(index),
            gain_db,
            pan,
            output_bus: output_bus.to_string(),
            sends,
            muted,
            record_armed,
        }
    }

    fn make_bus(
        name: &str,
        kind: BusKind,
        gain_db: f32,
        routes_to: Option<&str>,
        insert_fx: Option<&str>,
    ) -> TemplateBus {
        TemplateBus {
            name: name.to_string(),
            kind,
            gain_db,
            routes_to: routes_to.map(ToString::to_string),
            insert_fx: insert_fx.map(ToString::to_string),
        }
    }

    fn build_electronic() -> Self {
        let preset = MasteringPreset::ClubLoud;
        let buses = vec![
            Self::make_bus("Drums Bus", BusKind::Group, 0.0, Some(MASTER_BUS_NAME), Some("GlueComp")),
            Self::make_bus("Bass Bus", BusKind::Group, 0.0, Some(MASTER_BUS_NAME), Some("MonoBass120")),
            Self::make_bus("Synths Bus", BusKind::Group, -1.0, Some(MASTER_BUS_NAME), Some("SidechainDuck")),
            Self::make_bus("Plate Reverb", BusKind::AuxFx, -6.0, Some(MASTER_BUS_NAME), Some("ConvReverb:StudioPlate")),
            Self::make_bus("Ping-Pong Delay", BusKind::AuxFx, -8.0, Some(MASTER_BUS_NAME), Some("PingPongDelay:1/8D")),
            Self::make_bus(MASTER_BUS_NAME, BusKind::Master, 0.0, None, Some("MasteringChain:ClubLoud")),
        ];
        let tracks = vec![
            Self::make_track(0, "Kick", TrackKind::Midi, 0.0, 0.0, "Drums Bus", vec![], false, false),
            Self::make_track(
                1,
                "Perc & Hats",
                TrackKind::Midi,
                -3.0,
                0.0,
                "Drums Bus",
                vec![TemplateSend::post_fader("Plate Reverb", -16.0)],
                false,
                false,
            ),
            Self::make_track(2, "Sub Bass", TrackKind::Midi, -2.0, 0.0, "Bass Bus", vec![], false, false),
            Self::make_track(
                3,
                "Lead Synth",
                TrackKind::Midi,
                -4.0,
                0.0,
                "Synths Bus",
                vec![
                    TemplateSend::post_fader("Plate Reverb", -12.0),
                    TemplateSend::post_fader("Ping-Pong Delay", -14.0),
                ],
                false,
                true,
            ),
            Self::make_track(
                4,
                "Pad & Atmos",
                TrackKind::Midi,
                -6.0,
                0.0,
                "Synths Bus",
                vec![TemplateSend::post_fader("Plate Reverb", -9.0)],
                false,
                false,
            ),
            Self::make_track(
                5,
                "FX & Risers",
                TrackKind::Audio,
                -5.0,
                0.0,
                MASTER_BUS_NAME,
                vec![TemplateSend::post_fader("Ping-Pong Delay", -10.0)],
                false,
                false,
            ),
        ];
        Self {
            kind: TemplateKind::Electronic,
            title: "Electronic Session".to_string(),
            bpm: 128.0,
            time_signature: TimeSignature::COMMON_4_4,
            tracks,
            buses,
            mastering_preset: preset,
            mastering_config: preset.config(),
            loudness_target: LoudnessStandard::YouTubeNeg14,
        }
    }

    fn build_rock_band() -> Self {
        let preset = MasteringPreset::RockGlue;
        let buses = vec![
            Self::make_bus("Drums Bus", BusKind::Group, 0.0, Some(MASTER_BUS_NAME), Some("ParallelComp")),
            Self::make_bus("Bass Bus", BusKind::Group, -1.0, Some(MASTER_BUS_NAME), None),
            Self::make_bus("Guitars Bus", BusKind::Group, -2.0, Some(MASTER_BUS_NAME), None),
            Self::make_bus("Vocals Bus", BusKind::Group, 0.0, Some(MASTER_BUS_NAME), Some("VoiceCleanup")),
            Self::make_bus("Drum Room", BusKind::AuxFx, -7.0, Some(MASTER_BUS_NAME), Some("ConvReverb:SmallRoom")),
            Self::make_bus("Vocal Plate", BusKind::AuxFx, -8.0, Some(MASTER_BUS_NAME), Some("ConvReverb:StudioPlate")),
            Self::make_bus(MASTER_BUS_NAME, BusKind::Master, 0.0, None, Some("MasteringChain:RockGlue")),
        ];
        let tracks = vec![
            Self::make_track(
                0,
                "Drum Kit",
                TrackKind::Audio,
                0.0,
                0.0,
                "Drums Bus",
                vec![TemplateSend::post_fader("Drum Room", -10.0)],
                false,
                false,
            ),
            Self::make_track(1, "Bass Guitar", TrackKind::Audio, -1.5, 0.0, "Bass Bus", vec![], false, false),
            Self::make_track(
                2,
                "Rhythm Guitar L",
                TrackKind::Audio,
                -3.0,
                -0.75,
                "Guitars Bus",
                vec![TemplateSend::post_fader("Drum Room", -18.0)],
                false,
                false,
            ),
            Self::make_track(
                3,
                "Rhythm Guitar R",
                TrackKind::Audio,
                -3.0,
                0.75,
                "Guitars Bus",
                vec![TemplateSend::post_fader("Drum Room", -18.0)],
                false,
                false,
            ),
            Self::make_track(
                4,
                "Lead Guitar",
                TrackKind::Audio,
                -2.0,
                0.15,
                "Guitars Bus",
                vec![TemplateSend::post_fader("Vocal Plate", -14.0)],
                false,
                false,
            ),
            Self::make_track(
                5,
                "Lead Vocal",
                TrackKind::Vocal,
                0.0,
                0.0,
                "Vocals Bus",
                vec![TemplateSend::post_fader("Vocal Plate", -11.0)],
                false,
                true,
            ),
        ];
        Self {
            kind: TemplateKind::RockBand,
            title: "Rock Band Session".to_string(),
            bpm: 116.0,
            time_signature: TimeSignature::COMMON_4_4,
            tracks,
            buses,
            mastering_preset: preset,
            mastering_config: preset.config(),
            loudness_target: LoudnessStandard::YouTubeNeg14,
        }
    }

    fn build_podcast_interview() -> Self {
        let preset = MasteringPreset::BroadcastVoice;
        let buses = vec![
            Self::make_bus("Dialogue Bus", BusKind::Group, 0.0, Some(MASTER_BUS_NAME), Some("VoiceCleanup:Podcast")),
            Self::make_bus("Music & SFX Bus", BusKind::Group, -6.0, Some(MASTER_BUS_NAME), Some("AutoDuckDialogue")),
            Self::make_bus("Room Ambience", BusKind::AuxFx, -18.0, Some(MASTER_BUS_NAME), Some("ConvReverb:SmallRoom")),
            Self::make_bus(MASTER_BUS_NAME, BusKind::Master, 0.0, None, Some("MasteringChain:BroadcastVoice")),
        ];
        let tracks = vec![
            Self::make_track(
                0,
                "Host Mic",
                TrackKind::Vocal,
                0.0,
                0.0,
                "Dialogue Bus",
                vec![TemplateSend::post_fader("Room Ambience", -24.0)],
                false,
                true,
            ),
            Self::make_track(
                1,
                "Guest Mic",
                TrackKind::Vocal,
                0.0,
                0.0,
                "Dialogue Bus",
                vec![TemplateSend::post_fader("Room Ambience", -24.0)],
                false,
                true,
            ),
            Self::make_track(2, "Intro / Outro Music", TrackKind::Audio, -4.0, 0.0, "Music & SFX Bus", vec![], false, false),
            Self::make_track(3, "Soundboard SFX", TrackKind::Audio, -3.0, 0.0, "Music & SFX Bus", vec![], false, false),
        ];
        Self {
            kind: TemplateKind::PodcastInterview,
            title: "Podcast Interview".to_string(),
            bpm: 100.0,
            time_signature: TimeSignature::COMMON_4_4,
            tracks,
            buses,
            mastering_preset: preset,
            mastering_config: preset.config(),
            loudness_target: LoudnessStandard::AppleNeg16,
        }
    }

    fn build_film_score() -> Self {
        let preset = MasteringPreset::FilmDynamic;
        let buses = vec![
            Self::make_bus("Strings Bus", BusKind::Group, 0.0, Some(MASTER_BUS_NAME), None),
            Self::make_bus("Brass Bus", BusKind::Group, -1.0, Some(MASTER_BUS_NAME), None),
            Self::make_bus("Woodwinds Bus", BusKind::Group, -1.0, Some(MASTER_BUS_NAME), None),
            Self::make_bus("Percussion Bus", BusKind::Group, 0.0, Some(MASTER_BUS_NAME), None),
            Self::make_bus("Hybrid Synth Bus", BusKind::Group, -2.0, Some(MASTER_BUS_NAME), None),
            Self::make_bus("Concert Hall", BusKind::AuxFx, -6.0, Some(MASTER_BUS_NAME), Some("ConvReverb:ConcertHall")),
            Self::make_bus(MASTER_BUS_NAME, BusKind::Master, 0.0, None, Some("MasteringChain:FilmDynamic")),
        ];
        let tracks = vec![
            Self::make_track(
                0,
                "Orchestral Strings",
                TrackKind::Midi,
                0.0,
                0.0,
                "Strings Bus",
                vec![TemplateSend::post_fader("Concert Hall", -8.0)],
                false,
                true,
            ),
            Self::make_track(
                1,
                "Horns & Brass",
                TrackKind::Midi,
                -1.0,
                0.1,
                "Brass Bus",
                vec![TemplateSend::post_fader("Concert Hall", -9.0)],
                false,
                false,
            ),
            Self::make_track(
                2,
                "Woodwinds",
                TrackKind::Midi,
                -2.0,
                -0.1,
                "Woodwinds Bus",
                vec![TemplateSend::post_fader("Concert Hall", -10.0)],
                false,
                false,
            ),
            Self::make_track(
                3,
                "Timpani & Percussion",
                TrackKind::Midi,
                0.0,
                0.0,
                "Percussion Bus",
                vec![TemplateSend::post_fader("Concert Hall", -11.0)],
                false,
                false,
            ),
            Self::make_track(
                4,
                "Hybrid Pulse & Sub",
                TrackKind::Midi,
                -3.0,
                0.0,
                "Hybrid Synth Bus",
                vec![TemplateSend::post_fader("Concert Hall", -14.0)],
                false,
                false,
            ),
            Self::make_track(5, "Dialogue Guide", TrackKind::Audio, -6.0, 0.0, MASTER_BUS_NAME, vec![], false, false),
        ];
        Self {
            kind: TemplateKind::FilmScore,
            title: "Film Score Cue".to_string(),
            bpm: 84.0,
            time_signature: TimeSignature::COMMON_4_4,
            tracks,
            buses,
            mastering_preset: preset,
            mastering_config: preset.config(),
            loudness_target: LoudnessStandard::BroadcastNeg23,
        }
    }

    fn build_mastering_suite() -> Self {
        let preset = MasteringPreset::Transparent;
        let buses = vec![
            Self::make_bus("Print Bus", BusKind::Group, 0.0, Some(MASTER_BUS_NAME), None),
            Self::make_bus("Reference Bus", BusKind::Group, 0.0, Some(MASTER_BUS_NAME), Some("BypassMaster")),
            Self::make_bus(MASTER_BUS_NAME, BusKind::Master, 0.0, None, Some("MasteringChain:Transparent")),
        ];
        let tracks = vec![
            Self::make_track(0, "Stereo Mix Print", TrackKind::Audio, 0.0, 0.0, "Print Bus", vec![], false, false),
            Self::make_track(1, "Reference Track A", TrackKind::Reference, 0.0, 0.0, "Reference Bus", vec![], true, false),
            Self::make_track(2, "Reference Track B", TrackKind::Reference, 0.0, 0.0, "Reference Bus", vec![], true, false),
        ];
        Self {
            kind: TemplateKind::MasteringSuite,
            title: "Mastering Suite".to_string(),
            bpm: 120.0,
            time_signature: TimeSignature::COMMON_4_4,
            tracks,
            buses,
            mastering_preset: preset,
            mastering_config: preset.config(),
            loudness_target: LoudnessStandard::YouTubeNeg14,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mastering_chain::{CEILING_LOUD_DBTP, CEILING_STREAMING_DBTP};

    #[test]
    fn all_five_session_templates_build_valid_routing_and_mastering_chains() {
        assert_eq!(TemplateKind::ALL.len(), 5);

        for &kind in &TemplateKind::ALL {
            let tpl = SessionTemplate::from_kind(kind);
            assert!(
                tpl.validate().is_ok(),
                "template {:?} failed validation: {:?}",
                kind,
                tpl.validate()
            );
            assert!(!kind.display_name().is_empty());
            assert!(!kind.description().is_empty());
            assert!(!tpl.tracks.is_empty());
            assert!(tpl.tracks.len() <= crate::MAX_TRACKS);
            assert!(tpl.buses.iter().any(|b| b.kind == BusKind::Master));

            // Instantiating the MasteringChain from the template should work and enforce its ceiling
            let mut chain = tpl.build_mastering_chain(48_000.0);
            let ceiling_lin = chain.limiter.ceiling_linear();
            for _ in 0..512 {
                let (ol, or) = chain.process_sample(1.5, -1.5);
                assert!(ol.abs() <= ceiling_lin && or.abs() <= ceiling_lin);
            }
        }
    }

    #[test]
    fn template_presets_match_genre_bpm_loudness_and_ceiling_targets() {
        let edm = SessionTemplate::from_kind(TemplateKind::Electronic);
        assert_eq!(edm.bpm, 128.0);
        assert_eq!(edm.mastering_preset, MasteringPreset::ClubLoud);
        assert_eq!(edm.target_lufs(), -14.0);
        assert_eq!(edm.ceiling_dbtp(), CEILING_LOUD_DBTP);

        let rock = SessionTemplate::from_kind(TemplateKind::RockBand);
        assert_eq!(rock.bpm, 116.0);
        assert_eq!(rock.mastering_preset, MasteringPreset::RockGlue);
        assert_eq!(rock.target_lufs(), -14.0);
        assert_eq!(rock.ceiling_dbtp(), CEILING_STREAMING_DBTP);
        // Verify stereo-panned rhythm guitars exist
        assert!(rock.tracks.iter().any(|t| t.pan < -0.5));
        assert!(rock.tracks.iter().any(|t| t.pan > 0.5));

        let pod = SessionTemplate::from_kind(TemplateKind::PodcastInterview);
        assert_eq!(pod.mastering_preset, MasteringPreset::BroadcastVoice);
        assert_eq!(pod.target_lufs(), -16.0);
        assert!(pod.tracks.iter().any(|t| t.name == "Host Mic" && t.record_armed));
        assert!(pod.tracks.iter().any(|t| t.name == "Guest Mic" && t.record_armed));

        let film = SessionTemplate::from_kind(TemplateKind::FilmScore);
        assert_eq!(film.bpm, 84.0);
        assert_eq!(film.mastering_preset, MasteringPreset::FilmDynamic);
        assert_eq!(film.target_lufs(), -23.0);
        assert!(film.buses.iter().any(|b| b.name == "Concert Hall" && b.kind == BusKind::AuxFx));

        let master = SessionTemplate::from_kind(TemplateKind::MasteringSuite);
        assert_eq!(master.mastering_preset, MasteringPreset::Transparent);
        assert_eq!(master.target_lufs(), -14.0);
        assert_eq!(master.ceiling_dbtp(), CEILING_STREAMING_DBTP);
        assert!(master
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Reference && t.muted)
            .count()
            >= 2);
    }

    #[test]
    fn template_builder_overrides_and_validation_guard_invalid_configs() {
        let custom = SessionTemplate::from_kind(TemplateKind::Electronic)
            .with_title("Midnight Techno")
            .with_bpm(134.0)
            .with_time_signature(TimeSignature {
                numerator: 6,
                denominator: 8,
            })
            .with_mastering_preset(MasteringPreset::Transparent)
            .with_loudness_target(LoudnessStandard::Custom(-12.0));

        assert_eq!(custom.title, "Midnight Techno");
        assert_eq!(custom.bpm, 134.0);
        assert_eq!(custom.time_signature.numerator, 6);
        assert_eq!(custom.time_signature.denominator, 8);
        assert_eq!(custom.target_lufs(), -12.0);
        assert_eq!(custom.mastering_preset, MasteringPreset::Transparent);
        assert!(custom.validate().is_ok());

        // Broken routing should be caught by validate()
        let mut broken = SessionTemplate::from_kind(TemplateKind::MasteringSuite);
        broken.tracks[0].output_bus = "NonExistentBus".to_string();
        assert!(broken.validate().is_err());
    }
}
