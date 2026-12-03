// SPDX-License-Identifier: GPL-3.0-only
//! Bluetooth 5.3 LE Audio CIS (Unicast) & BIS (Auracast Broadcast) Isochronous
//! stream state machine (`#![no_std]`, zero-heap).
//!
//! Implements:
//! - Standard BAP v1.0.1 LC3 presets (`Q8_1`, `Q16_2`, `Q24_2`, `Q32_2`, `Q48_2`,
//!   `Q48_4`, `Q48_6`) with 7.5 ms and 10 ms frame durations, octets-per-codec-frame,
//!   SDU interval, presentation delay, and bitrate / SDU size calculations.
//! - Unicast CIS (Connected Isochronous Stream) ASCS lifecycle state machine
//!   (`Idle -> CodecConfigured -> QosConfigured -> Enabling -> Streaming -> Disabling -> Releasing`).
//! - Broadcast BIS (Broadcast Isochronous Stream / Auracast) receiver sync state machine
//!   (`Idle -> Scanning -> PaSynced -> BigInfoReceived -> Syncing -> Streaming / SyncLost`)
//!   with 128-bit Broadcast Code enforcement for encrypted BIGs.
//!
//! Pure, dependency-free `#![no_std]` logic so host tests run directly via:
//! `rustc --edition=2021 --test servers/cufflinks/src/le_audio_lc3.rs`

#![cfg_attr(not(test), allow(dead_code))]

/// Maximum concurrent unicast CIS streams (e.g., L+R earbuds + bidirectional mic).
pub const MAX_CIS_STREAMS: usize = 4;

/// Maximum concurrent Auracast BIS sync contexts.
pub const MAX_BIS_STREAMS: usize = 2;

/// Minimum allowed LE Audio presentation delay in microseconds (10 ms).
pub const MIN_PRESENTATION_DELAY_US: u32 = 10_000;

/// Default BAP presentation delay in microseconds (40 ms).
pub const DEFAULT_PRESENTATION_DELAY_US: u32 = 40_000;

/// Maximum allowed LE Audio presentation delay in microseconds (60 ms).
pub const MAX_PRESENTATION_DELAY_US: u32 = 60_000;

/// 128-bit Auracast Broadcast Code length in bytes.
pub const BROADCAST_CODE_LEN: usize = 16;

/// LC3 frame interval (7.5 ms or 10 ms per Bluetooth Core 5.3 / BAP).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameDuration {
    /// 7.5 ms (7,500 us) low-latency frame interval.
    Ms7_5,
    /// 10 ms (10,000 us) standard frame interval.
    Ms10,
}

impl FrameDuration {
    /// Frame interval in microseconds.
    pub const fn as_us(self) -> u32 {
        match self {
            FrameDuration::Ms7_5 => 7_500,
            FrameDuration::Ms10 => 10_000,
        }
    }

    /// BAP LTV frame duration code (`0x00` = 7.5 ms, `0x01` = 10 ms).
    pub const fn ltv_code(self) -> u8 {
        match self {
            FrameDuration::Ms7_5 => 0x00,
            FrameDuration::Ms10 => 0x01,
        }
    }
}

/// ISO framing mode for HCI LE Set CIG Parameters / Create BIG.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IsoFraming {
    /// Unframed PDUs (preferred for aligned 7.5 ms / 10 ms LC3 intervals).
    Unframed,
    /// Framed PDUs (allows non-integer ISO/SDU ratios).
    Framed,
}

/// Standard Bluetooth SIG BAP LC3 mandatory/recommended presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lc3Preset {
    /// 8 kHz, 7.5 ms, 26 octets/frame (~27.7 kbps) — narrowband voice.
    Q8_1,
    /// 16 kHz, 10 ms, 40 octets/frame (32 kbps) — wideband voice.
    Q16_2,
    /// 24 kHz, 10 ms, 60 octets/frame (48 kbps) — super-wideband voice.
    Q24_2,
    /// 32 kHz, 10 ms, 80 octets/frame (64 kbps) — fullband voice / low-bitrate media.
    Q32_2,
    /// 48 kHz, 10 ms, 100 octets/frame (80 kbps) — standard LE Audio media.
    Q48_2,
    /// 48 kHz, 10 ms, 120 octets/frame (96 kbps) — high-quality LE Audio media.
    Q48_4,
    /// 48 kHz, 10 ms, 155 octets/frame (124 kbps) — ultra-high-quality LE Audio media.
    Q48_6,
}

impl Lc3Preset {
    /// Sampling frequency in Hz.
    pub const fn sample_rate_hz(self) -> u32 {
        match self {
            Lc3Preset::Q8_1 => 8_000,
            Lc3Preset::Q16_2 => 16_000,
            Lc3Preset::Q24_2 => 24_000,
            Lc3Preset::Q32_2 => 32_000,
            Lc3Preset::Q48_2 | Lc3Preset::Q48_4 | Lc3Preset::Q48_6 => 48_000,
        }
    }

    /// Default LC3 frame duration for this preset.
    pub const fn default_frame_duration(self) -> FrameDuration {
        match self {
            Lc3Preset::Q8_1 => FrameDuration::Ms7_5,
            Lc3Preset::Q16_2
            | Lc3Preset::Q24_2
            | Lc3Preset::Q32_2
            | Lc3Preset::Q48_2
            | Lc3Preset::Q48_4
            | Lc3Preset::Q48_6 => FrameDuration::Ms10,
        }
    }

    /// Default octets per single-channel LC3 codec frame.
    pub const fn octets_per_codec_frame(self) -> u16 {
        match self {
            Lc3Preset::Q8_1 => 26,
            Lc3Preset::Q16_2 => 40,
            Lc3Preset::Q24_2 => 60,
            Lc3Preset::Q32_2 => 80,
            Lc3Preset::Q48_2 => 100,
            Lc3Preset::Q48_4 => 120,
            Lc3Preset::Q48_6 => 155,
        }
    }

    /// Default BAP retransmission number (RTN).
    pub const fn default_rtn(self) -> u8 {
        match self {
            Lc3Preset::Q8_1 | Lc3Preset::Q16_2 | Lc3Preset::Q24_2 | Lc3Preset::Q32_2 => 2,
            Lc3Preset::Q48_2 | Lc3Preset::Q48_4 | Lc3Preset::Q48_6 => 5,
        }
    }

    /// Default maximum transport latency in milliseconds.
    pub const fn default_max_transport_latency_ms(self) -> u16 {
        match self {
            Lc3Preset::Q8_1 => 8,
            Lc3Preset::Q16_2 | Lc3Preset::Q24_2 | Lc3Preset::Q32_2 => 10,
            Lc3Preset::Q48_2 | Lc3Preset::Q48_4 | Lc3Preset::Q48_6 => 20,
        }
    }

    /// PCM samples encoded per single-channel LC3 frame.
    pub const fn samples_per_frame(self) -> u16 {
        let us = self.default_frame_duration().as_us() as u64;
        ((self.sample_rate_hz() as u64 * us) / 1_000_000) as u16
    }

    /// Single-channel LC3 codec bitrate in bits per second.
    pub const fn bitrate_bps(self) -> u32 {
        let bits = self.octets_per_codec_frame() as u64 * 8;
        let us = self.default_frame_duration().as_us() as u64;
        ((bits * 1_000_000) / us) as u32
    }

    /// Build a standard [`IsoStreamConfig`] from this preset.
    pub const fn into_config(self, channels: u8) -> IsoStreamConfig {
        let dur = self.default_frame_duration();
        IsoStreamConfig {
            preset: self,
            frame_duration: dur,
            sample_rate_hz: self.sample_rate_hz(),
            octets_per_codec_frame: self.octets_per_codec_frame(),
            codec_frames_per_sdu: 1,
            channels: if channels == 0 { 1 } else { channels },
            sdu_interval_us: dur.as_us(),
            presentation_delay_us: DEFAULT_PRESENTATION_DELAY_US,
            retransmission_number: self.default_rtn(),
            max_transport_latency_ms: self.default_max_transport_latency_ms(),
            framing: IsoFraming::Unframed,
        }
    }
}

/// Negotiated Isochronous stream codec + QoS configuration (shared by CIS and BIS).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsoStreamConfig {
    pub preset: Lc3Preset,
    pub frame_duration: FrameDuration,
    pub sample_rate_hz: u32,
    pub octets_per_codec_frame: u16,
    pub codec_frames_per_sdu: u8,
    pub channels: u8,
    pub sdu_interval_us: u32,
    pub presentation_delay_us: u32,
    pub retransmission_number: u8,
    pub max_transport_latency_ms: u16,
    pub framing: IsoFraming,
}

impl IsoStreamConfig {
    /// Create a default configuration for `preset` and `channels` (1 = mono, 2 = stereo).
    pub const fn from_preset(preset: Lc3Preset, channels: u8) -> Self {
        preset.into_config(channels)
    }

    /// Override frame duration (7.5 ms or 10 ms), scaling SDU interval and octets proportionally.
    pub const fn with_frame_duration(mut self, duration: FrameDuration) -> Self {
        let old_us = self.frame_duration.as_us() as u64;
        let new_us = duration.as_us() as u64;
        if old_us != new_us {
            let scaled = ((self.octets_per_codec_frame as u64 * new_us) + (old_us / 2)) / old_us;
            self.octets_per_codec_frame = if scaled == 0 { 1 } else { scaled as u16 };
            self.frame_duration = duration;
            self.sdu_interval_us = duration.as_us() * (self.codec_frames_per_sdu as u32);
        }
        self
    }

    /// Override presentation delay in microseconds.
    pub const fn with_presentation_delay_us(mut self, delay_us: u32) -> Self {
        self.presentation_delay_us = delay_us;
        self
    }

    /// Override codec frames per SDU (updating SDU interval accordingly).
    pub const fn with_frames_per_sdu(mut self, frames_per_sdu: u8) -> Self {
        let f = if frames_per_sdu == 0 { 1 } else { frames_per_sdu };
        self.codec_frames_per_sdu = f;
        self.sdu_interval_us = self.frame_duration.as_us() * (f as u32);
        self
    }

    /// PCM samples per single-channel LC3 frame.
    pub const fn samples_per_frame(&self) -> u16 {
        ((self.sample_rate_hz as u64 * self.frame_duration.as_us() as u64) / 1_000_000) as u16
    }

    /// Maximum SDU payload size in octets across all channels and frames per SDU.
    pub const fn max_sdu_size(&self) -> u16 {
        self.octets_per_codec_frame
            .saturating_mul(self.codec_frames_per_sdu as u16)
            .saturating_mul(self.channels as u16)
    }

    /// Total stream bitrate in bits per second across all channels.
    pub const fn bitrate_bps(&self) -> u32 {
        if self.sdu_interval_us == 0 {
            return 0;
        }
        let sdu_bits = self.max_sdu_size() as u64 * 8;
        ((sdu_bits * 1_000_000) / self.sdu_interval_us as u64) as u32
    }

    /// Validate that all codec and QoS parameters lie within Bluetooth 5.3 BAP bounds.
    pub const fn validate(&self) -> Result<(), LeAudioError> {
        if self.channels == 0 || self.channels > 2 {
            return Err(LeAudioError::InvalidConfig);
        }
        if self.codec_frames_per_sdu == 0 || self.codec_frames_per_sdu > 4 {
            return Err(LeAudioError::InvalidConfig);
        }
        if self.octets_per_codec_frame < 20 || self.octets_per_codec_frame > 240 {
            return Err(LeAudioError::InvalidConfig);
        }
        let expected_sdu = self.frame_duration.as_us() * (self.codec_frames_per_sdu as u32);
        if self.sdu_interval_us != expected_sdu {
            return Err(LeAudioError::InvalidConfig);
        }
        if self.presentation_delay_us < MIN_PRESENTATION_DELAY_US
            || self.presentation_delay_us > MAX_PRESENTATION_DELAY_US
        {
            return Err(LeAudioError::PresentationDelayOutOfRange);
        }
        Ok(())
    }
}

/// Errors returned by LE Audio CIS/BIS negotiation and state transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeAudioError {
    InvalidConfig,
    PresentationDelayOutOfRange,
    InvalidTransition,
    TableFull,
    StreamNotFound,
    DuplicateId,
    BroadcastCodeRequired,
}

/// Unicast CIS (Connected Isochronous Stream) ASCS state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CisState {
    Idle,
    CodecConfigured,
    QosConfigured,
    Enabling,
    Streaming,
    Disabling,
    Releasing,
}

/// A managed unicast CIS stream entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CisStream {
    pub cig_id: u8,
    pub cis_id: u8,
    pub peer_addr: [u8; 6],
    pub cis_handle: Option<u16>,
    pub state: CisState,
    pub config: IsoStreamConfig,
    pub tx_seq: u16,
    pub sdu_count: u64,
    pub last_transition_ms: u64,
}

/// Auracast BIS (Broadcast Isochronous Stream) sync state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BisSyncState {
    Idle,
    Scanning,
    PaSynced,
    BigInfoReceived,
    Syncing,
    Streaming,
    SyncLost,
}

/// A managed Auracast BIS receiver sync entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BisStream {
    pub big_handle: u8,
    pub broadcast_id: u32,
    pub adv_sid: u8,
    pub source_addr: [u8; 6],
    pub state: BisSyncState,
    pub encrypted: bool,
    pub broadcast_code: Option<[u8; BROADCAST_CODE_LEN]>,
    pub config: IsoStreamConfig,
    pub bis_indices: u32,
    pub last_transition_ms: u64,
}

/// Zero-heap Bluetooth 5.3 LE Audio CIS & BIS Isochronous stream manager.
pub struct LeAudioManager {
    cis: [Option<CisStream>; MAX_CIS_STREAMS],
    bis: [Option<BisStream>; MAX_BIS_STREAMS],
    auracast_scanning: bool,
}

impl LeAudioManager {
    /// Create an empty manager with no active CIS or BIS streams.
    pub const fn new() -> Self {
        Self {
            cis: [None; MAX_CIS_STREAMS],
            bis: [None; MAX_BIS_STREAMS],
            auracast_scanning: false,
        }
    }

    // ---------------------------------------------------------------------
    // Unicast CIS (ASCS) state machine
    // ---------------------------------------------------------------------

    fn find_cis_idx(&self, cig_id: u8, cis_id: u8) -> Option<usize> {
        self.cis
            .iter()
            .position(|slot| matches!(slot, Some(s) if s.cig_id == cig_id && s.cis_id == cis_id))
    }

    /// Look up a CIS stream by `(cig_id, cis_id)`.
    pub fn cis(&self, cig_id: u8, cis_id: u8) -> Option<&CisStream> {
        let idx = self.find_cis_idx(cig_id, cis_id)?;
        self.cis[idx].as_ref()
    }

    /// Step 1 (`Idle -> CodecConfigured`): allocate and codec-configure a CIS stream.
    pub fn configure_cis_codec(
        &mut self,
        cig_id: u8,
        cis_id: u8,
        peer_addr: [u8; 6],
        config: IsoStreamConfig,
        now_ms: u64,
    ) -> Result<&CisStream, LeAudioError> {
        config.validate()?;
        if self.find_cis_idx(cig_id, cis_id).is_some() {
            return Err(LeAudioError::DuplicateId);
        }
        let slot = self
            .cis
            .iter()
            .position(|s| s.is_none())
            .ok_or(LeAudioError::TableFull)?;
        self.cis[slot] = Some(CisStream {
            cig_id,
            cis_id,
            peer_addr,
            cis_handle: None,
            state: CisState::CodecConfigured,
            config,
            tx_seq: 0,
            sdu_count: 0,
            last_transition_ms: now_ms,
        });
        Ok(self.cis[slot].as_ref().unwrap())
    }

    /// Step 2 (`CodecConfigured -> QosConfigured`): lock SDU interval, latency, and presentation delay.
    pub fn configure_cis_qos(
        &mut self,
        cig_id: u8,
        cis_id: u8,
        presentation_delay_us: u32,
        retransmission_number: u8,
        max_transport_latency_ms: u16,
        now_ms: u64,
    ) -> Result<&CisStream, LeAudioError> {
        let idx = self
            .find_cis_idx(cig_id, cis_id)
            .ok_or(LeAudioError::StreamNotFound)?;
        let s = self.cis[idx].as_mut().unwrap();
        if !matches!(s.state, CisState::CodecConfigured | CisState::QosConfigured) {
            return Err(LeAudioError::InvalidTransition);
        }
        let mut updated = s.config;
        updated.presentation_delay_us = presentation_delay_us;
        updated.retransmission_number = retransmission_number;
        updated.max_transport_latency_ms = max_transport_latency_ms;
        updated.validate()?;
        s.config = updated;
        s.state = CisState::QosConfigured;
        s.last_transition_ms = now_ms;
        Ok(self.cis[idx].as_ref().unwrap())
    }

    /// Step 3 (`QosConfigured -> Enabling`): request HCI LE Create CIS.
    pub fn enable_cis(
        &mut self,
        cig_id: u8,
        cis_id: u8,
        now_ms: u64,
    ) -> Result<&CisStream, LeAudioError> {
        let idx = self
            .find_cis_idx(cig_id, cis_id)
            .ok_or(LeAudioError::StreamNotFound)?;
        let s = self.cis[idx].as_mut().unwrap();
        if s.state != CisState::QosConfigured {
            return Err(LeAudioError::InvalidTransition);
        }
        s.state = CisState::Enabling;
        s.last_transition_ms = now_ms;
        Ok(self.cis[idx].as_ref().unwrap())
    }

    /// Step 4 (`Enabling -> Streaming`): HCI LE CIS Established event arrived.
    pub fn on_cis_established(
        &mut self,
        cig_id: u8,
        cis_id: u8,
        cis_handle: u16,
        now_ms: u64,
    ) -> Result<&CisStream, LeAudioError> {
        let idx = self
            .find_cis_idx(cig_id, cis_id)
            .ok_or(LeAudioError::StreamNotFound)?;
        let s = self.cis[idx].as_mut().unwrap();
        if s.state != CisState::Enabling {
            return Err(LeAudioError::InvalidTransition);
        }
        s.cis_handle = Some(cis_handle);
        s.state = CisState::Streaming;
        s.last_transition_ms = now_ms;
        Ok(self.cis[idx].as_ref().unwrap())
    }

    /// Record an SDU transmitted on a streaming CIS.
    pub fn record_cis_sdu(&mut self, cig_id: u8, cis_id: u8) -> Result<u16, LeAudioError> {
        let idx = self
            .find_cis_idx(cig_id, cis_id)
            .ok_or(LeAudioError::StreamNotFound)?;
        let s = self.cis[idx].as_mut().unwrap();
        if s.state != CisState::Streaming {
            return Err(LeAudioError::InvalidTransition);
        }
        let seq = s.tx_seq;
        s.tx_seq = s.tx_seq.wrapping_add(1);
        s.sdu_count = s.sdu_count.saturating_add(1);
        Ok(seq)
    }

    /// Step 5 (`Streaming -> Disabling`): suspend CIS stream without tearing down QoS.
    pub fn disable_cis(
        &mut self,
        cig_id: u8,
        cis_id: u8,
        now_ms: u64,
    ) -> Result<&CisStream, LeAudioError> {
        let idx = self
            .find_cis_idx(cig_id, cis_id)
            .ok_or(LeAudioError::StreamNotFound)?;
        let s = self.cis[idx].as_mut().unwrap();
        if s.state != CisState::Streaming {
            return Err(LeAudioError::InvalidTransition);
        }
        s.state = CisState::Disabling;
        s.last_transition_ms = now_ms;
        Ok(self.cis[idx].as_ref().unwrap())
    }

    /// Step 5b (`Disabling -> QosConfigured`): CIS link disconnected after disable.
    pub fn on_cis_disabled(
        &mut self,
        cig_id: u8,
        cis_id: u8,
        now_ms: u64,
    ) -> Result<&CisStream, LeAudioError> {
        let idx = self
            .find_cis_idx(cig_id, cis_id)
            .ok_or(LeAudioError::StreamNotFound)?;
        let s = self.cis[idx].as_mut().unwrap();
        if s.state != CisState::Disabling {
            return Err(LeAudioError::InvalidTransition);
        }
        s.cis_handle = None;
        s.state = CisState::QosConfigured;
        s.last_transition_ms = now_ms;
        Ok(self.cis[idx].as_ref().unwrap())
    }

    /// Step 6 (`Any active -> Releasing`): begin full release of a CIS stream.
    pub fn release_cis(
        &mut self,
        cig_id: u8,
        cis_id: u8,
        now_ms: u64,
    ) -> Result<&CisStream, LeAudioError> {
        let idx = self
            .find_cis_idx(cig_id, cis_id)
            .ok_or(LeAudioError::StreamNotFound)?;
        let s = self.cis[idx].as_mut().unwrap();
        if matches!(s.state, CisState::Idle | CisState::Releasing) {
            return Err(LeAudioError::InvalidTransition);
        }
        s.state = CisState::Releasing;
        s.last_transition_ms = now_ms;
        Ok(self.cis[idx].as_ref().unwrap())
    }

    /// Step 6b (`Releasing -> Idle`): complete release and free the CIS slot.
    pub fn on_cis_released(&mut self, cig_id: u8, cis_id: u8) -> Result<(), LeAudioError> {
        let idx = self
            .find_cis_idx(cig_id, cis_id)
            .ok_or(LeAudioError::StreamNotFound)?;
        if self.cis[idx].as_ref().unwrap().state != CisState::Releasing {
            return Err(LeAudioError::InvalidTransition);
        }
        self.cis[idx] = None;
        Ok(())
    }

    /// Drop all CIS streams associated with a disconnected peer address.
    pub fn drop_peer_cis(&mut self, peer_addr: &[u8; 6]) -> usize {
        let mut dropped = 0;
        for slot in self.cis.iter_mut() {
            if matches!(slot, Some(s) if &s.peer_addr == peer_addr) {
                *slot = None;
                dropped += 1;
            }
        }
        dropped
    }

    // ---------------------------------------------------------------------
    // Broadcast BIS (Auracast) state machine
    // ---------------------------------------------------------------------

    fn find_bis_idx(&self, big_handle: u8) -> Option<usize> {
        self.bis
            .iter()
            .position(|slot| matches!(slot, Some(b) if b.big_handle == big_handle))
    }

    /// Look up an Auracast BIS stream by `big_handle`.
    pub fn bis(&self, big_handle: u8) -> Option<&BisStream> {
        let idx = self.find_bis_idx(big_handle)?;
        self.bis[idx].as_ref()
    }

    /// Whether Auracast Broadcast Audio Scan is currently active.
    pub const fn is_auracast_scanning(&self) -> bool {
        self.auracast_scanning
    }

    /// Start scanning for Auracast Periodic Advertising broadcasts.
    pub fn start_auracast_scan(&mut self) {
        self.auracast_scanning = true;
    }

    /// Stop scanning for Auracast broadcasts.
    pub fn stop_auracast_scan(&mut self) {
        self.auracast_scanning = false;
    }

    /// Periodic Advertising Sync established (`Scanning -> PaSynced`).
    pub fn on_pa_synced(
        &mut self,
        big_handle: u8,
        source_addr: [u8; 6],
        broadcast_id: u32,
        adv_sid: u8,
        now_ms: u64,
    ) -> Result<&BisStream, LeAudioError> {
        if self.find_bis_idx(big_handle).is_some() {
            return Err(LeAudioError::DuplicateId);
        }
        let slot = self
            .bis
            .iter()
            .position(|s| s.is_none())
            .ok_or(LeAudioError::TableFull)?;
        self.bis[slot] = Some(BisStream {
            big_handle,
            broadcast_id: broadcast_id & 0x00FF_FFFF,
            adv_sid,
            source_addr,
            state: BisSyncState::PaSynced,
            encrypted: false,
            broadcast_code: None,
            config: Lc3Preset::Q48_2.into_config(2),
            bis_indices: 0,
            last_transition_ms: now_ms,
        });
        Ok(self.bis[slot].as_ref().unwrap())
    }

    /// BIGInfo advertising report received (`PaSynced -> BigInfoReceived`).
    pub fn on_big_info(
        &mut self,
        big_handle: u8,
        config: IsoStreamConfig,
        encrypted: bool,
        now_ms: u64,
    ) -> Result<&BisStream, LeAudioError> {
        config.validate()?;
        let idx = self
            .find_bis_idx(big_handle)
            .ok_or(LeAudioError::StreamNotFound)?;
        let b = self.bis[idx].as_mut().unwrap();
        if !matches!(b.state, BisSyncState::PaSynced | BisSyncState::BigInfoReceived) {
            return Err(LeAudioError::InvalidTransition);
        }
        b.config = config;
        b.encrypted = encrypted;
        b.state = BisSyncState::BigInfoReceived;
        b.last_transition_ms = now_ms;
        Ok(self.bis[idx].as_ref().unwrap())
    }

    /// Supply the 128-bit Auracast Broadcast Code required to decrypt an encrypted BIG.
    pub fn set_broadcast_code(
        &mut self,
        big_handle: u8,
        code: [u8; BROADCAST_CODE_LEN],
    ) -> Result<(), LeAudioError> {
        let idx = self
            .find_bis_idx(big_handle)
            .ok_or(LeAudioError::StreamNotFound)?;
        self.bis[idx].as_mut().unwrap().broadcast_code = Some(code);
        Ok(())
    }

    /// Request HCI LE BIG Create Sync (`BigInfoReceived | SyncLost -> Syncing`).
    ///
    /// Returns [`LeAudioError::BroadcastCodeRequired`] if the broadcast is encrypted
    /// and no 128-bit Broadcast Code has been supplied.
    pub fn sync_bis(
        &mut self,
        big_handle: u8,
        bis_indices: u32,
        now_ms: u64,
    ) -> Result<&BisStream, LeAudioError> {
        if bis_indices == 0 {
            return Err(LeAudioError::InvalidConfig);
        }
        let idx = self
            .find_bis_idx(big_handle)
            .ok_or(LeAudioError::StreamNotFound)?;
        let b = self.bis[idx].as_mut().unwrap();
        if !matches!(
            b.state,
            BisSyncState::BigInfoReceived | BisSyncState::SyncLost
        ) {
            return Err(LeAudioError::InvalidTransition);
        }
        if b.encrypted && b.broadcast_code.is_none() {
            return Err(LeAudioError::BroadcastCodeRequired);
        }
        b.bis_indices = bis_indices;
        b.state = BisSyncState::Syncing;
        b.last_transition_ms = now_ms;
        Ok(self.bis[idx].as_ref().unwrap())
    }

    /// HCI LE BIG Sync Established event arrived (`Syncing -> Streaming`).
    pub fn on_bis_sync_established(
        &mut self,
        big_handle: u8,
        now_ms: u64,
    ) -> Result<&BisStream, LeAudioError> {
        let idx = self
            .find_bis_idx(big_handle)
            .ok_or(LeAudioError::StreamNotFound)?;
        let b = self.bis[idx].as_mut().unwrap();
        if b.state != BisSyncState::Syncing {
            return Err(LeAudioError::InvalidTransition);
        }
        b.state = BisSyncState::Streaming;
        b.last_transition_ms = now_ms;
        Ok(self.bis[idx].as_ref().unwrap())
    }

    /// HCI LE BIG Sync Lost event arrived (`Syncing | Streaming -> SyncLost`).
    pub fn on_bis_sync_lost(
        &mut self,
        big_handle: u8,
        now_ms: u64,
    ) -> Result<&BisStream, LeAudioError> {
        let idx = self
            .find_bis_idx(big_handle)
            .ok_or(LeAudioError::StreamNotFound)?;
        let b = self.bis[idx].as_mut().unwrap();
        if !matches!(b.state, BisSyncState::Syncing | BisSyncState::Streaming) {
            return Err(LeAudioError::InvalidTransition);
        }
        b.state = BisSyncState::SyncLost;
        b.last_transition_ms = now_ms;
        Ok(self.bis[idx].as_ref().unwrap())
    }

    /// Terminate and free a BIS sync slot.
    pub fn terminate_bis(&mut self, big_handle: u8) -> Result<(), LeAudioError> {
        let idx = self
            .find_bis_idx(big_handle)
            .ok_or(LeAudioError::StreamNotFound)?;
        self.bis[idx] = None;
        Ok(())
    }

    // ---------------------------------------------------------------------
    // Telemetry & aggregate bandwidth
    // ---------------------------------------------------------------------

    /// Number of CIS streams currently in [`CisState::Streaming`].
    pub fn streaming_cis_count(&self) -> usize {
        self.cis
            .iter()
            .filter(|s| matches!(s, Some(c) if c.state == CisState::Streaming))
            .count()
    }

    /// Number of BIS streams currently in [`BisSyncState::Streaming`].
    pub fn streaming_bis_count(&self) -> usize {
        self.bis
            .iter()
            .filter(|s| matches!(s, Some(b) if b.state == BisSyncState::Streaming))
            .count()
    }

    /// Aggregate ISO audio bitrate (bps) across all currently streaming CIS and BIS links.
    pub fn active_bandwidth_bps(&self) -> u32 {
        let mut total = 0u32;
        for c in self.cis.iter().flatten() {
            if c.state == CisState::Streaming {
                total = total.saturating_add(c.config.bitrate_bps());
            }
        }
        for b in self.bis.iter().flatten() {
            if b.state == BisSyncState::Streaming {
                total = total.saturating_add(b.config.bitrate_bps());
            }
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER_A: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
    const SOURCE_B: [u8; 6] = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];

    #[test]
    fn lc3_presets_frame_and_bitrate_calculations() {
        // Verify all 7 standard BAP presets against spec values.
        assert_eq!(Lc3Preset::Q8_1.sample_rate_hz(), 8_000);
        assert_eq!(Lc3Preset::Q8_1.default_frame_duration(), FrameDuration::Ms7_5);
        assert_eq!(Lc3Preset::Q8_1.samples_per_frame(), 60);
        assert_eq!(Lc3Preset::Q8_1.octets_per_codec_frame(), 26);
        assert_eq!(Lc3Preset::Q8_1.bitrate_bps(), 27_733);

        assert_eq!(Lc3Preset::Q16_2.samples_per_frame(), 160);
        assert_eq!(Lc3Preset::Q16_2.bitrate_bps(), 32_000);

        assert_eq!(Lc3Preset::Q24_2.samples_per_frame(), 240);
        assert_eq!(Lc3Preset::Q24_2.bitrate_bps(), 48_000);

        assert_eq!(Lc3Preset::Q32_2.samples_per_frame(), 320);
        assert_eq!(Lc3Preset::Q32_2.bitrate_bps(), 64_000);

        assert_eq!(Lc3Preset::Q48_2.samples_per_frame(), 480);
        assert_eq!(Lc3Preset::Q48_2.bitrate_bps(), 80_000);

        assert_eq!(Lc3Preset::Q48_4.samples_per_frame(), 480);
        assert_eq!(Lc3Preset::Q48_4.bitrate_bps(), 96_000);

        assert_eq!(Lc3Preset::Q48_6.samples_per_frame(), 480);
        assert_eq!(Lc3Preset::Q48_6.bitrate_bps(), 124_000);
    }

    #[test]
    fn iso_config_7_5ms_scaling_and_stereo_sdu() {
        let cfg_10 = IsoStreamConfig::from_preset(Lc3Preset::Q48_4, 2);
        assert_eq!(cfg_10.sdu_interval_us, 10_000);
        assert_eq!(cfg_10.max_sdu_size(), 240);
        assert_eq!(cfg_10.bitrate_bps(), 192_000);
        assert!(cfg_10.validate().is_ok());

        // Switch 48 kHz Q48_4 from 10 ms to 7.5 ms: octets scale 120 -> 90, samples 480 -> 360.
        let cfg_7_5 = cfg_10.with_frame_duration(FrameDuration::Ms7_5);
        assert_eq!(cfg_7_5.sdu_interval_us, 7_500);
        assert_eq!(cfg_7_5.octets_per_codec_frame, 90);
        assert_eq!(cfg_7_5.samples_per_frame(), 360);
        assert_eq!(cfg_7_5.max_sdu_size(), 180);
        assert_eq!(cfg_7_5.bitrate_bps(), 192_000);
        assert!(cfg_7_5.validate().is_ok());

        // Presentation delay bounds check.
        assert_eq!(
            cfg_7_5.with_presentation_delay_us(5_000).validate(),
            Err(LeAudioError::PresentationDelayOutOfRange)
        );
        assert_eq!(
            cfg_7_5.with_presentation_delay_us(80_000).validate(),
            Err(LeAudioError::PresentationDelayOutOfRange)
        );
        assert!(cfg_7_5.with_presentation_delay_us(20_000).validate().is_ok());
    }

    #[test]
    fn cis_unicast_full_lifecycle_and_invalid_transitions() {
        let mut mgr = LeAudioManager::new();
        let cfg = IsoStreamConfig::from_preset(Lc3Preset::Q48_2, 1);

        // Configure codec -> QoS -> Enable -> Established -> Streaming.
        let s = mgr.configure_cis_codec(1, 1, PEER_A, cfg, 100).unwrap();
        assert_eq!(s.state, CisState::CodecConfigured);

        // Cannot enable before QoS is configured.
        assert_eq!(mgr.enable_cis(1, 1, 105), Err(LeAudioError::InvalidTransition));

        let s = mgr.configure_cis_qos(1, 1, 20_000, 3, 15, 110).unwrap();
        assert_eq!(s.state, CisState::QosConfigured);
        assert_eq!(s.config.presentation_delay_us, 20_000);

        let s = mgr.enable_cis(1, 1, 120).unwrap();
        assert_eq!(s.state, CisState::Enabling);

        let s = mgr.on_cis_established(1, 1, 0x0101, 130).unwrap();
        assert_eq!(s.state, CisState::Streaming);
        assert_eq!(s.cis_handle, Some(0x0101));
        assert_eq!(mgr.streaming_cis_count(), 1);
        assert_eq!(mgr.active_bandwidth_bps(), 80_000);

        assert_eq!(mgr.record_cis_sdu(1, 1), Ok(0));
        assert_eq!(mgr.record_cis_sdu(1, 1), Ok(1));
        assert_eq!(mgr.cis(1, 1).unwrap().sdu_count, 2);

        // Disable returns cleanly to QosConfigured so it can re-enable without re-negotiating.
        let s = mgr.disable_cis(1, 1, 200).unwrap();
        assert_eq!(s.state, CisState::Disabling);
        let s = mgr.on_cis_disabled(1, 1, 210).unwrap();
        assert_eq!(s.state, CisState::QosConfigured);
        assert_eq!(s.cis_handle, None);
        assert_eq!(mgr.streaming_cis_count(), 0);

        // Full release frees the slot.
        mgr.release_cis(1, 1, 220).unwrap();
        assert_eq!(mgr.cis(1, 1).unwrap().state, CisState::Releasing);
        mgr.on_cis_released(1, 1).unwrap();
        assert!(mgr.cis(1, 1).is_none());
    }

    #[test]
    fn bis_auracast_encrypted_sync_and_loss_recovery() {
        let mut mgr = LeAudioManager::new();
        mgr.start_auracast_scan();
        assert!(mgr.is_auracast_scanning());

        let b = mgr.on_pa_synced(0, SOURCE_B, 0x12_3456, 2, 1_000).unwrap();
        assert_eq!(b.state, BisSyncState::PaSynced);
        assert_eq!(b.broadcast_id, 0x12_3456);

        let cfg = IsoStreamConfig::from_preset(Lc3Preset::Q48_6, 2);
        let b = mgr.on_big_info(0, cfg, true, 1_050).unwrap();
        assert_eq!(b.state, BisSyncState::BigInfoReceived);
        assert!(b.encrypted);

        // Encrypted Auracast BIG refuses sync until the 128-bit Broadcast Code is set.
        assert_eq!(
            mgr.sync_bis(0, 0b11, 1_100),
            Err(LeAudioError::BroadcastCodeRequired)
        );

        let code = [0xA5u8; BROADCAST_CODE_LEN];
        mgr.set_broadcast_code(0, code).unwrap();
        let b = mgr.sync_bis(0, 0b11, 1_120).unwrap();
        assert_eq!(b.state, BisSyncState::Syncing);
        assert_eq!(b.broadcast_code, Some(code));

        let b = mgr.on_bis_sync_established(0, 1_150).unwrap();
        assert_eq!(b.state, BisSyncState::Streaming);
        assert_eq!(mgr.streaming_bis_count(), 1);
        assert_eq!(mgr.active_bandwidth_bps(), 248_000);

        // Sync loss transitions to SyncLost and allows re-syncing cleanly.
        let b = mgr.on_bis_sync_lost(0, 2_000).unwrap();
        assert_eq!(b.state, BisSyncState::SyncLost);
        assert_eq!(mgr.streaming_bis_count(), 0);

        mgr.sync_bis(0, 0b11, 2_100).unwrap();
        mgr.on_bis_sync_established(0, 2_150).unwrap();
        assert_eq!(mgr.streaming_bis_count(), 1);

        mgr.terminate_bis(0).unwrap();
        assert!(mgr.bis(0).is_none());
        mgr.stop_auracast_scan();
        assert!(!mgr.is_auracast_scanning());
    }

    #[test]
    fn peer_disconnect_drops_only_that_peers_cis_streams() {
        let mut mgr = LeAudioManager::new();
        let cfg = IsoStreamConfig::from_preset(Lc3Preset::Q24_2, 1);
        mgr.configure_cis_codec(1, 1, PEER_A, cfg, 10).unwrap();
        mgr.configure_cis_codec(1, 2, PEER_A, cfg, 10).unwrap();
        mgr.configure_cis_codec(2, 1, SOURCE_B, cfg, 10).unwrap();

        assert_eq!(mgr.drop_peer_cis(&PEER_A), 2);
        assert!(mgr.cis(1, 1).is_none());
        assert!(mgr.cis(1, 2).is_none());
        assert!(mgr.cis(2, 1).is_some());
    }
}
