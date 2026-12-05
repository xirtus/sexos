// SPDX-License-Identifier: GPL-3.0-only
//! Unified Moan Live Studio Pipeline Orchestrator (`#![no_std]` + `alloc`).
//!
//! Connects Moan's modular DAW subsystems into a single end-to-end recording, mixing and
//! video-scoring session ([`MoanStudioSession`]):
//!
//! 1. **Session Template Bootstrap** ([`SessionTemplate`]): initializes BPM, time signature,
//!    track/bus topology, calibrated [`MasteringChain`] preset, convolution reverb space,
//!    and delivery [`LoudnessStandard`] for `Electronic`, `RockBand`, `PodcastInterview`,
//!    `FilmScore`, and `MasteringSuite`.
//! 2. **MIDI Performance Lane**: tempo-synced [`Arpeggiator`] -> [`GrooveTemplate`] &
//!    [`ScaleLock`] humanization ([`HumanizeConfig`]) -> zero-alloc polyphonic [`Sampler`].
//! 3. **Effects & Mastering Lane**: parallel [`ConvReverb`] aux send -> 4-stage
//!    [`MasteringChain`] (`TiltEq` -> `GlueCompressor` -> `MidSideImager` ->
//!    `LookaheadLimiter` + `TpdfDither`) -> ITU-R BS.1770-4 [`LufsMeter`].
//! 4. **Video-Sync & Splicy Round-Trip**: [`SmpteChaseLock`] PLL timecode chase +
//!    `SXST` v1 [`MoanStudioSession::import_splicy_stems`] and
//!    [`MoanStudioSession::export_mastered_stems`] (loudness-normalized for YouTube
//!    `-14 LUFS`, Broadcast `-23 LUFS`, Apple `-16 LUFS`, or custom).

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::arpeggiator::{ArpConfig, ArpEventKind, Arpeggiator};
use crate::conv_reverb::{ConvReverb, IrConfig, IrPreset};
use crate::mastering_chain::{MasteringChain, MasteringConfig, MasteringMeters, MasteringPreset};
use crate::midi_humanize::{humanize_notes, GrooveTemplate, HumanizeConfig, ScaleLock};
use crate::midi_ops::MidiNote;
use crate::project_template::{BusKind, SessionTemplate, TemplateKind};
use crate::sampler_slicer::{SampleBuffer, SampleZone, Sampler, TransientConfig};
use crate::smpte_sync::{
    ChaseCorrection, ChaseLockConfig, ChaseLockState, FrameRate, SmpteChaseLock, SmpteError,
    SmpteTimecode,
};
use crate::spectral_fft::{LufsMeter, LufsReading};
use crate::stem_exchange::{
    LoudnessStandard, MasteredSxstExport, MoanStemSession, StemExchangeError, StemRole, StemTrack,
    TimelineMarker,
};

/// Default studio audio sample rate in Hz (`48 kHz`).
pub const DEFAULT_STUDIO_SAMPLE_RATE: u32 = 48_000;

/// Default MIDI ticks per quarter note (PPQN) for groove/humanization mapping.
pub const DEFAULT_PPQN: u64 = 480;

/// Errors returned by [`MoanStudioSession`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StudioPipelineError {
    /// Template structural validation failed.
    InvalidTemplate(&'static str),
    /// SMPTE timecode or chase-sync error.
    Smpte(SmpteError),
    /// `SXST` v1 stem import/export error.
    StemExchange(StemExchangeError),
    /// Requested block or buffer length is invalid.
    InvalidBlockLength,
}

impl From<SmpteError> for StudioPipelineError {
    fn from(err: SmpteError) -> Self {
        Self::Smpte(err)
    }
}

impl From<StemExchangeError> for StudioPipelineError {
    fn from(err: StemExchangeError) -> Self {
        Self::StemExchange(err)
    }
}

/// Real-time telemetry returned by [`MoanStudioSession::render_block`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StudioBlockTelemetry {
    /// Number of stereo sample frames rendered in this block.
    pub samples_rendered: usize,
    /// Number of raw [`Arpeggiator`] events emitted during this block.
    pub arp_events_emitted: usize,
    /// Number of humanized sampler note-on triggers dispatched during this block.
    pub sampler_notes_triggered: usize,
    /// Active polyphonic voices remaining in [`Sampler`] after the block.
    pub active_sampler_voices: usize,
    /// Snapshot of 4-stage mastering strip gain-reduction & peak meters.
    pub mastering_meters: MasteringMeters,
    /// Snapshot of ITU-R BS.1770-4 loudness & 4x true-peak readings.
    pub lufs: LufsReading,
    /// Current SMPTE timecode at the end of the rendered block.
    pub smpte_timecode: SmpteTimecode,
    /// Most recent SMPTE chase-lock correction, if chase sync was updated.
    pub chase_correction: Option<ChaseCorrection>,
    /// Maximum absolute output sample magnitude in this block.
    pub output_peak_linear: f32,
}

/// Result of an offline or multi-block render via [`MoanStudioSession::render_performance`].
#[derive(Clone, Debug)]
pub struct RenderedStudioMix {
    /// Mastered left-channel PCM samples.
    pub left: Vec<f32>,
    /// Mastered right-channel PCM samples.
    pub right: Vec<f32>,
    /// Final ITU-R BS.1770-4 loudness & 4x true-peak reading.
    pub lufs: LufsReading,
    /// Final mastering chain meters.
    pub mastering_meters: MasteringMeters,
    /// Total raw arpeggiator events emitted across the render.
    pub arp_events_total: usize,
    /// Total humanized sampler note-ons triggered across the render.
    pub notes_triggered_total: usize,
    /// Total distinct pitches triggered on the sampler (in chronological order).
    pub triggered_pitches: Vec<u8>,
    /// SMPTE timecode at the end of the rendered span.
    pub end_timecode: SmpteTimecode,
}

/// Scheduled sample-accurate MIDI event for the [`Sampler`] after humanization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScheduledSamplerEvent {
    /// Absolute session sample index (relative to session start).
    sample_index: u64,
    /// MIDI pitch (`0..=127`), already snapped via [`ScaleLock`] when configured.
    pitch: u8,
    /// MIDI velocity (`0..=127`).
    velocity: u8,
    /// `true` for Note-On, `false` for Note-Off.
    is_note_on: bool,
}

/// Select the initial [`IrPreset`] matching a [`SessionTemplate`]'s Aux FX bus definition.
fn infer_reverb_preset(template: &SessionTemplate) -> IrPreset {
    for bus in &template.buses {
        if bus.kind == BusKind::AuxFx {
            if let Some(ref fx) = bus.insert_fx {
                if fx.contains("ConcertHall") {
                    return IrPreset::ConcertHall;
                }
                if fx.contains("StudioPlate") {
                    return IrPreset::StudioPlate;
                }
                if fx.contains("SmallRoom") {
                    return IrPreset::SmallRoom;
                }
                if fx.contains("Cathedral") {
                    return IrPreset::Cathedral;
                }
            }
        }
    }
    match template.kind {
        TemplateKind::Electronic | TemplateKind::RockBand => IrPreset::StudioPlate,
        TemplateKind::FilmScore => IrPreset::ConcertHall,
        TemplateKind::PodcastInterview | TemplateKind::MasteringSuite => IrPreset::SmallRoom,
    }
}

/// Default parallel reverb aux send level (`0.0..=1.0`) per [`TemplateKind`].
fn default_reverb_send(kind: TemplateKind) -> f32 {
    match kind {
        TemplateKind::Electronic => 0.22,
        TemplateKind::RockBand => 0.20,
        TemplateKind::PodcastInterview => 0.08,
        TemplateKind::FilmScore => 0.30,
        TemplateKind::MasteringSuite => 0.0,
    }
}

/// Default SMPTE [`FrameRate`] per [`TemplateKind`].
fn default_frame_rate(kind: TemplateKind) -> FrameRate {
    match kind {
        TemplateKind::FilmScore => FrameRate::Fps24,
        TemplateKind::PodcastInterview => FrameRate::Fps2997Drop,
        TemplateKind::Electronic | TemplateKind::RockBand | TemplateKind::MasteringSuite => {
            FrameRate::Fps30
        }
    }
}

/// Unified live DAW & video-scoring studio pipeline orchestrator.
///
/// Wires together:
/// - [`SessionTemplate`] (template metadata, tempo, routing, loudness target)
/// - [`Arpeggiator`] -> [`HumanizeConfig`] (`GrooveTemplate` + `ScaleLock` + bounded jitter) -> [`Sampler`]
/// - Parallel [`ConvReverb`] aux send -> 4-stage [`MasteringChain`] -> [`LufsMeter`]
/// - [`SmpteChaseLock`] timecode chase + `SXST` v1 [`MoanStemSession`] Splicy round-trip
pub struct MoanStudioSession {
    template: SessionTemplate,
    sample_rate: u32,
    ppqn: u64,

    // MIDI Performance Lane
    arpeggiator: Arpeggiator,
    humanize_config: HumanizeConfig,
    sampler: Sampler,
    pending_events: Vec<ScheduledSamplerEvent>,
    /// Per arpeggiator pitch: the sounding note's output pitch, its scheduled note-on sample,
    /// and the groove/jitter shift (samples) applied to it, so its note-off moves with it.
    note_shifts: alloc::collections::BTreeMap<u8, (u8, u64, i64)>,
    last_triggered_pitches: Vec<u8>,

    // Effects & Mastering Lane
    conv_reverb: ConvReverb,
    reverb_send_level: f32,
    mastering: MasteringChain,
    lufs_meter: LufsMeter,
    aux_l: Vec<f32>,
    aux_r: Vec<f32>,

    // Video-Sync & Splicy Stem Round-Trip
    frame_rate: FrameRate,
    start_tc: SmpteTimecode,
    origin_sample: u64,
    playhead_samples: u64,
    smpte_chase: SmpteChaseLock,
    last_chase_correction: Option<ChaseCorrection>,
    splicy_session: Option<MoanStemSession>,
    stem_bed_left: Vec<f32>,
    stem_bed_right: Vec<f32>,
    markers: Vec<TimelineMarker>,
}

impl MoanStudioSession {
    /// Bootstrap a complete [`MoanStudioSession`] from a validated [`SessionTemplate`].
    pub fn from_template(
        template: SessionTemplate,
        sample_rate: u32,
    ) -> Result<Self, StudioPipelineError> {
        template
            .validate()
            .map_err(StudioPipelineError::InvalidTemplate)?;

        let sr = sample_rate.max(8_000);
        let sr_f32 = sr as f32;
        let ir_preset = infer_reverb_preset(&template);
        let reverb_send_level = default_reverb_send(template.kind);
        let frame_rate = default_frame_rate(template.kind);
        let start_tc = SmpteTimecode::zero(frame_rate);
        let mastering = template.build_mastering_chain(sr_f32);

        Ok(Self {
            template,
            sample_rate: sr,
            ppqn: DEFAULT_PPQN,
            arpeggiator: Arpeggiator::new(ArpConfig::default()),
            humanize_config: HumanizeConfig::default(),
            sampler: Sampler::new(sr_f32),
            pending_events: Vec::with_capacity(64),
            note_shifts: alloc::collections::BTreeMap::new(),
            last_triggered_pitches: Vec::with_capacity(64),
            // Aux reverb runs 100% wet on its parallel send bus.
            conv_reverb: ConvReverb::from_preset(ir_preset, sr_f32, 1.0),
            reverb_send_level,
            mastering,
            lufs_meter: LufsMeter::new(sr_f32),
            aux_l: vec![0.0; 1024],
            aux_r: vec![0.0; 1024],
            frame_rate,
            start_tc,
            origin_sample: 0,
            playhead_samples: 0,
            smpte_chase: SmpteChaseLock::new(sr, frame_rate),
            last_chase_correction: None,
            splicy_session: None,
            stem_bed_left: Vec::new(),
            stem_bed_right: Vec::new(),
            markers: Vec::new(),
        })
    }

    /// Convenience constructor bootstrapping directly from a [`TemplateKind`].
    pub fn from_kind(kind: TemplateKind, sample_rate: u32) -> Result<Self, StudioPipelineError> {
        Self::from_template(SessionTemplate::from_kind(kind), sample_rate)
    }

    // -----------------------------------------------------------------------
    // Session & Template Accessors
    // -----------------------------------------------------------------------

    /// Active [`SessionTemplate`] metadata and routing configuration.
    #[inline]
    pub fn template(&self) -> &SessionTemplate {
        &self.template
    }

    /// Session audio sample rate in Hz.
    #[inline]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Project tempo in BPM.
    #[inline]
    pub fn bpm(&self) -> f32 {
        self.template.bpm
    }

    /// Update project tempo in BPM (clamped to `30.0..=300.0`).
    pub fn set_bpm(&mut self, bpm: f32) {
        if bpm.is_finite() {
            self.template.bpm = bpm.clamp(30.0, 300.0);
        }
    }

    /// Current transport playhead offset in samples relative to `start_tc`.
    #[inline]
    pub fn playhead_samples(&self) -> u64 {
        self.playhead_samples
    }

    /// Reset transport playhead, pending MIDI queue, DSP tails, and loudness meters.
    pub fn reset_transport(&mut self) {
        self.playhead_samples = 0;
        self.pending_events.clear();
        self.last_triggered_pitches.clear();
        self.arpeggiator.reset_transport();
        self.sampler.all_notes_off();
        self.conv_reverb.reset();
        self.mastering.reset();
        self.lufs_meter.reset();
        self.smpte_chase.reset(self.origin_sample as f64);
        self.last_chase_correction = None;
    }

    // -----------------------------------------------------------------------
    // MIDI Performance Lane (Arpeggiator -> Humanizer/ScaleLock -> Sampler)
    // -----------------------------------------------------------------------

    /// Mutable access to the session [`Arpeggiator`].
    #[inline]
    pub fn arpeggiator_mut(&mut self) -> &mut Arpeggiator {
        &mut self.arpeggiator
    }

    /// Read-only access to the session [`Arpeggiator`].
    #[inline]
    pub fn arpeggiator(&self) -> &Arpeggiator {
        &self.arpeggiator
    }

    /// Replace the arpeggiator configuration (preserves sample rate / transport).
    pub fn set_arp_config(&mut self, config: ArpConfig) {
        let cfg = config.clamped();
        self.arpeggiator.set_mode(cfg.mode);
        self.arpeggiator.set_rate(cfg.rate);
        self.arpeggiator.set_octave_span(cfg.octave_span);
        self.arpeggiator.set_gate_pct(cfg.gate_pct);
        self.arpeggiator.set_swing_pct(cfg.swing_pct);
        self.arpeggiator.set_ratchet(cfg.ratchet);
        self.arpeggiator.set_latch(cfg.latch);
        self.arpeggiator.set_seed(cfg.seed);
    }

    /// Feed a live MIDI Note-On into the arpeggiator input pool.
    #[inline]
    pub fn arp_note_on(&mut self, pitch: u8, velocity: u8) {
        self.arpeggiator.note_on(pitch, velocity);
    }

    /// Feed a live MIDI Note-Off into the arpeggiator input pool.
    #[inline]
    pub fn arp_note_off(&mut self, pitch: u8) {
        self.arpeggiator.note_off(pitch);
    }

    /// Clear all held/latched arpeggiator notes.
    #[inline]
    pub fn arp_clear(&mut self) {
        self.arpeggiator.clear();
    }

    /// Configure groove template, micro-timing/velocity jitter, and scale-lock quantization.
    pub fn set_humanize_config(&mut self, config: HumanizeConfig) {
        self.humanize_config = config;
    }

    /// Current humanization configuration.
    #[inline]
    pub fn humanize_config(&self) -> &HumanizeConfig {
        &self.humanize_config
    }

    /// Set or clear the musical [`ScaleLock`] quantizer on the MIDI performance lane.
    pub fn set_scale_lock(&mut self, scale_lock: Option<ScaleLock>) {
        self.humanize_config.scale_lock = scale_lock;
    }

    /// Set or clear the cyclic [`GrooveTemplate`] and strength (`0..=100%`).
    pub fn set_groove_template(&mut self, groove: Option<GrooveTemplate>, strength_pct: u8) {
        self.humanize_config.groove = groove;
        self.humanize_config.groove_strength_pct = strength_pct.min(100);
    }

    /// Non-destructively humanize an offline MIDI clip using this session's active
    /// [`GrooveTemplate`], deterministic jitter, and [`ScaleLock`].
    pub fn humanize_midi_clip(&self, notes: &[MidiNote]) -> Vec<MidiNote> {
        humanize_notes(notes, &self.humanize_config)
    }

    /// Mutable access to the polyphonic [`Sampler`].
    #[inline]
    pub fn sampler_mut(&mut self) -> &mut Sampler {
        &mut self.sampler
    }

    /// Read-only access to the polyphonic [`Sampler`].
    #[inline]
    pub fn sampler(&self) -> &Sampler {
        &self.sampler
    }

    /// Register a stereo [`SampleBuffer`] with the session sampler and return its `sample_id`.
    pub fn load_sampler_buffer(&mut self, buffer: Arc<SampleBuffer>) -> usize {
        self.sampler.add_buffer(buffer)
    }

    /// Register a velocity/key-mapped [`SampleZone`] on the session sampler.
    pub fn add_sampler_zone(&mut self, zone: SampleZone) -> usize {
        self.sampler.add_zone(zone)
    }

    /// Slice a drum/percussion loop via transient detection and map slices chromatically
    /// starting at `base_note`. Returns the number of zones created.
    pub fn load_sliced_loop(
        &mut self,
        buffer: Arc<SampleBuffer>,
        config: &TransientConfig,
        base_note: u8,
        choke_group: Option<u8>,
    ) -> usize {
        self.sampler
            .load_sliced_buffer(buffer, config, base_note, choke_group)
    }

    // -----------------------------------------------------------------------
    // Effects & Mastering Lane (ConvReverb Aux -> 4-Stage MasteringChain -> LufsMeter)
    // -----------------------------------------------------------------------

    /// Current parallel [`ConvReverb`] aux send level (`0.0..=1.0`).
    #[inline]
    pub fn reverb_send_level(&self) -> f32 {
        self.reverb_send_level
    }

    /// Update parallel [`ConvReverb`] aux send level (`0.0` = dry bypass, `1.0` = full aux send).
    #[inline]
    pub fn set_reverb_send_level(&mut self, level: f32) {
        self.reverb_send_level = if level.is_finite() {
            level.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Switch the aux [`ConvReverb`] to a preset acoustic space (`100%` wet on the aux return).
    pub fn set_reverb_preset(&mut self, preset: IrPreset) {
        self.conv_reverb = ConvReverb::from_preset(preset, self.sample_rate as f32, 1.0);
    }

    /// Configure the aux [`ConvReverb`] with custom [`IrConfig`] parameters.
    pub fn set_reverb_config(&mut self, config: IrConfig) {
        let mut cfg = config;
        cfg.sample_rate = self.sample_rate as f32;
        self.conv_reverb = ConvReverb::new(cfg, 1.0);
    }

    /// Read-only access to the aux [`ConvReverb`].
    #[inline]
    pub fn conv_reverb(&self) -> &ConvReverb {
        &self.conv_reverb
    }

    /// Switch the 4-stage [`MasteringChain`] to a named [`MasteringPreset`].
    pub fn set_mastering_preset(&mut self, preset: MasteringPreset) {
        self.template.mastering_preset = preset;
        self.template.mastering_config = preset.config();
        self.mastering.set_config(self.template.mastering_config);
    }

    /// Update the 4-stage [`MasteringChain`] configuration in place without reallocating.
    pub fn set_mastering_config(&mut self, config: MasteringConfig) {
        self.template.mastering_config = config;
        self.mastering.set_config(config);
    }

    /// Read-only access to the 4-stage [`MasteringChain`].
    #[inline]
    pub fn mastering_chain(&self) -> &MasteringChain {
        &self.mastering
    }

    /// Mutable access to the 4-stage [`MasteringChain`].
    #[inline]
    pub fn mastering_chain_mut(&mut self) -> &mut MasteringChain {
        &mut self.mastering
    }

    /// Current mastering strip gain-reduction and peak meter snapshot.
    #[inline]
    pub fn mastering_meters(&self) -> MasteringMeters {
        self.mastering.meters()
    }

    /// Current ITU-R BS.1770-4 loudness & 4x true-peak reading.
    #[inline]
    pub fn lufs_reading(&self) -> LufsReading {
        self.lufs_meter.reading()
    }

    // -----------------------------------------------------------------------
    // Real-Time & Offline Audio Rendering
    // -----------------------------------------------------------------------

    #[inline]
    fn samples_per_tick(&self) -> f64 {
        let bpm = (self.template.bpm as f64).clamp(30.0, 300.0);
        let sr = self.sample_rate as f64;
        (60.0 / bpm) * sr / (self.ppqn as f64)
    }

    /// Render one stereo audio block through the entire live studio pipeline:
    /// `Arpeggiator` -> `GrooveTemplate` & `ScaleLock` humanization -> `Sampler`
    /// (+ optional imported Splicy stem bed) -> `ConvReverb` aux send ->
    /// 4-stage `MasteringChain` -> `LufsMeter`.
    pub fn render_block(
        &mut self,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<StudioBlockTelemetry, StudioPipelineError> {
        let len = out_l.len().min(out_r.len());
        if len == 0 {
            return Err(StudioPipelineError::InvalidBlockLength);
        }

        let block_start = self.playhead_samples;
        let block_end = block_start.saturating_add(len as u64);
        let spt = self.samples_per_tick();

        // 1. Advance Arpeggiator and collect raw sample-accurate MIDI events.
        let raw_events = self
            .arpeggiator
            .advance(len, self.template.bpm, self.sample_rate as f32)
            .to_vec();
        let arp_events_emitted = raw_events.len();

        // 2. Apply ScaleLock + GrooveTemplate + bounded deterministic humanization.
        //    Note-Ons are converted to tick-space MidiNotes, humanized via `humanize_notes`,
        //    and mapped back to exact session sample indices.
        if !raw_events.is_empty() {
            let mut note_ons: Vec<MidiNote> = Vec::new();
            for ev in &raw_events {
                if ev.kind == ArpEventKind::NoteOn {
                    let abs_sample = block_start.saturating_add(ev.sample_offset as u64);
                    let tick = ((abs_sample as f64) / spt + 0.5) as u64;
                    note_ons.push(MidiNote::new(tick, 120, ev.pitch, ev.velocity));
                }
            }

            // Derive a per-block deterministic seed so consecutive blocks get fresh
            // yet reproducible jitter when jitter is enabled.
            let humanized = if note_ons.is_empty() {
                Vec::new()
            } else {
                let mut block_cfg = self.humanize_config.clone();
                block_cfg.seed = block_cfg
                    .seed
                    .wrapping_add(block_start.wrapping_mul(0x9E37_79B9_7F4A_7C15));
                humanize_notes(&note_ons, &block_cfg)
            };

            // Walk the raw events in order so each note-off pairs with the note-on before it,
            // and gets the same displacement (`humanize_notes` keeps order and count).
            let mut next_on = 0usize;
            for ev in &raw_events {
                let abs_sample = block_start.saturating_add(ev.sample_offset as u64);
                match ev.kind {
                    ArpEventKind::NoteOn => {
                        let Some(note) = humanized.get(next_on) else { continue };
                        next_on += 1;
                        let target_sample = ((note.start_tick as f64) * spt + 0.5) as u64;
                        // Clamp any negative groove/jitter pull to block_start so no event is dropped.
                        let clamped_sample = target_sample.max(block_start);
                        let shift = clamped_sample as i64 - abs_sample as i64;
                        self.note_shifts
                            .insert(ev.pitch, (note.pitch, clamped_sample, shift));
                        self.pending_events.push(ScheduledSamplerEvent {
                            sample_index: clamped_sample,
                            pitch: note.pitch,
                            velocity: note.velocity,
                            is_note_on: true,
                        });
                    }
                    ArpEventKind::NoteOff => {
                        let (pitch, sample_index) = match self.note_shifts.remove(&ev.pitch) {
                            Some((pitch, on_sample, shift)) => {
                                let moved = (abs_sample as i64).saturating_add(shift).max(0) as u64;
                                (pitch, moved.max(on_sample.saturating_add(1)))
                            }
                            None => (
                                self.humanize_config
                                    .scale_lock
                                    .map_or(ev.pitch, |lock| lock.snap_pitch(ev.pitch)),
                                abs_sample,
                            ),
                        };
                        self.pending_events.push(ScheduledSamplerEvent {
                            sample_index,
                            pitch,
                            velocity: 0,
                            is_note_on: false,
                        });
                    }
                }
            }
        }

        // Partition pending events into due-this-block vs future-blocks.
        let mut due_events: Vec<ScheduledSamplerEvent> = Vec::new();
        let mut i = 0;
        while i < self.pending_events.len() {
            if self.pending_events[i].sample_index < block_end {
                due_events.push(self.pending_events.swap_remove(i));
            } else {
                i += 1;
            }
        }
        due_events.sort_by_key(|ev| (ev.sample_index, ev.is_note_on));

        // 3. Clear output buffers and render Sampler with sample-accurate sub-block dispatch.
        for s in 0..len {
            out_l[s] = 0.0;
            out_r[s] = 0.0;
        }

        let mut cursor = 0usize;
        let mut sampler_notes_triggered = 0usize;
        self.last_triggered_pitches.clear();

        for ev in due_events {
            let offset = (ev.sample_index.saturating_sub(block_start) as usize).min(len);
            if offset > cursor {
                self.sampler
                    .render_block_additive(&mut out_l[cursor..offset], &mut out_r[cursor..offset]);
                cursor = offset;
            }
            if ev.is_note_on {
                let voices = self.sampler.note_on(ev.pitch, ev.velocity);
                if voices > 0 {
                    sampler_notes_triggered += 1;
                    self.last_triggered_pitches.push(ev.pitch);
                }
            } else {
                self.sampler.note_off(ev.pitch);
            }
        }
        if cursor < len {
            self.sampler
                .render_block_additive(&mut out_l[cursor..len], &mut out_r[cursor..len]);
        }

        // 4. Mix in synchronized Splicy stem bed if an SXST session was imported.
        if !self.stem_bed_left.is_empty() {
            let bed_start = block_start as usize;
            if bed_start < self.stem_bed_left.len() {
                let avail = (self.stem_bed_left.len() - bed_start).min(len);
                for s in 0..avail {
                    out_l[s] += self.stem_bed_left[bed_start + s];
                    out_r[s] += self.stem_bed_right[bed_start + s];
                }
            }
        }

        // 5. Parallel ConvReverb aux send (dry + send_level * wet_conv_return).
        if self.reverb_send_level > 0.0 {
            if self.aux_l.len() < len {
                self.aux_l.resize(len, 0.0);
                self.aux_r.resize(len, 0.0);
            }
            let send = self.reverb_send_level;
            for s in 0..len {
                self.aux_l[s] = out_l[s] * send;
                self.aux_r[s] = out_r[s] * send;
            }
            self.conv_reverb
                .process_block(&mut self.aux_l[..len], &mut self.aux_r[..len]);
            for s in 0..len {
                out_l[s] += self.aux_l[s];
                out_r[s] += self.aux_r[s];
            }
        }

        // 6. 4-Stage MasteringChain (Tilt EQ -> Glue Comp -> M/S Imager -> True-Peak Limiter + TPDF Dither).
        self.mastering
            .process_block(&mut out_l[..len], &mut out_r[..len]);

        // 7. ITU-R BS.1770-4 LufsMeter + output peak tracking.
        self.lufs_meter.process_stereo(&out_l[..len], &out_r[..len]);
        let mut output_peak_linear = 0.0f32;
        for s in 0..len {
            output_peak_linear = output_peak_linear.max(out_l[s].abs()).max(out_r[s].abs());
        }

        // 8. Advance transport playhead and compute current SMPTE timecode.
        self.playhead_samples = block_end;
        let smpte_timecode = self.current_timecode()?;

        Ok(StudioBlockTelemetry {
            samples_rendered: len,
            arp_events_emitted,
            sampler_notes_triggered,
            active_sampler_voices: self.sampler.active_voice_count(),
            mastering_meters: self.mastering.meters(),
            lufs: self.lufs_meter.reading(),
            smpte_timecode,
            chase_correction: self.last_chase_correction,
            output_peak_linear,
        })
    }

    /// Render `total_samples` in chunks of `block_size` through the full studio pipeline.
    pub fn render_performance(
        &mut self,
        total_samples: usize,
        block_size: usize,
    ) -> Result<RenderedStudioMix, StudioPipelineError> {
        if total_samples == 0 || block_size == 0 {
            return Err(StudioPipelineError::InvalidBlockLength);
        }

        let mut left = vec![0.0f32; total_samples];
        let mut right = vec![0.0f32; total_samples];
        let mut arp_events_total = 0usize;
        let mut notes_triggered_total = 0usize;
        let mut triggered_pitches = Vec::new();

        let mut pos = 0usize;
        while pos < total_samples {
            let end = (pos + block_size).min(total_samples);
            let tel = self.render_block(&mut left[pos..end], &mut right[pos..end])?;
            arp_events_total += tel.arp_events_emitted;
            notes_triggered_total += tel.sampler_notes_triggered;
            triggered_pitches.extend_from_slice(&self.last_triggered_pitches);
            pos = end;
        }

        let end_timecode = self.current_timecode()?;
        Ok(RenderedStudioMix {
            left,
            right,
            lufs: self.lufs_meter.reading(),
            mastering_meters: self.mastering.meters(),
            arp_events_total,
            notes_triggered_total,
            triggered_pitches,
            end_timecode,
        })
    }

    // -----------------------------------------------------------------------
    // Video-Sync (SMPTE 12M & PLL Chase-Lock)
    // -----------------------------------------------------------------------

    /// Configure the session's SMPTE frame rate and origin start timecode.
    pub fn configure_smpte(
        &mut self,
        frame_rate: FrameRate,
        start_tc: SmpteTimecode,
    ) -> Result<(), StudioPipelineError> {
        let origin = start_tc.to_audio_sample(self.sample_rate)?;
        self.frame_rate = frame_rate;
        self.start_tc = start_tc;
        self.origin_sample = origin;
        self.smpte_chase = SmpteChaseLock::new(self.sample_rate, frame_rate);
        self.smpte_chase
            .reset((origin.saturating_add(self.playhead_samples)) as f64);
        self.last_chase_correction = None;
        Ok(())
    }

    /// Configure [`SmpteChaseLock`] with custom PLL tuning parameters.
    pub fn configure_smpte_chase_pll(&mut self, config: ChaseLockConfig) {
        self.smpte_chase = SmpteChaseLock::with_config(self.sample_rate, self.frame_rate, config);
        self.smpte_chase
            .reset((self.origin_sample.saturating_add(self.playhead_samples)) as f64);
        self.last_chase_correction = None;
    }

    /// Update the SMPTE chase-sync PLL with an external video master position in samples.
    pub fn chase_to_sample(
        &mut self,
        master_sample: f64,
        block_samples: usize,
    ) -> ChaseCorrection {
        let corr = self.smpte_chase.update(master_sample, block_samples);
        let local = self.smpte_chase.local_sample();
        let abs_u64 = if local > 0.0 { local as u64 } else { 0 };
        self.playhead_samples = abs_u64.saturating_sub(self.origin_sample);
        self.last_chase_correction = Some(corr);
        corr
    }

    /// Update the SMPTE chase-sync PLL with an external [`SmpteTimecode`].
    pub fn chase_to_timecode(
        &mut self,
        master_tc: SmpteTimecode,
        block_samples: usize,
    ) -> Result<ChaseCorrection, StudioPipelineError> {
        let corr = self.smpte_chase.update_timecode(master_tc, block_samples)?;
        let local = self.smpte_chase.local_sample();
        let abs_u64 = if local > 0.0 { local as u64 } else { 0 };
        self.playhead_samples = abs_u64.saturating_sub(self.origin_sample);
        self.last_chase_correction = Some(corr);
        Ok(corr)
    }

    /// Current SMPTE chase-lock acquisition state (`Freewheeling`, `Acquiring`, `Locked`).
    #[inline]
    pub fn chase_state(&self) -> ChaseLockState {
        self.smpte_chase.state()
    }

    /// Current SMPTE timecode corresponding to `origin_sample + playhead_samples`.
    pub fn current_timecode(&self) -> Result<SmpteTimecode, StudioPipelineError> {
        let abs = self.origin_sample.saturating_add(self.playhead_samples);
        Ok(SmpteTimecode::from_audio_sample(
            abs,
            self.sample_rate,
            self.frame_rate,
        )?)
    }

    /// Session origin [`SmpteTimecode`].
    #[inline]
    pub fn start_timecode(&self) -> SmpteTimecode {
        self.start_tc
    }

    /// Active SMPTE [`FrameRate`].
    #[inline]
    pub fn frame_rate(&self) -> FrameRate {
        self.frame_rate
    }

    /// Add a [`TimelineMarker`] preserved across `SXST` exports.
    pub fn add_marker(&mut self, marker: TimelineMarker) {
        self.markers.push(marker);
    }

    /// Timeline markers currently attached to this session.
    #[inline]
    pub fn markers(&self) -> &[TimelineMarker] {
        &self.markers
    }

    // -----------------------------------------------------------------------
    // Splicy `SXST` v1 Stem Round-Trip
    // -----------------------------------------------------------------------

    /// Import an `SXST` v1 stem package exported by Splicy.
    ///
    /// Synchronizes sample rate, SMPTE frame rate, start timecode, loudness standard,
    /// timeline markers, and pre-renders the unmuted stem bed so it plays in sync with
    /// Moan's live performance lane.
    pub fn import_splicy_stems(
        &mut self,
        sxst_bytes: &[u8],
    ) -> Result<&MoanStemSession, StudioPipelineError> {
        let imported = MoanStemSession::import_sxst(sxst_bytes)?;
        let (bed_l, bed_r) = imported.render_stereo_mix()?;

        if imported.sample_rate != self.sample_rate {
            self.sample_rate = imported.sample_rate;
            let sr_f32 = self.sample_rate as f32;
            let ir_cfg = self.conv_reverb.config();
            let mut next_ir = ir_cfg;
            next_ir.sample_rate = sr_f32;
            self.conv_reverb = ConvReverb::new(next_ir, 1.0);
            // Keep the loaded samples and zones; only the output rate changes.
            self.sampler.set_sample_rate(sr_f32);
            self.mastering = MasteringChain::new(sr_f32, self.template.mastering_config);
            self.lufs_meter = LufsMeter::new(sr_f32);
        }

        self.template.loudness_target = imported.target_standard;
        self.markers = imported.markers.clone();
        self.configure_smpte(imported.frame_rate, imported.start_tc)?;
        self.stem_bed_left = bed_l;
        self.stem_bed_right = bed_r;
        self.playhead_samples = 0;
        self.splicy_session = Some(imported);

        Ok(self.splicy_session.as_ref().unwrap())
    }

    /// Read-only access to the imported Splicy [`MoanStemSession`], if any.
    #[inline]
    pub fn splicy_session(&self) -> Option<&MoanStemSession> {
        self.splicy_session.as_ref()
    }

    /// Export a mastered stereo buffer as an `SXST` v1 loudness-normalized package
    /// (e.g., [`LoudnessStandard::YouTubeNeg14`] `-14 LUFS` or
    /// [`LoudnessStandard::BroadcastNeg23`] `-23 LUFS`) ready for Splicy re-ingest.
    ///
    /// Preserves session name, sample rate, SMPTE frame rate, start timecode, and all
    /// timeline markers verbatim.
    pub fn export_mastered_stems(
        &self,
        master_left: Vec<f32>,
        master_right: Vec<f32>,
        target_override: Option<LoudnessStandard>,
    ) -> Result<MasteredSxstExport, StudioPipelineError> {
        if master_left.len() != master_right.len() {
            return Err(StudioPipelineError::StemExchange(
                StemExchangeError::ChannelLengthMismatch,
            ));
        }

        let target = target_override.unwrap_or(self.template.loudness_target);
        let session_name: String = self
            .splicy_session
            .as_ref()
            .map(|s| s.session_name.clone())
            .unwrap_or_else(|| self.template.title.clone());

        let mut out_session =
            MoanStemSession::new(session_name.clone(), self.sample_rate, self.start_tc, target);
        out_session.true_peak_ceiling_dbtp = target.default_ceiling_dbtp();

        for m in &self.markers {
            out_session.add_marker(m.clone());
        }

        out_session.add_stem(StemTrack::new(
            0,
            session_name.to_string(),
            StemRole::Master,
            self.start_tc,
            master_left,
            master_right,
        ));

        Ok(out_session.export_mastered_sxst()?)
    }
}

// ---------------------------------------------------------------------------
// Comprehensive End-to-End Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arpeggiator::{ArpMode, ArpRate};
    use crate::midi_humanize::{GrooveStep, JitterDistribution, MusicalScale};
    use crate::spectral_fft::sin_f64;
    use crate::stem_exchange::{SXST_FLAG_LOUDNESS_NORMALIZED, SXST_FLAG_MASTERED};
    use core::f64::consts::TAU as TAU_F64;

    /// Synthesize a clean stereo plucked tone sample buffer for Sampler testing.
    fn make_pluck_sample(sample_rate: f32, freq_hz: f64, frames: usize, amp: f32) -> Arc<SampleBuffer> {
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = (i as f64) / (sample_rate as f64);
            let env = (1.0 - (i as f64) / (frames as f64)).max(0.0);
            let s_l = (sin_f64(TAU_F64 * freq_hz * t) * env) as f32 * amp;
            // Slight stereo harmonic shimmer on right channel
            let s_r = (sin_f64(TAU_F64 * (freq_hz * 1.002) * t) * env) as f32 * amp;
            left.push(s_l);
            right.push(s_r);
        }
        Arc::new(SampleBuffer::from_stereo(left, right, sample_rate))
    }

    /// Synthesize a steady stereo sine wave stem for LUFS calibration tests.
    fn make_sine_stem(
        sample_rate: u32,
        freq_hz: f64,
        frames: usize,
        amp: f32,
    ) -> (Vec<f32>, Vec<f32>) {
        let mut l = Vec::with_capacity(frames);
        let mut r = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = (i as f64) / (sample_rate as f64);
            let s = (sin_f64(TAU_F64 * freq_hz * t) as f32) * amp;
            l.push(s);
            r.push(s);
        }
        (l, r)
    }

    #[test]
    fn template_bootstrap_configures_all_five_studio_templates() {
        for &kind in &TemplateKind::ALL {
            let session = MoanStudioSession::from_kind(kind, DEFAULT_STUDIO_SAMPLE_RATE)
                .expect("built-in template must bootstrap cleanly");

            assert_eq!(session.sample_rate(), DEFAULT_STUDIO_SAMPLE_RATE);
            assert_eq!(session.template().kind, kind);
            assert_eq!(session.playhead_samples(), 0);
            assert_eq!(session.chase_state(), ChaseLockState::Freewheeling);
            assert!(session.template().validate().is_ok());

            match kind {
                TemplateKind::Electronic => {
                    assert_eq!(session.bpm(), 128.0);
                    assert_eq!(session.template().loudness_target, LoudnessStandard::YouTubeNeg14);
                    assert_eq!(session.conv_reverb().config().preset, IrPreset::StudioPlate);
                    assert!(session.reverb_send_level() > 0.0);
                }
                TemplateKind::RockBand => {
                    assert_eq!(session.bpm(), 116.0);
                    assert_eq!(session.template().loudness_target, LoudnessStandard::YouTubeNeg14);
                    assert_eq!(session.conv_reverb().config().preset, IrPreset::SmallRoom);
                }
                TemplateKind::PodcastInterview => {
                    assert_eq!(session.bpm(), 100.0);
                    assert_eq!(session.template().loudness_target, LoudnessStandard::AppleNeg16);
                    assert_eq!(session.frame_rate(), FrameRate::Fps2997Drop);
                }
                TemplateKind::FilmScore => {
                    assert_eq!(session.bpm(), 84.0);
                    assert_eq!(session.template().loudness_target, LoudnessStandard::BroadcastNeg23);
                    assert_eq!(session.conv_reverb().config().preset, IrPreset::ConcertHall);
                    assert_eq!(session.frame_rate(), FrameRate::Fps24);
                }
                TemplateKind::MasteringSuite => {
                    assert_eq!(session.bpm(), 120.0);
                    assert_eq!(session.reverb_send_level(), 0.0);
                }
            }
        }
    }

    #[test]
    fn groove_delay_moves_note_off_with_its_note_on() {
        let sr = DEFAULT_STUDIO_SAMPLE_RATE;
        let mut session = MoanStudioSession::from_kind(TemplateKind::Electronic, sr).unwrap();
        session.set_arp_config(ArpConfig {
            mode: ArpMode::Up,
            rate: ArpRate::Sixteenth,
            octave_span: 4,
            gate_pct: 50,
            swing_pct: 50,
            ratchet: 1,
            latch: true,
            seed: 1,
        });
        // Every 16th is laid back by 80% of a step: later than the note's own gate (50%).
        let step = DEFAULT_PPQN / 4;
        session.set_humanize_config(HumanizeConfig {
            groove: Some(GrooveTemplate {
                name: "late".to_string(),
                grid_ticks: step,
                steps: vec![GrooveStep { timing_offset_ticks: (step * 4 / 5) as i64, velocity_scale: 1.0 }],
            }),
            groove_strength_pct: 100,
            timing_jitter_ticks: 0,
            velocity_jitter: 0,
            distribution: JitterDistribution::BoxMuller,
            seed: 7,
            scale_lock: None,
        });
        // A long sample, so a voice whose note-off is lost keeps sounding.
        let long = make_pluck_sample(sr as f32, 220.0, sr as usize * 4, 0.5);
        let id = session.load_sampler_buffer(long);
        session.add_sampler_zone(SampleZone::new(id, 60, sr as usize * 4).with_key_range(0, 127));
        session.arp_note_on(60, 100);

        let mix = session.render_performance(sr as usize, 256).unwrap();
        assert!(mix.notes_triggered_total >= 6, "got {} notes", mix.notes_triggered_total);
        assert!(
            session.sampler().active_voice_count() <= 2,
            "{} voices still sounding: note-offs were lost",
            session.sampler().active_voice_count()
        );
    }

    #[test]
    fn end_to_end_arp_humanize_sampler_reverb_mastering_enforces_brickwall_ceiling() {
        let sr = DEFAULT_STUDIO_SAMPLE_RATE;
        let mut session = MoanStudioSession::from_kind(TemplateKind::Electronic, sr).unwrap();

        // Configure Arpeggiator: 16th notes, Up mode, 2 octaves, latched.
        session.set_arp_config(ArpConfig {
            mode: ArpMode::Up,
            rate: ArpRate::Sixteenth,
            octave_span: 2,
            gate_pct: 75,
            swing_pct: 50,
            ratchet: 1,
            latch: true,
            seed: 42,
        });

        // Configure Humanizer: C Major ScaleLock + MPC 16th-note swing + bounded jitter.
        let c_major = ScaleLock::new(60, MusicalScale::Major);
        session.set_humanize_config(HumanizeConfig {
            groove: Some(GrooveTemplate::mpc_16th_swing(120, 64)),
            groove_strength_pct: 80,
            timing_jitter_ticks: 6,
            velocity_jitter: 8,
            distribution: JitterDistribution::BoxMuller,
            seed: 0xDEAD_BEEF_0021,
            scale_lock: Some(c_major),
        });

        // Load a hot stereo pluck sample into the Sampler so we actively drive Glue Comp + Limiter.
        let pluck = make_pluck_sample(sr as f32, 440.0, 8_192, 1.4);
        let sample_id = session.load_sampler_buffer(pluck);
        let zone = SampleZone::new(sample_id, 69, 8_192).with_key_range(0, 127);
        session.add_sampler_zone(zone);
        session.sampler_mut().set_master_gain(1.35);

        // Hold an out-of-scale chord (C#4=61, F#4=66, Bb4=70) -> ScaleLock must snap all to C Major!
        session.arp_note_on(61, 110);
        session.arp_note_on(66, 105);
        session.arp_note_on(70, 115);

        // Render 1.0 second (48,000 samples) in 256-sample real-time blocks.
        let mix = session.render_performance(sr as usize, 256).unwrap();

        assert_eq!(mix.left.len(), sr as usize);
        assert_eq!(mix.right.len(), sr as usize);
        assert!(mix.arp_events_total >= 8, "expected multiple arp events, got {}", mix.arp_events_total);
        assert!(
            mix.notes_triggered_total >= 6,
            "expected humanized sampler triggers, got {}",
            mix.notes_triggered_total
        );

        // Verify every triggered pitch was snapped cleanly into C Major.
        assert!(!mix.triggered_pitches.is_empty());
        for &pitch in &mix.triggered_pitches {
            assert!(
                c_major.contains(pitch),
                "triggered pitch {pitch} escaped C Major ScaleLock"
            );
        }

        // Verify strictly finite output, non-trivial audio energy, and strict brickwall ceiling.
        let ceiling_lin = session.mastering_chain().limiter.ceiling_linear();
        let mut max_abs = 0.0f32;
        let mut energy = 0.0f64;
        for (&l, &r) in mix.left.iter().zip(mix.right.iter()) {
            assert!(l.is_finite() && r.is_finite(), "non-finite sample in studio output");
            assert!(
                l.abs() <= ceiling_lin + 1e-6 && r.abs() <= ceiling_lin + 1e-6,
                "brickwall ceiling violated: |L|={}, |R|={}, ceiling={}",
                l.abs(),
                r.abs(),
                ceiling_lin
            );
            max_abs = max_abs.max(l.abs()).max(r.abs());
            energy += (l as f64) * (l as f64) + (r as f64) * (r as f64);
        }
        assert!(energy > 10.0, "expected substantial rendered audio energy, got {energy}");
        assert!(max_abs > 0.1, "expected audible peak level, got {max_abs}");
        assert!(
            mix.lufs.integrated_lufs > -60.0 && mix.lufs.integrated_lufs.is_finite(),
            "expected valid integrated LUFS reading, got {}",
            mix.lufs.integrated_lufs
        );
        assert!(
            mix.mastering_meters.compressor_peak_gr_db > 0.0,
            "expected glue compressor engagement on hot signal"
        );
        assert_eq!(
            mix.end_timecode,
            SmpteTimecode::new(0, 0, 1, 0, FrameRate::Fps30).unwrap()
        );
    }

    #[test]
    fn smpte_chase_lock_converges_and_jam_syncs_in_studio_session() {
        let sr = DEFAULT_STUDIO_SAMPLE_RATE;
        let mut session = MoanStudioSession::from_kind(TemplateKind::FilmScore, sr).unwrap();
        let origin_tc = SmpteTimecode::new(1, 0, 0, 0, FrameRate::Fps2997Drop).unwrap();
        session.configure_smpte(FrameRate::Fps2997Drop, origin_tc).unwrap();

        let origin_sample = origin_tc.to_audio_sample(sr).unwrap() as f64;
        let block = 256usize;
        let master_drift = 1.0002f64; // +200 ppm external video master drift
        let mut master_pos = origin_sample + 96.0; // 96-sample initial phase offset

        let mut last = ChaseCorrection {
            playback_rate: 1.0,
            phase_error_samples: 0.0,
            estimated_drift_ppm: 0.0,
            jam_synced: false,
            state: ChaseLockState::Freewheeling,
        };

        for _ in 0..750 {
            last = session.chase_to_sample(master_pos, block);
            master_pos += (block as f64) * master_drift;
        }

        assert_eq!(session.chase_state(), ChaseLockState::Locked);
        assert_eq!(last.state, ChaseLockState::Locked);
        assert!(
            last.phase_error_samples.abs() < 0.5,
            "expected converged phase error, got {}",
            last.phase_error_samples
        );
        assert!(
            (last.estimated_drift_ppm - 200.0).abs() < 8.0,
            "expected ~200 ppm drift tracking, got {}",
            last.estimated_drift_ppm
        );

        // Large video transport locate (jump forward to 01:05:00;02) must trigger hard jam-sync.
        let seek_tc = SmpteTimecode::new(1, 5, 0, 2, FrameRate::Fps2997Drop).unwrap();
        let jam = session.chase_to_timecode(seek_tc, block).unwrap();
        assert!(jam.jam_synced, "expected hard jam-sync on 5-minute locate");
        assert_eq!(session.current_timecode().unwrap(), seek_tc);
    }

    #[test]
    fn sxst_import_at_another_rate_retunes_sampler_and_keeps_its_zones() {
        let mut session =
            MoanStudioSession::from_kind(TemplateKind::Electronic, DEFAULT_STUDIO_SAMPLE_RATE).unwrap();
        let pluck = make_pluck_sample(DEFAULT_STUDIO_SAMPLE_RATE as f32, 440.0, 4_096, 0.5);
        let id = session.load_sampler_buffer(pluck);
        session.add_sampler_zone(SampleZone::new(id, 69, 4_096).with_key_range(0, 127));

        let sr = 44_100;
        let tc = SmpteTimecode::new(0, 0, 0, 0, FrameRate::Fps25).unwrap();
        let mut incoming = MoanStemSession::new("44.1k", sr, tc, LoudnessStandard::YouTubeNeg14);
        let (l, r) = make_sine_stem(sr, 440.0, sr as usize / 2, 0.1);
        incoming.add_stem(StemTrack::new(1, "Bed", StemRole::Music, tc, l, r));
        session.import_splicy_stems(&incoming.encode_sxst().unwrap()).unwrap();

        assert_eq!(session.sample_rate(), sr);
        assert_eq!(session.sampler().sample_rate(), sr as f32);
        assert_eq!(session.sampler().zones().len(), 1);
    }

    #[test]
    fn splicy_sxst_v1_round_trip_youtube_neg14_and_broadcast_neg23() {
        let sr = DEFAULT_STUDIO_SAMPLE_RATE;
        let start_tc = SmpteTimecode::new(0, 1, 0, 2, FrameRate::Fps2997Drop).unwrap();

        // 1. Construct an incoming multi-stem Splicy SXST v1 session (1.2 seconds of audio).
        let frames = (sr as usize * 6) / 5; // 57,600 samples = 1.2s (enough for BS.1770 400ms gating)
        let (dlg_l, dlg_r) = make_sine_stem(sr, 1_000.0, frames, 0.06);
        let (mus_l, mus_r) = make_sine_stem(sr, 440.0, frames, 0.05);

        let mut incoming = MoanStemSession::new(
            "Episode 42 Cut",
            sr,
            start_tc,
            LoudnessStandard::YouTubeNeg14,
        );
        incoming.add_stem(StemTrack::new(
            1,
            "Dialogue",
            StemRole::Dialogue,
            start_tc,
            dlg_l,
            dlg_r,
        ));
        incoming.add_stem(StemTrack::new(
            2,
            "Score Bed",
            StemRole::Music,
            start_tc,
            mus_l,
            mus_r,
        ));
        let marker_tc = SmpteTimecode::new(0, 1, 0, 17, FrameRate::Fps2997Drop).unwrap();
        incoming.add_marker(TimelineMarker {
            id: 10,
            name: "Act I Sting".to_string(),
            timecode: marker_tc,
            sample_offset: 24_000,
            color_hex: 0x2d7aff,
        });
        let incoming_bytes = incoming.encode_sxst().unwrap();

        // 2. Import into MoanStudioSession, add a subtle reverb send, and render full pipeline.
        let mut session = MoanStudioSession::from_kind(TemplateKind::FilmScore, sr).unwrap();
        session.set_reverb_send_level(0.15);
        let imported_ref = session.import_splicy_stems(&incoming_bytes).unwrap();
        assert_eq!(imported_ref.stems.len(), 2);
        assert_eq!(imported_ref.markers.len(), 1);
        assert_eq!(session.frame_rate(), FrameRate::Fps2997Drop);
        assert_eq!(session.start_timecode(), start_tc);

        let rendered = session.render_performance(frames, 512).unwrap();
        assert_eq!(rendered.left.len(), frames);

        // 3. Export mastered SXST v1 for YouTube (-14 LUFS) and verify round-trip decode.
        let yt_export = session
            .export_mastered_stems(
                rendered.left.clone(),
                rendered.right.clone(),
                Some(LoudnessStandard::YouTubeNeg14),
            )
            .unwrap();
        assert!(
            (yt_export.post_reading.integrated_lufs - (-14.0)).abs() < 0.75,
            "YouTube -14 LUFS export off target: {}",
            yt_export.post_reading.integrated_lufs
        );
        assert!(
            yt_export.post_reading.true_peak_dbtp <= -1.0 + 0.05,
            "YouTube true-peak exceeded -1.0 dBTP: {}",
            yt_export.post_reading.true_peak_dbtp
        );

        let decoded_yt = MoanStemSession::import_sxst(&yt_export.sxst_bytes).unwrap();
        assert_eq!(decoded_yt.session_name, "Episode 42 Cut");
        assert_eq!(decoded_yt.sample_rate, sr);
        assert_eq!(decoded_yt.frame_rate, FrameRate::Fps2997Drop);
        assert_eq!(decoded_yt.start_tc, start_tc);
        assert_eq!(decoded_yt.markers.len(), 1);
        assert_eq!(decoded_yt.markers[0].name, "Act I Sting");
        assert_eq!(decoded_yt.markers[0].timecode, marker_tc);
        assert_eq!(
            decoded_yt.flags & (SXST_FLAG_MASTERED | SXST_FLAG_LOUDNESS_NORMALIZED),
            SXST_FLAG_MASTERED | SXST_FLAG_LOUDNESS_NORMALIZED
        );

        // 4. Export mastered SXST v1 for Broadcast (-23 LUFS) and verify EBU R128 compliance.
        let bcast_export = session
            .export_mastered_stems(
                rendered.left,
                rendered.right,
                Some(LoudnessStandard::BroadcastNeg23),
            )
            .unwrap();
        assert!(
            (bcast_export.post_reading.integrated_lufs - (-23.0)).abs() < 0.75,
            "Broadcast -23 LUFS export off target: {}",
            bcast_export.post_reading.integrated_lufs
        );
        assert!(
            bcast_export.post_reading.true_peak_dbtp <= -1.0 + 0.05,
            "Broadcast true-peak exceeded -1.0 dBTP: {}",
            bcast_export.post_reading.true_peak_dbtp
        );
        let decoded_bcast = MoanStemSession::import_sxst(&bcast_export.sxst_bytes).unwrap();
        assert_eq!(decoded_bcast.target_standard, LoudnessStandard::BroadcastNeg23);
        assert_eq!(decoded_bcast.start_tc, start_tc);
    }

    #[test]
    fn studio_session_humanize_midi_clip_and_reset_transport() {
        let mut session =
            MoanStudioSession::from_kind(TemplateKind::RockBand, DEFAULT_STUDIO_SAMPLE_RATE)
                .unwrap();
        session.set_scale_lock(Some(ScaleLock::new(69, MusicalScale::Blues))); // A Blues
        session.set_groove_template(Some(GrooveTemplate::laid_back(120)), 100);

        let clip = vec![
            MidiNote::new(0, 100, 69, 100),   // A
            MidiNote::new(120, 100, 70, 100), // Bb -> snaps to A (69)
            MidiNote::new(480, 100, 71, 100), // B -> snaps to C (72)
        ];
        let hum1 = session.humanize_midi_clip(&clip);
        let hum2 = session.humanize_midi_clip(&clip);
        assert_eq!(hum1, hum2);
        assert_eq!(hum1[0].pitch, 69);
        assert_eq!(hum1[1].pitch, 69);
        assert_eq!(hum1[2].pitch, 72);
        assert!(hum1[1].start_tick > 120, "laid-back groove should delay odd step");

        // Render a short block then verify reset_transport restores playhead and meters cleanly.
        let mut l = vec![0.0f32; 256];
        let mut r = vec![0.0f32; 256];
        let tel = session.render_block(&mut l, &mut r).unwrap();
        assert_eq!(tel.samples_rendered, 256);
        assert_eq!(session.playhead_samples(), 256);

        session.reset_transport();
        assert_eq!(session.playhead_samples(), 0);
        assert_eq!(session.chase_state(), ChaseLockState::Freewheeling);
    }
}
