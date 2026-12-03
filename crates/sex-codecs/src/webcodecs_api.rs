// SPDX-License-Identifier: GPL-3.0-only
//! W3C WebCodecs state machine (`VideoDecoder`, `AudioDecoder`).
//!
//! Pure `#![no_std]` + `alloc` implementation enforcing W3C WebCodecs lifecycle
//! semantics:
//! - [`CodecState`] transitions (`Unconfigured` -> `Configured` -> `Closed`)
//! - Keyframe-first enforcement after `configure()`, `reset()`, and `flush()`
//! - Bounded decode queue backpressure (`decode_queue_size` vs `max_decode_queue_size`)
//! - Configurable PTS reordering window for B-frame video streams
//! - Deterministic `flush()`, `reset()`, and `close()` lifecycle management

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::mp4_fmp4_demux::MediaSample;

/// Default bounded decode queue capacity for backpressure control.
pub const DEFAULT_MAX_DECODE_QUEUE_SIZE: usize = 16;

/// Maximum permitted B-frame PTS reorder window depth.
pub const MAX_REORDER_WINDOW: usize = 64;

/// Maximum permitted video coded dimension (width or height).
pub const MAX_VIDEO_DIMENSION: u32 = 16_384;

/// W3C WebCodecs `CodecState`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodecState {
    /// Decoder has not been configured or was reset.
    Unconfigured,
    /// Decoder is configured and ready to accept encoded chunks.
    Configured,
    /// Decoder is permanently closed and cannot be reconfigured.
    Closed,
}

/// Errors returned by WebCodecs decoders.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WebCodecsError {
    /// Operation is invalid in the current [`CodecState`].
    InvalidState,
    /// Codec string is unrecognized or unsupported.
    UnsupportedCodec,
    /// Configuration parameters are invalid (e.g., zero dimensions or bad limits).
    InvalidConfig(&'static str),
    /// A keyframe chunk is required after `configure()`, `reset()`, or `flush()`.
    KeyFrameRequired,
    /// Decode queue is full (`decode_queue_size >= max_decode_queue_size`).
    QueueFull,
    /// Encoded chunk payload is empty.
    EmptyChunk,
    /// Underlying decode step failed.
    DecodeError(&'static str),
}

impl fmt::Display for WebCodecsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidState => write!(f, "invalid codec state for operation"),
            Self::UnsupportedCodec => write!(f, "unsupported codec string"),
            Self::InvalidConfig(msg) => write!(f, "invalid decoder config: {msg}"),
            Self::KeyFrameRequired => write!(f, "keyframe required after configure/reset/flush"),
            Self::QueueFull => write!(f, "decode queue full (backpressure)"),
            Self::EmptyChunk => write!(f, "encoded chunk has empty payload"),
            Self::DecodeError(msg) => write!(f, "decode error: {msg}"),
        }
    }
}

impl core::error::Error for WebCodecsError {}

/// Chunk type for [`EncodedVideoChunk`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EncodedVideoChunkType {
    /// Random-access keyframe (IDR / sync sample).
    Key,
    /// Inter-predicted frame (P-frame or B-frame).
    Delta,
}

/// W3C WebCodecs `EncodedVideoChunk`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EncodedVideoChunk {
    /// Whether this chunk is a keyframe or delta frame.
    pub chunk_type: EncodedVideoChunkType,
    /// Presentation timestamp in microseconds.
    pub timestamp_us: i64,
    /// Optional frame duration in microseconds.
    pub duration_us: Option<u64>,
    /// Encoded bitstream bytes.
    pub data: Vec<u8>,
}

impl EncodedVideoChunk {
    /// Converts a demuxed [`MediaSample`] into an [`EncodedVideoChunk`].
    pub fn from_media_sample(sample: &MediaSample) -> Self {
        Self {
            chunk_type: if sample.is_keyframe {
                EncodedVideoChunkType::Key
            } else {
                EncodedVideoChunkType::Delta
            },
            timestamp_us: sample.pts_us(),
            duration_us: Some(sample.duration_us()),
            data: sample.data.clone(),
        }
    }
}

/// Pixel format of a decoded [`VideoFrame`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VideoPixelFormat {
    /// SexOS canonical 32-bit `0xAARRGGBB` straight alpha.
    Argb32,
    /// Planar 4:2:0 YCbCr.
    I420,
    /// Semi-planar 4:2:0 Y + interleaved UV.
    Nv12,
}

/// W3C WebCodecs `VideoFrame`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VideoFrame {
    /// Presentation timestamp in microseconds.
    pub timestamp_us: i64,
    /// Optional duration in microseconds.
    pub duration_us: Option<u64>,
    /// Coded width in pixels.
    pub coded_width: u32,
    /// Coded height in pixels.
    pub coded_height: u32,
    /// Display width in pixels.
    pub display_width: u32,
    /// Display height in pixels.
    pub display_height: u32,
    /// Pixel format of `data`.
    pub format: VideoPixelFormat,
    /// True if decoded from a keyframe chunk.
    pub is_keyframe: bool,
    /// Decoded frame payload bytes.
    pub data: Vec<u8>,
    closed: bool,
}

impl VideoFrame {
    /// Releases frame pixel storage and marks the frame closed.
    pub fn close(&mut self) {
        self.data.clear();
        self.data.shrink_to_fit();
        self.closed = true;
    }

    /// Returns true if [`VideoFrame::close`] has been called.
    #[inline]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }
}

/// W3C WebCodecs `VideoDecoderConfig`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VideoDecoderConfig {
    /// RFC 6381 / WebCodecs codec string (e.g. `"av01.0.04M.08"`, `"vp09.00.10.08"`, `"avc1.64001f"`, `"hev1.1.6.L93.B0"`).
    pub codec: String,
    /// Coded frame width in pixels.
    pub coded_width: u32,
    /// Coded frame height in pixels.
    pub coded_height: u32,
    /// Optional display aspect width override.
    pub display_aspect_width: Option<u32>,
    /// Optional display aspect height override.
    pub display_aspect_height: Option<u32>,
    /// Optional codec-specific extradata (`av1C`, `avcC`, `hvcC`, `vpcC`).
    pub description: Option<Vec<u8>>,
    /// Number of decoded frames buffered for B-frame PTS reordering (`0` disables reordering).
    pub reorder_window: usize,
    /// Maximum queued undecoded chunks before `decode()` returns [`WebCodecsError::QueueFull`].
    pub max_decode_queue_size: usize,
}

impl VideoDecoderConfig {
    /// Creates a config with default queue capacity and `reorder_window = 0`.
    pub fn new(codec: impl Into<String>, coded_width: u32, coded_height: u32) -> Self {
        Self {
            codec: codec.into(),
            coded_width,
            coded_height,
            display_aspect_width: None,
            display_aspect_height: None,
            description: None,
            reorder_window: 0,
            max_decode_queue_size: DEFAULT_MAX_DECODE_QUEUE_SIZE,
        }
    }
}

struct ReorderEntry {
    frame: VideoFrame,
    decode_seq: u64,
}

/// W3C WebCodecs `VideoDecoder` state machine.
pub struct VideoDecoder {
    state: CodecState,
    config: Option<VideoDecoderConfig>,
    needs_keyframe: bool,
    decode_queue: VecDeque<EncodedVideoChunk>,
    reorder_buffer: Vec<ReorderEntry>,
    ready_frames: VecDeque<VideoFrame>,
    next_decode_seq: u64,
}

impl Default for VideoDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoDecoder {
    /// Creates a new [`VideoDecoder`] in [`CodecState::Unconfigured`].
    pub fn new() -> Self {
        Self {
            state: CodecState::Unconfigured,
            config: None,
            needs_keyframe: true,
            decode_queue: VecDeque::new(),
            reorder_buffer: Vec::new(),
            ready_frames: VecDeque::new(),
            next_decode_seq: 0,
        }
    }

    /// Returns the current [`CodecState`].
    #[inline]
    pub const fn state(&self) -> CodecState {
        self.state
    }

    /// Returns the active [`VideoDecoderConfig`], if configured.
    pub fn config(&self) -> Option<&VideoDecoderConfig> {
        self.config.as_ref()
    }

    /// Number of encoded chunks currently queued for decoding (`decodeQueueSize`).
    #[inline]
    pub fn decode_queue_size(&self) -> usize {
        self.decode_queue.len()
    }

    /// Active maximum decode queue depth (`0` when unconfigured/closed).
    pub fn max_decode_queue_size(&self) -> usize {
        self.config
            .as_ref()
            .map(|c| c.max_decode_queue_size)
            .unwrap_or(0)
    }

    /// True if the next chunk submitted to [`VideoDecoder::decode`] must be a keyframe.
    #[inline]
    pub const fn needs_keyframe(&self) -> bool {
        self.needs_keyframe
    }

    /// Number of decoded frames currently held inside the PTS reorder window.
    #[inline]
    pub fn reorder_buffered_count(&self) -> usize {
        self.reorder_buffer.len()
    }

    /// Number of presentation-ordered frames ready to pop.
    #[inline]
    pub fn ready_frame_count(&self) -> usize {
        self.ready_frames.len()
    }

    /// Configures or reconfigures the decoder.
    ///
    /// Fails with [`WebCodecsError::InvalidState`] if the decoder is [`CodecState::Closed`].
    /// After a successful `configure()`, the next `decode()` requires a keyframe.
    pub fn configure(&mut self, config: VideoDecoderConfig) -> Result<(), WebCodecsError> {
        if self.state == CodecState::Closed {
            return Err(WebCodecsError::InvalidState);
        }
        validate_video_config(&config)?;
        self.decode_queue.clear();
        self.reorder_buffer.clear();
        self.ready_frames.clear();
        self.config = Some(config);
        self.state = CodecState::Configured;
        self.needs_keyframe = true;
        Ok(())
    }

    /// Enqueues an encoded video chunk for decoding.
    ///
    /// Enforces:
    /// - `state == CodecState::Configured`
    /// - non-empty chunk data
    /// - keyframe-first after `configure()`, `reset()`, or `flush()`
    /// - bounded queue backpressure (`decode_queue_size < max_decode_queue_size`)
    pub fn decode(&mut self, chunk: EncodedVideoChunk) -> Result<(), WebCodecsError> {
        if self.state != CodecState::Configured {
            return Err(WebCodecsError::InvalidState);
        }
        if chunk.data.is_empty() {
            return Err(WebCodecsError::EmptyChunk);
        }
        if self.needs_keyframe && chunk.chunk_type != EncodedVideoChunkType::Key {
            return Err(WebCodecsError::KeyFrameRequired);
        }
        let max_q = self.max_decode_queue_size();
        if self.decode_queue.len() >= max_q {
            return Err(WebCodecsError::QueueFull);
        }

        self.needs_keyframe = false;
        self.decode_queue.push_back(chunk);
        Ok(())
    }

    /// Decodes a single queued chunk into the PTS reorder window.
    ///
    /// If the reorder window exceeds `config.reorder_window`, emits and returns
    /// the lowest-PTS [`VideoFrame`].
    pub fn step(&mut self) -> Result<Option<VideoFrame>, WebCodecsError> {
        if self.state != CodecState::Configured {
            return Err(WebCodecsError::InvalidState);
        }
        let Some(chunk) = self.decode_queue.pop_front() else {
            return Ok(self.ready_frames.pop_front());
        };
        let cfg = self.config.as_ref().ok_or(WebCodecsError::InvalidState)?;
        let frame = decode_video_chunk_to_frame(cfg, chunk);
        let reorder_window = cfg.reorder_window;

        let seq = self.next_decode_seq;
        self.next_decode_seq = self.next_decode_seq.wrapping_add(1);
        insert_reordered(&mut self.reorder_buffer, ReorderEntry { frame, decode_seq: seq });

        if self.reorder_buffer.len() > reorder_window {
            let emitted = self.reorder_buffer.remove(0).frame;
            self.ready_frames.push_back(emitted);
        }

        Ok(self.ready_frames.pop_front())
    }

    /// Processes all currently queued chunks through the PTS reorder window and
    /// returns all presentation-ordered frames ready so far.
    pub fn decode_pending(&mut self) -> Result<Vec<VideoFrame>, WebCodecsError> {
        if self.state != CodecState::Configured {
            return Err(WebCodecsError::InvalidState);
        }
        let mut out = Vec::new();
        while !self.decode_queue.is_empty() {
            if let Some(frame) = self.step()? {
                out.push(frame);
            }
        }
        while let Some(frame) = self.ready_frames.pop_front() {
            out.push(frame);
        }
        Ok(out)
    }

    /// Pops the next ready presentation-ordered frame, if any.
    pub fn pop_frame(&mut self) -> Option<VideoFrame> {
        self.ready_frames.pop_front()
    }

    /// Drains all currently ready frames.
    pub fn drain_frames(&mut self) -> Vec<VideoFrame> {
        self.ready_frames.drain(..).collect()
    }

    /// Completes all queued decodes, drains the PTS reorder window in ascending
    /// PTS order, and requires a keyframe on the next `decode()`.
    pub fn flush(&mut self) -> Result<Vec<VideoFrame>, WebCodecsError> {
        if self.state != CodecState::Configured {
            return Err(WebCodecsError::InvalidState);
        }
        let mut out = self.decode_pending()?;
        for entry in self.reorder_buffer.drain(..) {
            out.push(entry.frame);
        }
        self.needs_keyframe = true;
        Ok(out)
    }

    /// Aborts all pending work and returns the decoder to [`CodecState::Unconfigured`].
    pub fn reset(&mut self) -> Result<(), WebCodecsError> {
        if self.state == CodecState::Closed {
            return Err(WebCodecsError::InvalidState);
        }
        self.decode_queue.clear();
        self.reorder_buffer.clear();
        self.ready_frames.clear();
        self.config = None;
        self.state = CodecState::Unconfigured;
        self.needs_keyframe = true;
        Ok(())
    }

    /// Permanently closes the decoder and releases all queued buffers.
    pub fn close(&mut self) {
        self.decode_queue.clear();
        self.reorder_buffer.clear();
        self.ready_frames.clear();
        self.config = None;
        self.state = CodecState::Closed;
        self.needs_keyframe = true;
    }
}

fn validate_video_config(cfg: &VideoDecoderConfig) -> Result<(), WebCodecsError> {
    if !is_supported_video_codec(&cfg.codec) {
        return Err(WebCodecsError::UnsupportedCodec);
    }
    if cfg.coded_width == 0 || cfg.coded_height == 0 {
        return Err(WebCodecsError::InvalidConfig("zero coded dimensions"));
    }
    if cfg.coded_width > MAX_VIDEO_DIMENSION || cfg.coded_height > MAX_VIDEO_DIMENSION {
        return Err(WebCodecsError::InvalidConfig("coded dimensions exceed limit"));
    }
    if cfg.max_decode_queue_size == 0 {
        return Err(WebCodecsError::InvalidConfig("max_decode_queue_size must be > 0"));
    }
    if cfg.reorder_window > MAX_REORDER_WINDOW {
        return Err(WebCodecsError::InvalidConfig("reorder_window exceeds limit"));
    }
    Ok(())
}

/// Checks whether a WebCodecs video codec string prefix is supported.
pub fn is_supported_video_codec(codec: &str) -> bool {
    let prefix = codec.split('.').next().unwrap_or("");
    matches!(prefix, "av01" | "vp09" | "avc1" | "hev1" | "hvc1")
}

fn decode_video_chunk_to_frame(cfg: &VideoDecoderConfig, chunk: EncodedVideoChunk) -> VideoFrame {
    VideoFrame {
        timestamp_us: chunk.timestamp_us,
        duration_us: chunk.duration_us,
        coded_width: cfg.coded_width,
        coded_height: cfg.coded_height,
        display_width: cfg.display_aspect_width.unwrap_or(cfg.coded_width),
        display_height: cfg.display_aspect_height.unwrap_or(cfg.coded_height),
        format: VideoPixelFormat::Argb32,
        is_keyframe: chunk.chunk_type == EncodedVideoChunkType::Key,
        data: chunk.data,
        closed: false,
    }
}

fn insert_reordered(buf: &mut Vec<ReorderEntry>, entry: ReorderEntry) {
    let pos = buf
        .binary_search_by(|existing| {
            existing
                .frame
                .timestamp_us
                .cmp(&entry.frame.timestamp_us)
                .then_with(|| existing.decode_seq.cmp(&entry.decode_seq))
        })
        .unwrap_or_else(|i| i);
    buf.insert(pos, entry);
}

/// Chunk type for [`EncodedAudioChunk`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EncodedAudioChunkType {
    /// Random-access audio keyframe.
    Key,
    /// Inter-dependent audio frame.
    Delta,
}

/// W3C WebCodecs `EncodedAudioChunk`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EncodedAudioChunk {
    /// Keyframe vs delta chunk classification.
    pub chunk_type: EncodedAudioChunkType,
    /// Presentation timestamp in microseconds.
    pub timestamp_us: i64,
    /// Optional duration in microseconds.
    pub duration_us: Option<u64>,
    /// Encoded audio packet bytes.
    pub data: Vec<u8>,
}

impl EncodedAudioChunk {
    /// Converts a demuxed [`MediaSample`] into an [`EncodedAudioChunk`].
    pub fn from_media_sample(sample: &MediaSample) -> Self {
        Self {
            chunk_type: if sample.is_keyframe {
                EncodedAudioChunkType::Key
            } else {
                EncodedAudioChunkType::Delta
            },
            timestamp_us: sample.pts_us(),
            duration_us: Some(sample.duration_us()),
            data: sample.data.clone(),
        }
    }
}

/// Sample layout of decoded [`AudioData`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioSampleFormat {
    /// 32-bit float planar (`f32-planar`).
    F32Planar,
    /// 16-bit signed integer interleaved (`s16`).
    S16Interleaved,
}

/// W3C WebCodecs `AudioDecoderConfig`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AudioDecoderConfig {
    /// Codec string (e.g. `"opus"`, `"Opus"`, `"mp4a.40.2"`, `"flac"`).
    pub codec: String,
    /// Audio sample rate in Hz (e.g. `48_000`).
    pub sample_rate: u32,
    /// Number of channels (e.g. `1` or `2`).
    pub number_of_channels: u16,
    /// Optional codec-specific extradata (`esds`, `dOps`).
    pub description: Option<Vec<u8>>,
    /// Maximum queued undecoded chunks before `decode()` returns [`WebCodecsError::QueueFull`].
    pub max_decode_queue_size: usize,
}

impl AudioDecoderConfig {
    /// Creates an audio decoder config with default queue capacity.
    pub fn new(codec: impl Into<String>, sample_rate: u32, number_of_channels: u16) -> Self {
        Self {
            codec: codec.into(),
            sample_rate,
            number_of_channels,
            description: None,
            max_decode_queue_size: DEFAULT_MAX_DECODE_QUEUE_SIZE,
        }
    }
}

/// W3C WebCodecs `AudioData`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AudioData {
    /// Presentation timestamp in microseconds.
    pub timestamp_us: i64,
    /// Optional duration in microseconds.
    pub duration_us: Option<u64>,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count.
    pub number_of_channels: u16,
    /// Decoded sample frame count.
    pub number_of_frames: usize,
    /// Audio sample layout.
    pub format: AudioSampleFormat,
    /// Decoded sample bytes.
    pub data: Vec<u8>,
    closed: bool,
}

impl AudioData {
    /// Releases audio sample storage and marks this `AudioData` closed.
    pub fn close(&mut self) {
        self.data.clear();
        self.data.shrink_to_fit();
        self.closed = true;
    }

    /// Returns true if [`AudioData::close`] has been called.
    #[inline]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }
}

/// W3C WebCodecs `AudioDecoder` state machine.
pub struct AudioDecoder {
    state: CodecState,
    config: Option<AudioDecoderConfig>,
    needs_keyframe: bool,
    decode_queue: VecDeque<EncodedAudioChunk>,
    ready_audio: VecDeque<AudioData>,
    opus_timing: Option<crate::opus_frame_decode::OpusTimingCalculator>,
}

impl Default for AudioDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioDecoder {
    /// Creates a new [`AudioDecoder`] in [`CodecState::Unconfigured`].
    pub fn new() -> Self {
        Self {
            state: CodecState::Unconfigured,
            config: None,
            needs_keyframe: true,
            decode_queue: VecDeque::new(),
            ready_audio: VecDeque::new(),
            opus_timing: None,
        }
    }

    /// Returns the current [`CodecState`].
    #[inline]
    pub const fn state(&self) -> CodecState {
        self.state
    }

    /// Returns the active [`AudioDecoderConfig`], if configured.
    pub fn config(&self) -> Option<&AudioDecoderConfig> {
        self.config.as_ref()
    }

    /// Number of encoded audio chunks queued for decoding (`decodeQueueSize`).
    #[inline]
    pub fn decode_queue_size(&self) -> usize {
        self.decode_queue.len()
    }

    /// Active maximum decode queue depth (`0` when unconfigured/closed).
    pub fn max_decode_queue_size(&self) -> usize {
        self.config
            .as_ref()
            .map(|c| c.max_decode_queue_size)
            .unwrap_or(0)
    }

    /// True if the next chunk submitted to [`AudioDecoder::decode`] must be a keyframe.
    #[inline]
    pub const fn needs_keyframe(&self) -> bool {
        self.needs_keyframe
    }

    /// Configures or reconfigures the audio decoder.
    pub fn configure(&mut self, config: AudioDecoderConfig) -> Result<(), WebCodecsError> {
        if self.state == CodecState::Closed {
            return Err(WebCodecsError::InvalidState);
        }
        validate_audio_config(&config)?;

        let opus_timing = if is_opus_codec(&config.codec) {
            let pre_skip = match config.description.as_deref() {
                Some(desc) if desc.starts_with(b"OpusHead") => {
                    let head = crate::opus_frame_decode::parse_opus_head(desc)
                        .map_err(|_| WebCodecsError::InvalidConfig("invalid OpusHead description"))?;
                    head.pre_skip
                }
                _ => 0,
            };
            Some(crate::opus_frame_decode::OpusTimingCalculator::new(
                pre_skip,
                config.sample_rate,
            ))
        } else {
            None
        };

        self.decode_queue.clear();
        self.ready_audio.clear();
        self.config = Some(config);
        self.opus_timing = opus_timing;
        self.state = CodecState::Configured;
        self.needs_keyframe = true;
        Ok(())
    }

    /// Enqueues an encoded audio chunk with keyframe-first and backpressure checks.
    pub fn decode(&mut self, chunk: EncodedAudioChunk) -> Result<(), WebCodecsError> {
        if self.state != CodecState::Configured {
            return Err(WebCodecsError::InvalidState);
        }
        if chunk.data.is_empty() {
            return Err(WebCodecsError::EmptyChunk);
        }
        if self.needs_keyframe && chunk.chunk_type != EncodedAudioChunkType::Key {
            return Err(WebCodecsError::KeyFrameRequired);
        }
        let max_q = self.max_decode_queue_size();
        if self.decode_queue.len() >= max_q {
            return Err(WebCodecsError::QueueFull);
        }

        self.needs_keyframe = false;
        self.decode_queue.push_back(chunk);
        Ok(())
    }

    /// Decodes one queued audio chunk.
    pub fn step(&mut self) -> Result<Option<AudioData>, WebCodecsError> {
        if self.state != CodecState::Configured {
            return Err(WebCodecsError::InvalidState);
        }
        let Some(chunk) = self.decode_queue.pop_front() else {
            return Ok(self.ready_audio.pop_front());
        };
        let cfg = self.config.as_ref().ok_or(WebCodecsError::InvalidState)?;
        let (number_of_frames, duration_us) = if let Some(ref mut timing) = self.opus_timing {
            let pkt = crate::opus_frame_decode::parse_opus_packet(&chunk.data)
                .map_err(|_| WebCodecsError::DecodeError("malformed Opus packet"))?;
            let frame_timing = timing
                .advance_packet(&pkt)
                .map_err(|_| WebCodecsError::DecodeError("Opus timing overflow"))?;
            (
                frame_timing.emitted_pcm_frames,
                chunk.duration_us.or(Some(frame_timing.duration_us)),
            )
        } else {
            let channels = usize::from(cfg.number_of_channels.max(1));
            (chunk.data.len() / (channels * 2), chunk.duration_us)
        };
        let audio = AudioData {
            timestamp_us: chunk.timestamp_us,
            duration_us,
            sample_rate: cfg.sample_rate,
            number_of_channels: cfg.number_of_channels,
            number_of_frames,
            format: AudioSampleFormat::S16Interleaved,
            data: chunk.data,
            closed: false,
        };
        self.ready_audio.push_back(audio);
        Ok(self.ready_audio.pop_front())
    }

    /// Decodes and drains all queued audio chunks, requiring a keyframe next.
    pub fn flush(&mut self) -> Result<Vec<AudioData>, WebCodecsError> {
        if self.state != CodecState::Configured {
            return Err(WebCodecsError::InvalidState);
        }
        let mut out = Vec::new();
        while !self.decode_queue.is_empty() {
            if let Some(a) = self.step()? {
                out.push(a);
            }
        }
        while let Some(a) = self.ready_audio.pop_front() {
            out.push(a);
        }
        self.needs_keyframe = true;
        Ok(out)
    }

    /// Aborts pending decodes and transitions to [`CodecState::Unconfigured`].
    pub fn reset(&mut self) -> Result<(), WebCodecsError> {
        if self.state == CodecState::Closed {
            return Err(WebCodecsError::InvalidState);
        }
        self.decode_queue.clear();
        self.ready_audio.clear();
        self.config = None;
        self.opus_timing = None;
        self.state = CodecState::Unconfigured;
        self.needs_keyframe = true;
        Ok(())
    }

    /// Permanently closes the audio decoder and frees queued buffers.
    pub fn close(&mut self) {
        self.decode_queue.clear();
        self.ready_audio.clear();
        self.config = None;
        self.opus_timing = None;
        self.state = CodecState::Closed;
        self.needs_keyframe = true;
    }
}

fn is_opus_codec(codec: &str) -> bool {
    let prefix = codec.split('.').next().unwrap_or("");
    matches!(prefix, "opus" | "Opus")
}

fn validate_audio_config(cfg: &AudioDecoderConfig) -> Result<(), WebCodecsError> {
    if !is_supported_audio_codec(&cfg.codec) {
        return Err(WebCodecsError::UnsupportedCodec);
    }
    if cfg.sample_rate == 0 || cfg.sample_rate > 384_000 {
        return Err(WebCodecsError::InvalidConfig("invalid sample_rate"));
    }
    if cfg.number_of_channels == 0 || cfg.number_of_channels > 16 {
        return Err(WebCodecsError::InvalidConfig("invalid number_of_channels"));
    }
    if cfg.max_decode_queue_size == 0 {
        return Err(WebCodecsError::InvalidConfig("max_decode_queue_size must be > 0"));
    }
    Ok(())
}

/// Checks whether a WebCodecs audio codec string prefix is supported.
pub fn is_supported_audio_codec(codec: &str) -> bool {
    let prefix = codec.split('.').next().unwrap_or("");
    matches!(prefix, "mp4a" | "opus" | "Opus" | "flac" | "mp3")
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn video_chunk(chunk_type: EncodedVideoChunkType, pts_us: i64, tag: u8) -> EncodedVideoChunk {
        EncodedVideoChunk {
            chunk_type,
            timestamp_us: pts_us,
            duration_us: Some(33_333),
            data: vec![tag; 16],
        }
    }

    #[test]
    fn keyframe_first_enforced_after_configure_flush_and_reset() {
        let mut dec = VideoDecoder::new();
        assert_eq!(dec.state(), CodecState::Unconfigured);
        assert_eq!(
            dec.decode(video_chunk(EncodedVideoChunkType::Key, 0, 1)),
            Err(WebCodecsError::InvalidState)
        );

        let cfg = VideoDecoderConfig::new("av01.0.04M.08", 1920, 1080);
        dec.configure(cfg.clone()).expect("configure");
        assert_eq!(dec.state(), CodecState::Configured);
        assert!(dec.needs_keyframe());

        // Delta before keyframe rejected
        assert_eq!(
            dec.decode(video_chunk(EncodedVideoChunkType::Delta, 33_333, 2)),
            Err(WebCodecsError::KeyFrameRequired)
        );
        assert_eq!(dec.decode_queue_size(), 0);

        // Keyframe accepted, followed by delta
        dec.decode(video_chunk(EncodedVideoChunkType::Key, 0, 1))
            .expect("keyframe ok");
        dec.decode(video_chunk(EncodedVideoChunkType::Delta, 33_333, 2))
            .expect("delta ok");
        assert_eq!(dec.decode_queue_size(), 2);

        // Flush emits both frames and re-arms keyframe requirement
        let frames = dec.flush().expect("flush ok");
        assert_eq!(frames.len(), 2);
        assert_eq!(dec.decode_queue_size(), 0);
        assert!(dec.needs_keyframe());
        assert_eq!(
            dec.decode(video_chunk(EncodedVideoChunkType::Delta, 66_666, 3)),
            Err(WebCodecsError::KeyFrameRequired)
        );

        // Reset returns to Unconfigured, close is permanent
        dec.reset().expect("reset ok");
        assert_eq!(dec.state(), CodecState::Unconfigured);
        dec.configure(cfg.clone()).expect("reconfigure ok");
        dec.close();
        assert_eq!(dec.state(), CodecState::Closed);
        assert_eq!(dec.configure(cfg), Err(WebCodecsError::InvalidState));
        assert_eq!(dec.reset(), Err(WebCodecsError::InvalidState));
        assert_eq!(dec.flush(), Err(WebCodecsError::InvalidState));
    }

    #[test]
    fn bframe_pts_reordering_window_and_flush() {
        let mut cfg = VideoDecoderConfig::new("avc1.64001f", 1280, 720);
        cfg.reorder_window = 2;

        let mut dec = VideoDecoder::new();
        dec.configure(cfg).expect("configure");

        // Decode order: I(0), P(90), B(30), B(60), P(180), B(120), B(150)
        let decode_order = [
            (EncodedVideoChunkType::Key, 0, 0),
            (EncodedVideoChunkType::Delta, 90_000, 3),
            (EncodedVideoChunkType::Delta, 30_000, 1),
            (EncodedVideoChunkType::Delta, 60_000, 2),
            (EncodedVideoChunkType::Delta, 180_000, 6),
            (EncodedVideoChunkType::Delta, 120_000, 4),
            (EncodedVideoChunkType::Delta, 150_000, 5),
        ];

        for (kind, pts, tag) in decode_order {
            dec.decode(video_chunk(kind, pts, tag)).expect("enqueue");
        }

        let mut emitted = dec.decode_pending().expect("decode_pending");
        // With reorder_window = 2 and 7 frames, 5 frames are emitted and 2 remain buffered.
        assert_eq!(emitted.len(), 5);
        assert_eq!(dec.reorder_buffered_count(), 2);

        let flushed = dec.flush().expect("flush");
        assert_eq!(flushed.len(), 2);
        assert_eq!(dec.reorder_buffered_count(), 0);
        emitted.extend(flushed);

        let pts_sequence: Vec<i64> = emitted.iter().map(|f| f.timestamp_us).collect();
        assert_eq!(
            pts_sequence,
            vec![0, 30_000, 60_000, 90_000, 120_000, 150_000, 180_000]
        );
    }

    #[test]
    fn bounded_decode_queue_backpressure_and_frame_close() {
        let mut cfg = VideoDecoderConfig::new("vp09.00.10.08", 640, 360);
        cfg.max_decode_queue_size = 2;

        let mut dec = VideoDecoder::new();
        dec.configure(cfg).expect("configure");

        dec.decode(video_chunk(EncodedVideoChunkType::Key, 0, 1))
            .expect("slot 1");
        dec.decode(video_chunk(EncodedVideoChunkType::Delta, 33_333, 2))
            .expect("slot 2");
        assert_eq!(dec.decode_queue_size(), 2);

        // Third enqueue hits backpressure limit
        assert_eq!(
            dec.decode(video_chunk(EncodedVideoChunkType::Delta, 66_666, 3)),
            Err(WebCodecsError::QueueFull)
        );

        // Stepping frees a queue slot
        let mut frame = dec.step().expect("step").expect("frame emitted");
        assert_eq!(dec.decode_queue_size(), 1);
        assert!(!frame.is_closed());
        frame.close();
        assert!(frame.is_closed());
        assert!(frame.data.is_empty());

        // Now enqueue succeeds again
        dec.decode(video_chunk(EncodedVideoChunkType::Delta, 66_666, 3))
            .expect("slot freed");
        assert_eq!(dec.decode_queue_size(), 2);
    }

    #[test]
    fn audio_decoder_lifecycle_and_backpressure() {
        let mut dec = AudioDecoder::new();
        let mut cfg = AudioDecoderConfig::new("Opus", 48_000, 2);
        cfg.max_decode_queue_size = 2;
        dec.configure(cfg).expect("configure audio");

        // Keyframe required first
        assert_eq!(
            dec.decode(EncodedAudioChunk {
                chunk_type: EncodedAudioChunkType::Delta,
                timestamp_us: 0,
                duration_us: Some(20_000),
                data: vec![1, 2, 3, 4],
            }),
            Err(WebCodecsError::KeyFrameRequired)
        );

        dec.decode(EncodedAudioChunk {
            chunk_type: EncodedAudioChunkType::Key,
            timestamp_us: 0,
            duration_us: Some(20_000),
            data: vec![0u8; 32],
        })
        .expect("audio key");
        dec.decode(EncodedAudioChunk {
            chunk_type: EncodedAudioChunkType::Delta,
            timestamp_us: 20_000,
            duration_us: Some(20_000),
            data: vec![0u8; 32],
        })
        .expect("audio delta");
        assert_eq!(
            dec.decode(EncodedAudioChunk {
                chunk_type: EncodedAudioChunkType::Delta,
                timestamp_us: 40_000,
                duration_us: Some(20_000),
                data: vec![0u8; 32],
            }),
            Err(WebCodecsError::QueueFull)
        );

        let mut flushed = dec.flush().expect("flush audio");
        assert_eq!(flushed.len(), 2);
        assert_eq!(flushed[0].sample_rate, 48_000);
        assert_eq!(flushed[0].number_of_channels, 2);
        flushed[0].close();
        assert!(flushed[0].is_closed());

        dec.close();
        assert_eq!(dec.state(), CodecState::Closed);
    }

    #[test]
    fn media_sample_to_webcodecs_pipeline_with_bframe_reorder() {
        let samples = [
            MediaSample {
                track_id: 1,
                sequence_number: 1,
                dts: 0,
                pts: 0,
                duration: 3_000,
                timescale: 90_000,
                is_keyframe: true,
                data: vec![0xAA; 12],
            },
            MediaSample {
                track_id: 1,
                sequence_number: 1,
                dts: 3_000,
                pts: 9_000,
                duration: 3_000,
                timescale: 90_000,
                is_keyframe: false,
                data: vec![0xBB; 12],
            },
            MediaSample {
                track_id: 1,
                sequence_number: 1,
                dts: 6_000,
                pts: 3_000,
                duration: 3_000,
                timescale: 90_000,
                is_keyframe: false,
                data: vec![0xCC; 12],
            },
            MediaSample {
                track_id: 1,
                sequence_number: 1,
                dts: 9_000,
                pts: 6_000,
                duration: 3_000,
                timescale: 90_000,
                is_keyframe: false,
                data: vec![0xDD; 12],
            },
        ];

        let mut cfg = VideoDecoderConfig::new("hev1.1.6.L93.B0", 1920, 1080);
        cfg.reorder_window = 2;
        let mut dec = VideoDecoder::new();
        dec.configure(cfg).expect("configure");

        for s in &samples {
            dec.decode(EncodedVideoChunk::from_media_sample(s))
                .expect("enqueue");
        }
        let frames = dec.flush().expect("flush");
        let pts_us: Vec<i64> = frames.iter().map(|f| f.timestamp_us).collect();
        assert_eq!(pts_us, vec![0, 33_333, 66_666, 100_000]);
        assert!(frames[0].is_keyframe);
        assert!(!frames[1].is_keyframe);
    }
}
