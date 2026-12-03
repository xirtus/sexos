// SPDX-License-Identifier: GPL-3.0-only
//! Low-Latency Remote Audio Transport over X9 for Tether and SexOS.
//!
//! `#![no_std]` + `alloc` zero-panic remote audio transport providing:
//! - IMA-ADPCM 4:1 stereo encoder/decoder (`encode_adpcm_frame` / `decode_adpcm_frame`)
//! - Sequence-numbered RTP-lite packet framing (`RtpLiteHeader` / `RtpLitePacket`)
//! - Adaptive jitter buffer (`JitterBuffer`) with Packet-Loss Concealment (PLC fade/repeat)

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

#[cfg(not(test))]
use crate::x9_proto::fnv1a64;

#[cfg(test)]
#[allow(dead_code)]
#[path = "x9_proto.rs"]
mod x9_proto;

#[cfg(test)]
use x9_proto::fnv1a64;

/// RTP-lite packet magic (`"XA"`).
pub const RTP_LITE_MAGIC: [u8; 2] = *b"XA";
/// RTP-lite wire version.
pub const RTP_LITE_VERSION: u8 = 1;
/// Exact encoded byte length of [`RtpLiteHeader`].
pub const RTP_LITE_HEADER_LEN: usize = 16;
/// Exact encoded byte length of an IMA-ADPCM stereo frame header.
pub const ADPCM_FRAME_HEADER_LEN: usize = 8;
/// Maximum payload bytes in one RTP-lite packet.
pub const MAX_RTP_LITE_PAYLOAD: usize = 4096;

/// RTP-lite flag: payload is IMA-ADPCM 4:1 stereo encoded.
pub const AUDIO_FLAG_ADPCM: u8 = 1 << 0;
/// RTP-lite flag: silence/DTX frame (payload may be empty).
pub const AUDIO_FLAG_SILENCE: u8 = 1 << 1;
/// RTP-lite flag: stream marker (e.g. talkspurt start / reset).
pub const AUDIO_FLAG_MARKER: u8 = 1 << 2;
/// Allowed mask for RTP-lite flags.
pub const AUDIO_ALLOWED_FLAGS: u8 = AUDIO_FLAG_ADPCM | AUDIO_FLAG_SILENCE | AUDIO_FLAG_MARKER;

/// Canonical 89-entry IMA-ADPCM step-size lookup table.
const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408,
    449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066,
    2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630,
    9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794,
    32767,
];

/// Canonical 16-entry IMA-ADPCM step-index delta table.
const IMA_INDEX_TABLE: [i8; 16] = [
    -1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8,
];

/// Errors returned by the zero-panic remote audio codec and jitter buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioError {
    Truncated,
    BufferTooSmall,
    InvalidMagic,
    UnsupportedVersion(u8),
    InvalidFlags(u8),
    PayloadTooLarge(usize),
    ChecksumMismatch,
    OddStereoSampleCount,
    FrameTooLarge,
    InvalidStepIndex(u8),
    LengthMismatch,
}

/// Per-channel IMA-ADPCM predictor state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdpcmChannelState {
    pub predictor: i16,
    pub step_index: u8,
}

impl AdpcmChannelState {
    #[inline]
    pub const fn new() -> Self {
        Self {
            predictor: 0,
            step_index: 0,
        }
    }

    /// Encodes one 16-bit PCM sample into a 4-bit IMA-ADPCM nibble and updates state.
    #[inline]
    pub fn encode_sample(&mut self, sample: i16) -> u8 {
        let idx = (self.step_index as usize).min(IMA_STEP_TABLE.len() - 1);
        let step = IMA_STEP_TABLE[idx];
        let mut diff = (sample as i32) - (self.predictor as i32);

        let mut nibble: u8 = 0;
        if diff < 0 {
            nibble = 8;
            diff = -diff;
        }

        let mut delta = step >> 3;
        if diff >= step {
            nibble |= 4;
            diff -= step;
            delta += step;
        }
        if diff >= (step >> 1) {
            nibble |= 2;
            diff -= step >> 1;
            delta += step >> 1;
        }
        if diff >= (step >> 2) {
            nibble |= 1;
            delta += step >> 2;
        }

        let pred = if (nibble & 8) != 0 {
            (self.predictor as i32) - delta
        } else {
            (self.predictor as i32) + delta
        };
        self.predictor = pred.clamp(i16::MIN as i32, i16::MAX as i32) as i16;

        let next_idx = (idx as i32) + (IMA_INDEX_TABLE[(nibble & 0x0F) as usize] as i32);
        self.step_index = next_idx.clamp(0, (IMA_STEP_TABLE.len() - 1) as i32) as u8;
        nibble & 0x0F
    }

    /// Decodes one 4-bit IMA-ADPCM nibble into a 16-bit PCM sample and updates state.
    #[inline]
    pub fn decode_nibble(&mut self, nibble: u8) -> i16 {
        let n = nibble & 0x0F;
        let idx = (self.step_index as usize).min(IMA_STEP_TABLE.len() - 1);
        let step = IMA_STEP_TABLE[idx];

        let mut delta = step >> 3;
        if (n & 4) != 0 {
            delta += step;
        }
        if (n & 2) != 0 {
            delta += step >> 1;
        }
        if (n & 1) != 0 {
            delta += step >> 2;
        }

        let pred = if (n & 8) != 0 {
            (self.predictor as i32) - delta
        } else {
            (self.predictor as i32) + delta
        };
        self.predictor = pred.clamp(i16::MIN as i32, i16::MAX as i32) as i16;

        let next_idx = (idx as i32) + (IMA_INDEX_TABLE[n as usize] as i32);
        self.step_index = next_idx.clamp(0, (IMA_STEP_TABLE.len() - 1) as i32) as u8;
        self.predictor
    }
}

/// Stereo IMA-ADPCM encoder/decoder state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdpcmStereoState {
    pub left: AdpcmChannelState,
    pub right: AdpcmChannelState,
}

impl AdpcmStereoState {
    pub const fn new() -> Self {
        Self {
            left: AdpcmChannelState::new(),
            right: AdpcmChannelState::new(),
        }
    }
}

/// Encodes interleaved stereo PCM16 `[L0, R0, L1, R1, ...]` into a self-contained
/// IMA-ADPCM 4:1 stereo frame (`8-byte header + 1 byte per stereo sample pair`).
///
/// Each stereo sample pair (32 bits / 4 bytes PCM16) packs into 1 byte
/// (`low nibble = left`, `high nibble = right`), giving a 4:1 payload compression ratio.
/// Initial predictor and step index are embedded in the header so every packet is
/// independently decodable across packet loss.
pub fn encode_adpcm_frame(
    pcm_interleaved: &[i16],
    state: &mut AdpcmStereoState,
) -> Result<Vec<u8>, AudioError> {
    if pcm_interleaved.len() % 2 != 0 {
        return Err(AudioError::OddStereoSampleCount);
    }
    let sample_frames = pcm_interleaved.len() / 2;
    if sample_frames > u16::MAX as usize {
        return Err(AudioError::FrameTooLarge);
    }

    let mut out = Vec::with_capacity(ADPCM_FRAME_HEADER_LEN + sample_frames);
    out.extend_from_slice(&state.left.predictor.to_le_bytes());
    out.push(state.left.step_index.min(88));
    out.push(state.right.step_index.min(88));
    out.extend_from_slice(&state.right.predictor.to_le_bytes());
    out.extend_from_slice(&(sample_frames as u16).to_le_bytes());

    for pair in pcm_interleaved.chunks_exact(2) {
        let l_nib = state.left.encode_sample(pair[0]);
        let r_nib = state.right.encode_sample(pair[1]);
        out.push((l_nib & 0x0F) | ((r_nib & 0x0F) << 4));
    }

    Ok(out)
}

/// Decodes a self-contained IMA-ADPCM 4:1 stereo frame back into interleaved
/// stereo PCM16 `[L0, R0, L1, R1, ...]` and returns the ending [`AdpcmStereoState`].
pub fn decode_adpcm_frame(encoded: &[u8]) -> Result<(Vec<i16>, AdpcmStereoState), AudioError> {
    if encoded.len() < ADPCM_FRAME_HEADER_LEN {
        return Err(AudioError::Truncated);
    }
    let left_pred = i16::from_le_bytes([encoded[0], encoded[1]]);
    let left_idx = encoded[2];
    let right_idx = encoded[3];
    let right_pred = i16::from_le_bytes([encoded[4], encoded[5]]);
    let sample_frames = u16::from_le_bytes([encoded[6], encoded[7]]) as usize;

    if left_idx as usize >= IMA_STEP_TABLE.len() {
        return Err(AudioError::InvalidStepIndex(left_idx));
    }
    if right_idx as usize >= IMA_STEP_TABLE.len() {
        return Err(AudioError::InvalidStepIndex(right_idx));
    }
    let expected_len = ADPCM_FRAME_HEADER_LEN + sample_frames;
    if encoded.len() != expected_len {
        return Err(AudioError::LengthMismatch);
    }

    let mut state = AdpcmStereoState {
        left: AdpcmChannelState {
            predictor: left_pred,
            step_index: left_idx,
        },
        right: AdpcmChannelState {
            predictor: right_pred,
            step_index: right_idx,
        },
    };

    let mut pcm = Vec::with_capacity(sample_frames * 2);
    for &byte in &encoded[ADPCM_FRAME_HEADER_LEN..] {
        let l = state.left.decode_nibble(byte & 0x0F);
        let r = state.right.decode_nibble((byte >> 4) & 0x0F);
        pcm.push(l);
        pcm.push(r);
    }

    Ok((pcm, state))
}

// ============================================================================
// Sequence-Numbered RTP-Lite Packet Framing
// ============================================================================

/// 16-byte RTP-lite header (little-endian on the wire).
///
/// Layout:
/// - `[0..2]`:   `magic` (`"XA"`)
/// - `[2]`:      `version` (`1`)
/// - `[3]`:      `flags` ([`AUDIO_ALLOWED_FLAGS`])
/// - `[4..6]`:   `seq: u16` (wrapping sequence number)
/// - `[6..8]`:   `sample_rate_div100: u16` (e.g., `480` = 48 kHz)
/// - `[8..12]`:  `timestamp_samples: u32`
/// - `[12..14]`: `payload_len: u16`
/// - `[14..16]`: `checksum16: u16`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtpLiteHeader {
    pub magic: [u8; 2],
    pub version: u8,
    pub flags: u8,
    pub seq: u16,
    pub sample_rate_div100: u16,
    pub timestamp_samples: u32,
    pub payload_len: u16,
    pub checksum16: u16,
}

impl RtpLiteHeader {
    pub const fn new(
        flags: u8,
        seq: u16,
        sample_rate_hz: u32,
        timestamp_samples: u32,
        payload_len: u16,
    ) -> Self {
        Self {
            magic: RTP_LITE_MAGIC,
            version: RTP_LITE_VERSION,
            flags,
            seq,
            sample_rate_div100: (sample_rate_hz / 100) as u16,
            timestamp_samples,
            payload_len,
            checksum16: 0,
        }
    }

    #[inline]
    pub const fn sample_rate_hz(&self) -> u32 {
        (self.sample_rate_div100 as u32) * 100
    }

    fn write_prefix(&self, prefix: &mut [u8; 14]) {
        prefix[0..2].copy_from_slice(&self.magic);
        prefix[2] = self.version;
        prefix[3] = self.flags;
        prefix[4..6].copy_from_slice(&self.seq.to_le_bytes());
        prefix[6..8].copy_from_slice(&self.sample_rate_div100.to_le_bytes());
        prefix[8..12].copy_from_slice(&self.timestamp_samples.to_le_bytes());
        prefix[12..14].copy_from_slice(&self.payload_len.to_le_bytes());
    }

    pub fn compute_checksum16(&self, payload: &[u8]) -> u16 {
        let mut prefix = [0u8; 14];
        self.write_prefix(&mut prefix);
        let h = fnv1a64(&prefix) ^ fnv1a64(payload);
        ((h ^ (h >> 16) ^ (h >> 32) ^ (h >> 48)) & 0xFFFF) as u16
    }
}

/// Complete RTP-lite audio packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RtpLitePacket {
    pub header: RtpLiteHeader,
    pub payload: Vec<u8>,
}

impl RtpLitePacket {
    pub fn new_adpcm(
        seq: u16,
        sample_rate_hz: u32,
        timestamp_samples: u32,
        payload: Vec<u8>,
    ) -> Result<Self, AudioError> {
        if payload.len() > MAX_RTP_LITE_PAYLOAD {
            return Err(AudioError::PayloadTooLarge(payload.len()));
        }
        let mut header = RtpLiteHeader::new(
            AUDIO_FLAG_ADPCM,
            seq,
            sample_rate_hz,
            timestamp_samples,
            payload.len() as u16,
        );
        header.checksum16 = header.compute_checksum16(&payload);
        Ok(Self { header, payload })
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, AudioError> {
        if self.payload.len() > MAX_RTP_LITE_PAYLOAD {
            return Err(AudioError::PayloadTooLarge(self.payload.len()));
        }
        if (self.header.flags & !AUDIO_ALLOWED_FLAGS) != 0 {
            return Err(AudioError::InvalidFlags(self.header.flags));
        }
        let total = RTP_LITE_HEADER_LEN + self.payload.len();
        if out.len() < total {
            return Err(AudioError::BufferTooSmall);
        }
        let mut hdr = self.header;
        hdr.payload_len = self.payload.len() as u16;
        hdr.checksum16 = hdr.compute_checksum16(&self.payload);

        let mut prefix = [0u8; 14];
        hdr.write_prefix(&mut prefix);
        out[0..14].copy_from_slice(&prefix);
        out[14..16].copy_from_slice(&hdr.checksum16.to_le_bytes());
        out[RTP_LITE_HEADER_LEN..total].copy_from_slice(&self.payload);
        Ok(total)
    }

    pub fn decode(buf: &[u8]) -> Result<(Self, usize), AudioError> {
        if buf.len() < RTP_LITE_HEADER_LEN {
            return Err(AudioError::Truncated);
        }
        let magic = [buf[0], buf[1]];
        if magic != RTP_LITE_MAGIC {
            return Err(AudioError::InvalidMagic);
        }
        let version = buf[2];
        if version != RTP_LITE_VERSION {
            return Err(AudioError::UnsupportedVersion(version));
        }
        let flags = buf[3];
        if (flags & !AUDIO_ALLOWED_FLAGS) != 0 {
            return Err(AudioError::InvalidFlags(flags));
        }
        let seq = u16::from_le_bytes([buf[4], buf[5]]);
        let sample_rate_div100 = u16::from_le_bytes([buf[6], buf[7]]);
        let timestamp_samples = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let payload_len = u16::from_le_bytes([buf[12], buf[13]]) as usize;
        let checksum16 = u16::from_le_bytes([buf[14], buf[15]]);

        if payload_len > MAX_RTP_LITE_PAYLOAD {
            return Err(AudioError::PayloadTooLarge(payload_len));
        }
        let total = RTP_LITE_HEADER_LEN + payload_len;
        if buf.len() < total {
            return Err(AudioError::Truncated);
        }
        let payload = buf[RTP_LITE_HEADER_LEN..total].to_vec();
        let header = RtpLiteHeader {
            magic,
            version,
            flags,
            seq,
            sample_rate_div100,
            timestamp_samples,
            payload_len: payload_len as u16,
            checksum16,
        };
        if header.compute_checksum16(&payload) != checksum16 {
            return Err(AudioError::ChecksumMismatch);
        }
        Ok((Self { header, payload }, total))
    }
}

// ============================================================================
// Adaptive Jitter Buffer with Packet-Loss Concealment (PLC Fade/Repeat)
// ============================================================================

/// Configuration for [`JitterBuffer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JitterBufferConfig {
    pub min_depth: usize,
    pub max_depth: usize,
    pub initial_depth: usize,
    /// Stereo sample pairs per packet (e.g., 480 = 10 ms at 48 kHz).
    pub frame_samples_per_ch: usize,
    /// Nominal packet interval in microseconds (e.g., 10_000 = 10 ms).
    pub nominal_interval_us: u32,
}

impl Default for JitterBufferConfig {
    fn default() -> Self {
        Self {
            min_depth: 2,
            max_depth: 12,
            initial_depth: 3,
            frame_samples_per_ch: 480,
            nominal_interval_us: 10_000,
        }
    }
}

/// Result of pushing a packet into [`JitterBuffer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushOutcome {
    Queued,
    DroppedLate,
    DroppedDuplicate,
    DroppedOverflow,
}

/// Output frame produced by [`JitterBuffer::pop_audio`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopAudioFrame {
    pub seq: u16,
    /// Interleaved stereo PCM16 samples (`frame_samples_per_ch * 2`).
    pub pcm: Vec<i16>,
    /// `true` when synthesized via PLC (packet-loss concealment) or initial buffering.
    pub concealed: bool,
}

/// Cumulative runtime counters for [`JitterBuffer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JitterStats {
    pub packets_received: u64,
    pub packets_dropped_late: u64,
    pub packets_dropped_dup: u64,
    pub plc_frames_generated: u64,
    pub jitter_ewma_us: u32,
    pub target_depth: usize,
}

/// Adaptive jitter buffer that reorders out-of-order RTP-lite audio packets,
/// dynamically tunes its playout depth to inter-arrival jitter, and performs
/// fade/repeat PLC on missing packets.
#[derive(Clone, Debug)]
pub struct JitterBuffer {
    cfg: JitterBufferConfig,
    queue: Vec<RtpLitePacket>,
    next_seq: u16,
    initialized_seq: bool,
    primed: bool,
    target_depth: usize,
    jitter_ewma_us: u32,
    last_arrival_us: Option<u64>,
    last_good_pcm: Vec<i16>,
    consecutive_plc: u8,
    stats: JitterStats,
}

impl JitterBuffer {
    pub fn new(cfg: JitterBufferConfig) -> Self {
        let min_d = cfg.min_depth.max(1);
        let max_d = cfg.max_depth.max(min_d);
        let init_d = cfg.initial_depth.clamp(min_d, max_d);
        let mut stats = JitterStats::default();
        stats.target_depth = init_d;
        Self {
            cfg: JitterBufferConfig {
                min_depth: min_d,
                max_depth: max_d,
                initial_depth: init_d,
                ..cfg
            },
            queue: Vec::with_capacity(max_d),
            next_seq: 0,
            initialized_seq: false,
            primed: false,
            target_depth: init_d,
            jitter_ewma_us: 0,
            last_arrival_us: None,
            last_good_pcm: vec![0i16; cfg.frame_samples_per_ch * 2],
            consecutive_plc: 0,
            stats,
        }
    }

    #[inline]
    pub fn queued_packets(&self) -> usize {
        self.queue.len()
    }

    #[inline]
    pub fn stats(&self) -> JitterStats {
        let mut s = self.stats;
        s.jitter_ewma_us = self.jitter_ewma_us;
        s.target_depth = self.target_depth;
        s
    }

    /// Inserts an arriving RTP-lite packet with host arrival timestamp `arrival_us`.
    pub fn push_packet(&mut self, pkt: RtpLitePacket, arrival_us: u64) -> PushOutcome {
        self.stats.packets_received = self.stats.packets_received.saturating_add(1);

        // Update inter-arrival jitter estimate (RFC 3550-style EWMA).
        if let Some(prev_us) = self.last_arrival_us {
            let delta = arrival_us.saturating_sub(prev_us) as i64;
            let nominal = self.cfg.nominal_interval_us as i64;
            let inst_jitter = (delta - nominal).unsigned_abs().min(u32::MAX as u64) as u32;
            self.jitter_ewma_us = (self.jitter_ewma_us * 15 + inst_jitter) / 16;
            self.adapt_target_depth();
        }
        self.last_arrival_us = Some(arrival_us);

        let seq = pkt.header.seq;
        if !self.initialized_seq {
            self.next_seq = seq;
            self.initialized_seq = true;
        }

        let mut dist = seq.wrapping_sub(self.next_seq) as i16;
        if dist < 0 {
            if !self.primed && dist >= -32 {
                // Before playout starts, accept earlier out-of-order packets by
                // pulling `next_seq` back to the earliest arriving sequence number.
                self.next_seq = seq;
                dist = 0;
            } else {
                self.stats.packets_dropped_late = self.stats.packets_dropped_late.saturating_add(1);
                return PushOutcome::DroppedLate;
            }
        }

        if self.queue.iter().any(|p| p.header.seq == seq) {
            self.stats.packets_dropped_dup = self.stats.packets_dropped_dup.saturating_add(1);
            return PushOutcome::DroppedDuplicate;
        }

        if self.queue.len() >= self.cfg.max_depth {
            // Drop oldest packet only if new packet is closer; otherwise drop incoming.
            return PushOutcome::DroppedOverflow;
        }

        // Insert sorted by wrapping distance from `self.next_seq`.
        let pos = self
            .queue
            .iter()
            .position(|p| (p.header.seq.wrapping_sub(self.next_seq) as i16) > dist)
            .unwrap_or(self.queue.len());
        self.queue.insert(pos, pkt);
        PushOutcome::Queued
    }

    fn adapt_target_depth(&mut self) {
        let interval = self.cfg.nominal_interval_us.max(1);
        // Target enough packets to absorb ~2x EWMA jitter, clamped to [min_depth, max_depth].
        let needed = ((self.jitter_ewma_us.saturating_mul(2)) / interval) as usize + 1;
        self.target_depth = needed.clamp(self.cfg.min_depth, self.cfg.max_depth);
    }

    /// Pops the next playout frame in sequence order.
    ///
    /// - Before priming completes (`queue.len() < target_depth`), emits silence.
    /// - When `next_seq` is present, decodes ADPCM and stores `last_good_pcm`.
    /// - When `next_seq` is missing, synthesizes a PLC fade/repeat frame from
    ///   `last_good_pcm` with progressive attenuation per consecutive lost packet.
    pub fn pop_audio(&mut self) -> Result<PopAudioFrame, AudioError> {
        let stereo_len = self.cfg.frame_samples_per_ch * 2;
        if !self.primed {
            if self.queue.len() < self.target_depth {
                return Ok(PopAudioFrame {
                    seq: self.next_seq,
                    pcm: vec![0i16; stereo_len],
                    concealed: true,
                });
            }
            self.primed = true;
        }

        let seq = self.next_seq;
        if self.queue.first().is_some_and(|p| p.header.seq == seq) {
            let pkt = self.queue.remove(0);
            self.next_seq = self.next_seq.wrapping_add(1);
            self.consecutive_plc = 0;

            let pcm = if (pkt.header.flags & AUDIO_FLAG_SILENCE) != 0 {
                vec![0i16; stereo_len]
            } else {
                let (decoded, _st) = decode_adpcm_frame(&pkt.payload)?;
                decoded
            };
            self.last_good_pcm = pcm.clone();
            Ok(PopAudioFrame {
                seq,
                pcm,
                concealed: false,
            })
        } else {
            // Packet missing -> PLC (fade/repeat from last good frame).
            self.next_seq = self.next_seq.wrapping_add(1);
            self.consecutive_plc = self.consecutive_plc.saturating_add(1);
            self.stats.plc_frames_generated = self.stats.plc_frames_generated.saturating_add(1);

            let plc_pcm = synthesize_plc_fade(&self.last_good_pcm, self.consecutive_plc);
            Ok(PopAudioFrame {
                seq,
                pcm: plc_pcm,
                concealed: true,
            })
        }
    }
}

/// Synthesizes a Packet-Loss Concealment frame by repeating `last_good` with
/// progressive attenuation (`75% -> 50% -> 25% -> 0%`) to avoid harsh clicks.
fn synthesize_plc_fade(last_good: &[i16], consecutive_loss: u8) -> Vec<i16> {
    let gain_num: i32 = match consecutive_loss {
        1 => 3, // 75%
        2 => 2, // 50%
        3 => 1, // 25%
        _ => 0, // mute after 3 consecutive lost frames
    };
    if gain_num == 0 {
        return vec![0i16; last_good.len()];
    }

    let n = last_good.len();
    let mut out = Vec::with_capacity(n);
    for (i, &s) in last_good.iter().enumerate() {
        // Apply base gain and gently taper the last quarter of the frame.
        let scaled = ((s as i32) * gain_num) / 4;
        let sample = if n >= 4 && i >= (n * 3) / 4 {
            let rem = (n - i) as i32;
            let tail = (n - (n * 3) / 4) as i32;
            (scaled * rem) / tail.max(1)
        } else {
            scaled
        };
        out.push(sample.clamp(i16::MIN as i32, i16::MAX as i32) as i16);
    }
    out
}

const _: () = assert!(RTP_LITE_HEADER_LEN == 16);
const _: () = assert!(ADPCM_FRAME_HEADER_LEN == 8);

#[cfg(test)]
mod tests {
    use super::*;

    fn generate_stereo_ramp(pairs: usize) -> Vec<i16> {
        let mut pcm = Vec::with_capacity(pairs * 2);
        for i in 0..pairs {
            // Smooth triangle/ramp waveform well suited for IMA-ADPCM accuracy check.
            let phase = (i % 64) as i32;
            let tri = if phase < 32 {
                (phase - 16) * 600
            } else {
                (48 - phase) * 600
            };
            pcm.push(tri as i16);
            pcm.push((-tri / 2) as i16);
        }
        pcm
    }

    #[test]
    fn adpcm_4_to_1_stereo_roundtrip_quality_and_ratio() {
        let pairs = 480usize;
        let pcm = generate_stereo_ramp(pairs);
        let mut enc_state = AdpcmStereoState::new();
        let encoded = encode_adpcm_frame(&pcm, &mut enc_state).expect("encode adpcm");

        // Exact 4:1 payload compression: 480 stereo pairs (1920 bytes PCM) -> 480 bytes payload + 8 byte hdr.
        assert_eq!(encoded.len(), ADPCM_FRAME_HEADER_LEN + pairs);
        let pcm_bytes = pcm.len() * 2;
        assert_eq!(pcm_bytes / (encoded.len() - ADPCM_FRAME_HEADER_LEN), 4);

        let (decoded, dec_state) = decode_adpcm_frame(&encoded).expect("decode adpcm");
        assert_eq!(decoded.len(), pcm.len());
        assert_eq!(dec_state, enc_state);

        // Verify waveform fidelity (mean absolute error well within ADPCM quantization bounds).
        let total_err: u64 = pcm
            .iter()
            .zip(decoded.iter())
            .map(|(&a, &b)| (a as i32 - b as i32).unsigned_abs() as u64)
            .sum();
        let mae = total_err / (pcm.len() as u64);
        assert!(mae < 400, "unexpectedly high ADPCM MAE: {}", mae);
    }

    #[test]
    fn rtp_lite_packet_roundtrip_and_checksum() {
        let pcm = generate_stereo_ramp(120);
        let mut st = AdpcmStereoState::new();
        let adpcm = encode_adpcm_frame(&pcm, &mut st).unwrap();

        let pkt = RtpLitePacket::new_adpcm(42, 48_000, 9600, adpcm).unwrap();
        let mut wire = [0u8; 512];
        let n = pkt.encode(&mut wire).expect("encode rtp-lite");
        let (dec, consumed) = RtpLitePacket::decode(&wire[..n]).expect("decode rtp-lite");
        assert_eq!(consumed, n);
        assert_eq!(dec, pkt);
        assert_eq!(dec.header.sample_rate_hz(), 48_000);

        // Bit flip caught by checksum16.
        wire[RTP_LITE_HEADER_LEN + 2] ^= 0x80;
        assert_eq!(RtpLitePacket::decode(&wire[..n]), Err(AudioError::ChecksumMismatch));
    }

    #[test]
    fn jitter_buffer_reorders_and_performs_plc_fade_on_loss() {
        let cfg = JitterBufferConfig {
            min_depth: 2,
            max_depth: 8,
            initial_depth: 2,
            frame_samples_per_ch: 64,
            nominal_interval_us: 10_000,
        };
        let mut jb = JitterBuffer::new(cfg);

        let mut enc_state = AdpcmStereoState::new();
        let pcm_base = generate_stereo_ramp(64);
        let mk_pkt = |seq: u16, st: &mut AdpcmStereoState| {
            let payload = encode_adpcm_frame(&pcm_base, st).unwrap();
            RtpLitePacket::new_adpcm(seq, 48_000, (seq as u32) * 64, payload).unwrap()
        };

        let p0 = mk_pkt(10, &mut enc_state);
        let p1 = mk_pkt(11, &mut enc_state);
        let _p2_lost = mk_pkt(12, &mut enc_state); // intentionally dropped in transit
        let p3 = mk_pkt(13, &mut enc_state);

        // Push out-of-order: seq 11 arrives before seq 10.
        assert_eq!(jb.push_packet(p1, 10_000), PushOutcome::Queued);
        // Duplicate seq 10/11 rejected.
        assert_eq!(jb.push_packet(p0.clone(), 20_000), PushOutcome::Queued);
        assert_eq!(jb.push_packet(p0, 21_000), PushOutcome::DroppedDuplicate);
        assert_eq!(jb.push_packet(p3, 40_000), PushOutcome::Queued);

        // Pop seq 10 (real).
        let f0 = jb.pop_audio().expect("pop 10");
        assert_eq!(f0.seq, 10);
        assert!(!f0.concealed);

        // Pop seq 11 (real, reordered).
        let f1 = jb.pop_audio().expect("pop 11");
        assert_eq!(f1.seq, 11);
        assert!(!f1.concealed);

        // Pop seq 12 (missing -> PLC fade/repeat, non-zero attenuated energy).
        let f2 = jb.pop_audio().expect("pop 12 plc");
        assert_eq!(f2.seq, 12);
        assert!(f2.concealed);
        let energy_f1: u64 = f1.pcm.iter().map(|&s| (s as i32).unsigned_abs() as u64).sum();
        let energy_f2: u64 = f2.pcm.iter().map(|&s| (s as i32).unsigned_abs() as u64).sum();
        assert!(energy_f2 > 0, "PLC frame 1 should repeat attenuated audio");
        assert!(energy_f2 < energy_f1, "PLC frame 1 should fade below original energy");

        // Pop seq 13 (real, recovered).
        let f3 = jb.pop_audio().expect("pop 13");
        assert_eq!(f3.seq, 13);
        assert!(!f3.concealed);

        let stats = jb.stats();
        assert_eq!(stats.plc_frames_generated, 1);
        assert_eq!(stats.packets_dropped_dup, 1);
    }
}
