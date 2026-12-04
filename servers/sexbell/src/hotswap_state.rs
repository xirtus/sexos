// SPDX-License-Identifier: GPL-3.0-only
//! `SexBell` Glitchless Q15 Live Hotswap State Capsule.
//!
//! Pure integer / Q15 fixed-point, `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`,
//! zero external dependencies (`+soft-float` safe).
//!
//! Captures and restores active `SexBell` audio state across a live `sexbell`
//! binary hotswap with:
//! - **Zero audible clicks/pops**: preserves per-stream volume (Q15), mute,
//!   48 kHz sample rate, owner PD, and the last `32` Q15 tail samples so the
//!   hydrated instance applies a linear Q15 crossfade splice
//!   ([`apply_hotswap_crossfade_q15`] / [`CrossfadeSpliceQ15`]) eliminating DC
//!   step pops at the swap boundary.
//! - **Fail-Closed Hardware Collar Mic Shutter**: preserves `shutter_engaged`
//!   and `hardware_locked` across valid hotswaps, and strictly defaults to
//!   `shutter_engaged = true` (bit-exact zero silence) whenever a capsule is
//!   missing, truncated, malformed, or fails SHA-256 verification.
//! - **Deterministic SHA-256 Capsule Integrity**: built-in FIPS 180-4 SHA-256
//!   over canonical little-endian capsule encoding with constant-time digest
//!   comparison.
//!
//! Compiles both inside `servers/sexbell` (`#![no_std]` + `alloc`) and
//! standalone on the host via `rustc --edition=2021 --test -D warnings`.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

/// Four-byte magic identifying a `SexBell` live hotswap state capsule (`"SBHS"`).
pub const HOTSWAP_CAPSULE_MAGIC: [u8; 4] = *b"SBHS";

/// Wire/schema version of [`BellHotswapCapsule`].
pub const HOTSWAP_CAPSULE_VERSION: u16 = 1;

/// Default audio sample rate in Hz (48 kHz).
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 48_000;

/// Unity gain in Q15 fixed-point (`1 << 15 = 32_768`).
pub const Q15_ONE: i32 = 32_768;

/// Fractional bit shift for Q15 fixed-point arithmetic.
pub const Q15_SHIFT: u32 = 15;

/// Half-LSB rounding bias for Q15 arithmetic.
const Q15_HALF: i64 = (Q15_ONE as i64) / 2;

/// Number of preserved Q15 tail samples per active stream for glitchless
/// linear crossfade splicing across a live hotswap.
pub const CROSSFADE_TAIL_SAMPLES: usize = 32;

/// Upper bound on active audio streams serialized into a single hotswap capsule.
pub const MAX_PRESERVED_STREAMS: usize = 64;

/// Fixed byte length of a serialized [`PreservedAudioStream`] record:
/// `stream_id(4) + owner_pd(4) + volume_q15(2) + muted(1) + sample_rate_hz(4) + tail(32 * 2) = 79`.
const STREAM_RECORD_BYTES: usize = 4 + 4 + 2 + 1 + 4 + (CROSSFADE_TAIL_SAMPLES * 2);

/// Fixed byte length of the capsule header before stream records:
/// `magic(4) + version(2) + generation(8) + master_volume_q15(2) + active_output_device_id(4) + shutter(2) + stream_count(2) = 24`.
const CAPSULE_HEADER_BYTES: usize = 4 + 2 + 8 + 2 + 4 + 2 + 2;

/// Trailing SHA-256 digest length in bytes.
const SHA256_DIGEST_BYTES: usize = 32;

/// Errors detected while decoding or verifying a [`BellHotswapCapsule`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotswapError {
    /// Capsule header magic did not match [`HOTSWAP_CAPSULE_MAGIC`].
    InvalidMagic,
    /// Capsule schema version is unsupported by this `SexBell` build.
    UnsupportedVersion(u16),
    /// Serialized capsule ended before all declared fields were read.
    TruncatedPayload,
    /// Serialized capsule contained unexpected trailing bytes past the digest.
    TrailingBytes,
    /// Capsule declared more streams than [`MAX_PRESERVED_STREAMS`].
    TooManyStreams(usize),
    /// Boolean flag byte was neither `0` nor `1`.
    InvalidBoolEncoding,
    /// Computed SHA-256 digest did not match the capsule's embedded digest.
    DigestMismatch,
}

/// Preserved Hardware Collar Microphone Shutter state across a live hotswap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedShutterState {
    /// When `true`, the microphone shutter is engaged and all capture buffers
    /// must be overwritten with bit-exact `0` silence.
    pub shutter_engaged: bool,
    /// When `true`, the physical Hardware Collar lock is active and software
    /// is forbidden from disengaging the shutter.
    pub hardware_locked: bool,
}

impl PreservedShutterState {
    /// Fail-closed default used whenever a hotswap capsule is missing or
    /// corrupted: shutter strictly engaged and locked so zero microphone audio
    /// can leak across a failed hotswap.
    pub const FAIL_CLOSED: Self = Self {
        shutter_engaged: true,
        hardware_locked: true,
    };

    /// Construct a new shutter state snapshot.
    #[inline]
    pub const fn new(shutter_engaged: bool, hardware_locked: bool) -> Self {
        Self {
            shutter_engaged,
            hardware_locked,
        }
    }

    /// Returns `true` if software is permitted to open the shutter.
    #[inline]
    pub const fn can_software_open(&self) -> bool {
        !self.hardware_locked
    }

    /// Enforce fail-closed silence on a microphone capture buffer.
    ///
    /// When `shutter_engaged` is `true`, overwrites every sample in
    /// `capture_q15` with bit-exact `0` and returns `true`. Otherwise leaves
    /// the buffer untouched and returns `false`.
    pub fn enforce_capture_silence(&self, capture_q15: &mut [i16]) -> bool {
        if self.shutter_engaged {
            for sample in capture_q15.iter_mut() {
                *sample = 0;
            }
            true
        } else {
            false
        }
    }
}

impl Default for PreservedShutterState {
    #[inline]
    fn default() -> Self {
        Self::FAIL_CLOSED
    }
}

/// Per-stream state preserved across a live `SexBell` hotswap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedAudioStream {
    /// Unique `SexBell` stream identifier.
    pub stream_id: u32,
    /// Protection Domain (PD) owning this audio stream.
    pub owner_pd: u32,
    /// Stream gain in Q15 fixed-point (`0..=32_768`).
    pub volume_q15: u16,
    /// Whether the stream is currently muted.
    pub muted: bool,
    /// Stream sample rate in Hz (typically `48_000`).
    pub sample_rate_hz: u32,
    /// Last `32` Q15 samples emitted prior to hotswap (oldest at index `0`,
    /// most recent boundary sample at index `31`).
    pub tail_samples_q15: [i16; CROSSFADE_TAIL_SAMPLES],
}

impl PreservedAudioStream {
    /// Construct a sanitized preserved stream snapshot.
    ///
    /// Clamps `volume_q15` to `[0, Q15_ONE]` and replaces a zero sample rate
    /// with [`DEFAULT_SAMPLE_RATE_HZ`].
    #[inline]
    pub const fn new(
        stream_id: u32,
        owner_pd: u32,
        volume_q15: u16,
        muted: bool,
        sample_rate_hz: u32,
        tail_samples_q15: [i16; CROSSFADE_TAIL_SAMPLES],
    ) -> Self {
        let clamped_vol = if volume_q15 > Q15_ONE as u16 {
            Q15_ONE as u16
        } else {
            volume_q15
        };
        let rate = if sample_rate_hz == 0 {
            DEFAULT_SAMPLE_RATE_HZ
        } else {
            sample_rate_hz
        };
        Self {
            stream_id,
            owner_pd,
            volume_q15: clamped_vol,
            muted,
            sample_rate_hz: rate,
            tail_samples_q15,
        }
    }

    /// Return effective Q15 gain (`0` when muted, otherwise clamped `volume_q15`).
    #[inline]
    pub const fn effective_volume_q15(&self) -> u16 {
        if self.muted {
            0
        } else if self.volume_q15 > Q15_ONE as u16 {
            Q15_ONE as u16
        } else {
            self.volume_q15
        }
    }

    /// Return the exact final Q15 sample emitted immediately prior to hotswap.
    #[inline]
    pub const fn last_emitted_sample(&self) -> i16 {
        self.tail_samples_q15[CROSSFADE_TAIL_SAMPLES - 1]
    }

    /// Build a [`CrossfadeSpliceQ15`] initialized from this stream's 32-sample tail.
    #[inline]
    pub const fn crossfade_splice(&self) -> CrossfadeSpliceQ15 {
        CrossfadeSpliceQ15::new(self.tail_samples_q15)
    }

    /// Return a sanitized copy with volume clamped and sample rate non-zero.
    #[inline]
    pub const fn sanitized(self) -> Self {
        Self::new(
            self.stream_id,
            self.owner_pd,
            self.volume_q15,
            self.muted,
            self.sample_rate_hz,
            self.tail_samples_q15,
        )
    }
}

/// Pure-integer Q15 linear crossfade blend between `old_sample` and `new_sample`.
///
/// `alpha_q15` is clamped to `[0, Q15_ONE]`:
/// - `alpha_q15 == 0` yields `old_sample`
/// - `alpha_q15 == Q15_ONE` yields `new_sample`
///
/// Uses `i64` intermediate arithmetic with symmetric half-LSB rounding and
/// saturating clamp to `[i16::MIN, i16::MAX]` so overflow is impossible.
#[inline]
pub const fn blend_q15(old_sample: i16, new_sample: i16, alpha_q15: i32) -> i16 {
    let a = if alpha_q15 < 0 {
        0i64
    } else if alpha_q15 > Q15_ONE {
        Q15_ONE as i64
    } else {
        alpha_q15 as i64
    };
    let one_minus = (Q15_ONE as i64) - a;
    let prod = (old_sample as i64) * one_minus + (new_sample as i64) * a;
    let rounded = if prod >= 0 {
        (prod + Q15_HALF) >> Q15_SHIFT
    } else {
        -((-prod + Q15_HALF) >> Q15_SHIFT)
    };
    if rounded > i16::MAX as i64 {
        i16::MAX
    } else if rounded < i16::MIN as i64 {
        i16::MIN
    } else {
        rounded as i16
    }
}

/// Stateful Q15 linear crossfade splicer that smoothly bridges the last `32`
/// pre-hotswap tail samples into the first post-hotswap audio buffer(s),
/// eliminating DC step discontinuities and audible clicks/pops.
///
/// Supports both single-buffer splicing (via [`apply_hotswap_crossfade_q15`])
/// and incremental multi-chunk splicing if post-hotswap DMA periods are smaller
/// than `32` samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrossfadeSpliceQ15 {
    tail_samples_q15: [i16; CROSSFADE_TAIL_SAMPLES],
    position: usize,
    length: usize,
}

impl CrossfadeSpliceQ15 {
    /// Construct a 32-sample linear crossfade splicer from a preserved tail.
    #[inline]
    pub const fn new(tail_samples_q15: [i16; CROSSFADE_TAIL_SAMPLES]) -> Self {
        Self {
            tail_samples_q15,
            position: 0,
            length: CROSSFADE_TAIL_SAMPLES,
        }
    }

    /// Construct a linear crossfade splicer with a custom length in
    /// `1..=CROSSFADE_TAIL_SAMPLES`.
    #[inline]
    pub const fn with_length(
        tail_samples_q15: [i16; CROSSFADE_TAIL_SAMPLES],
        length: usize,
    ) -> Self {
        let clamped_len = if length == 0 {
            1
        } else if length > CROSSFADE_TAIL_SAMPLES {
            CROSSFADE_TAIL_SAMPLES
        } else {
            length
        };
        Self {
            tail_samples_q15,
            position: 0,
            length: clamped_len,
        }
    }

    /// Number of crossfade samples remaining before splice completes.
    #[inline]
    pub const fn remaining(&self) -> usize {
        self.length.saturating_sub(self.position)
    }

    /// Returns `true` once all crossfade samples have been spliced.
    #[inline]
    pub const fn is_complete(&self) -> bool {
        self.position >= self.length
    }

    /// Apply the linear Q15 crossfade splice in-place to `new_samples`.
    ///
    /// At step `k in 0..length`, uses reflected tail sample
    /// `tail[CROSSFADE_TAIL_SAMPLES - 1 - k]` (anchoring exact continuity at
    /// the boundary sample `tail[31]`) and linear Q15 weight
    /// `alpha_q15 = ((k + 1) * Q15_ONE) / (length + 1)`.
    ///
    /// Returns the number of samples modified in `new_samples`.
    pub fn apply_in_place(&mut self, new_samples: &mut [i16]) -> usize {
        let rem = self.remaining();
        let count = if new_samples.len() < rem {
            new_samples.len()
        } else {
            rem
        };
        let denom = (self.length + 1) as i64;
        let mut i = 0usize;
        while i < count {
            let k = self.position + i;
            let alpha_q15 = ((((k + 1) as i64) * (Q15_ONE as i64)) / denom) as i32;
            let tail_idx = CROSSFADE_TAIL_SAMPLES - 1 - k;
            let old_s = self.tail_samples_q15[tail_idx];
            new_samples[i] = blend_q15(old_s, new_samples[i], alpha_q15);
            i += 1;
        }
        self.position += count;
        count
    }
}

/// Apply a one-shot 32-sample Q15 linear crossfade splice from `old_tail` into
/// the head of `new_samples`, eliminating DC step clicks/pops at the hotswap
/// boundary.
///
/// Returns the number of samples crossfaded (`min(32, new_samples.len())`).
pub fn apply_hotswap_crossfade_q15(
    old_tail: &[i16; CROSSFADE_TAIL_SAMPLES],
    new_samples: &mut [i16],
) -> usize {
    let mut splice = CrossfadeSpliceQ15::new(*old_tail);
    splice.apply_in_place(new_samples)
}

/// Live `SexBell` audio server runtime state exported before / hydrated after
/// a live binary hotswap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BellRuntimeState {
    /// Active 48 kHz audio streams with gain, mute, owner PD, and 32-sample tail.
    pub streams: Vec<PreservedAudioStream>,
    /// Hardware Collar Mic Shutter state.
    pub shutter: PreservedShutterState,
    /// Master output volume in Q15 (`0..=32_768`).
    pub master_volume_q15: u16,
    /// Active audio output device identifier.
    pub active_output_device_id: u32,
    /// Monotonic hotswap generation counter.
    pub generation: u64,
}

impl BellRuntimeState {
    /// Fail-closed safe state used when no valid hotswap capsule is available:
    /// no inherited streams, Hardware Collar Mic Shutter strictly engaged and
    /// locked (`shutter_engaged = true`), unity master volume.
    pub fn fail_closed_default() -> Self {
        Self {
            streams: Vec::new(),
            shutter: PreservedShutterState::FAIL_CLOSED,
            master_volume_q15: Q15_ONE as u16,
            active_output_device_id: 0,
            generation: 0,
        }
    }
}

/// Outcome of hydrating a newly spawned `SexBell` instance from a hotswap capsule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HydrationOutcome {
    /// Capsule passed SHA-256 verification and all state was restored.
    RestoredFromCapsule,
    /// No capsule was supplied; booted in fail-closed safe mode (`shutter_engaged = true`).
    MissingCapsuleFailClosed,
    /// Capsule was corrupted or tampered with; discarded and booted in fail-closed safe mode.
    CorruptedCapsuleFailClosed(HotswapError),
}

/// Result of [`hydrate_bell_state`], containing both the restored runtime state
/// and pre-primed per-stream [`CrossfadeSpliceQ15`] splicers ready for the
/// first post-hotswap audio buffers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HydratedBellServer {
    /// Restored (or fail-closed default) `SexBell` runtime state.
    pub state: BellRuntimeState,
    /// Per-stream `(stream_id, CrossfadeSpliceQ15)` splicers primed from the
    /// capsule's preserved 32-sample tails.
    pub splices: Vec<(u32, CrossfadeSpliceQ15)>,
    /// Whether restoration succeeded or fell back to fail-closed mode.
    pub outcome: HydrationOutcome,
}

impl HydratedBellServer {
    /// Returns `true` if the Hardware Collar Mic Shutter is engaged.
    #[inline]
    pub const fn is_shutter_engaged(&self) -> bool {
        self.state.shutter.shutter_engaged
    }

    /// Look up the mutable crossfade splicer for `stream_id`.
    pub fn splice_for_stream_mut(&mut self, stream_id: u32) -> Option<&mut CrossfadeSpliceQ15> {
        for (id, splice) in self.splices.iter_mut() {
            if *id == stream_id {
                return Some(splice);
            }
        }
        None
    }

    /// Apply any remaining hotswap crossfade splice for `stream_id` to
    /// `new_samples`. Returns `0` if the stream has no pending splice.
    pub fn apply_stream_crossfade(&mut self, stream_id: u32, new_samples: &mut [i16]) -> usize {
        if let Some(splice) = self.splice_for_stream_mut(stream_id) {
            splice.apply_in_place(new_samples)
        } else {
            0
        }
    }
}

/// Integrity-protected `SexBell` live hotswap state capsule transferred from
/// the outgoing `sexbell` instance to its replacement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BellHotswapCapsule {
    /// Magic header (`"SBHS"`).
    pub magic: [u8; 4],
    /// Capsule schema version ([`HOTSWAP_CAPSULE_VERSION`]).
    pub version: u16,
    /// Monotonic hotswap generation counter.
    pub generation: u64,
    /// Master output volume in Q15 (`0..=32_768`).
    pub master_volume_q15: u16,
    /// Active output device ID.
    pub active_output_device_id: u32,
    /// Preserved Hardware Collar Mic Shutter state.
    pub shutter: PreservedShutterState,
    /// Preserved active audio streams (up to [`MAX_PRESERVED_STREAMS`]).
    pub streams: Vec<PreservedAudioStream>,
    /// Deterministic FIPS 180-4 SHA-256 digest over canonical capsule fields.
    pub sha256_digest: [u8; SHA256_DIGEST_BYTES],
}

impl BellHotswapCapsule {
    /// Encode the canonical (pre-digest) payload bytes into `out`.
    fn encode_body_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.magic);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&self.generation.to_le_bytes());
        out.extend_from_slice(&self.master_volume_q15.to_le_bytes());
        out.extend_from_slice(&self.active_output_device_id.to_le_bytes());
        out.push(u8::from(self.shutter.shutter_engaged));
        out.push(u8::from(self.shutter.hardware_locked));
        let count = self.streams.len() as u16;
        out.extend_from_slice(&count.to_le_bytes());
        for s in &self.streams {
            out.extend_from_slice(&s.stream_id.to_le_bytes());
            out.extend_from_slice(&s.owner_pd.to_le_bytes());
            out.extend_from_slice(&s.volume_q15.to_le_bytes());
            out.push(u8::from(s.muted));
            out.extend_from_slice(&s.sample_rate_hz.to_le_bytes());
            for sample in &s.tail_samples_q15 {
                out.extend_from_slice(&sample.to_le_bytes());
            }
        }
    }

    /// Compute the deterministic FIPS 180-4 SHA-256 digest of all capsule fields.
    pub fn compute_digest(&self) -> [u8; SHA256_DIGEST_BYTES] {
        let mut body = Vec::with_capacity(
            CAPSULE_HEADER_BYTES + self.streams.len().saturating_mul(STREAM_RECORD_BYTES),
        );
        self.encode_body_into(&mut body);
        sha256(&body)
    }

    /// Verify magic, schema version, stream count bounds, and constant-time
    /// SHA-256 integrity digest.
    pub fn verify_integrity(&self) -> Result<(), HotswapError> {
        if self.magic != HOTSWAP_CAPSULE_MAGIC {
            return Err(HotswapError::InvalidMagic);
        }
        if self.version != HOTSWAP_CAPSULE_VERSION {
            return Err(HotswapError::UnsupportedVersion(self.version));
        }
        if self.streams.len() > MAX_PRESERVED_STREAMS {
            return Err(HotswapError::TooManyStreams(self.streams.len()));
        }
        let expected = self.compute_digest();
        if !ct_eq_32(&expected, &self.sha256_digest) {
            return Err(HotswapError::DigestMismatch);
        }
        Ok(())
    }

    /// Serialize this capsule (canonical body + 32-byte SHA-256 digest) to bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let total = CAPSULE_HEADER_BYTES
            + self.streams.len().saturating_mul(STREAM_RECORD_BYTES)
            + SHA256_DIGEST_BYTES;
        let mut out = Vec::with_capacity(total);
        self.encode_body_into(&mut out);
        out.extend_from_slice(&self.sha256_digest);
        out
    }

    /// Deserialize and cryptographically verify a capsule from canonical bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, HotswapError> {
        if bytes.len() < CAPSULE_HEADER_BYTES + SHA256_DIGEST_BYTES {
            return Err(HotswapError::TruncatedPayload);
        }
        let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
        if magic != HOTSWAP_CAPSULE_MAGIC {
            return Err(HotswapError::InvalidMagic);
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != HOTSWAP_CAPSULE_VERSION {
            return Err(HotswapError::UnsupportedVersion(version));
        }
        let generation = u64::from_le_bytes([
            bytes[6], bytes[7], bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13],
        ]);
        let master_volume_q15 = u16::from_le_bytes([bytes[14], bytes[15]]);
        let active_output_device_id =
            u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let shutter_engaged = decode_bool(bytes[20])?;
        let hardware_locked = decode_bool(bytes[21])?;
        let stream_count = u16::from_le_bytes([bytes[22], bytes[23]]) as usize;
        if stream_count > MAX_PRESERVED_STREAMS {
            return Err(HotswapError::TooManyStreams(stream_count));
        }

        let expected_len = CAPSULE_HEADER_BYTES
            + stream_count * STREAM_RECORD_BYTES
            + SHA256_DIGEST_BYTES;
        if bytes.len() < expected_len {
            return Err(HotswapError::TruncatedPayload);
        }
        if bytes.len() > expected_len {
            return Err(HotswapError::TrailingBytes);
        }

        let mut streams = Vec::with_capacity(stream_count);
        let mut offset = CAPSULE_HEADER_BYTES;
        for _ in 0..stream_count {
            let stream_id = u32::from_le_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]);
            let owner_pd = u32::from_le_bytes([
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
                bytes[offset + 7],
            ]);
            let volume_q15 = u16::from_le_bytes([bytes[offset + 8], bytes[offset + 9]]);
            let muted = decode_bool(bytes[offset + 10])?;
            let sample_rate_hz = u32::from_le_bytes([
                bytes[offset + 11],
                bytes[offset + 12],
                bytes[offset + 13],
                bytes[offset + 14],
            ]);
            let mut tail = [0i16; CROSSFADE_TAIL_SAMPLES];
            let mut tail_off = offset + 15;
            for sample in tail.iter_mut() {
                *sample = i16::from_le_bytes([bytes[tail_off], bytes[tail_off + 1]]);
                tail_off += 2;
            }
            streams.push(PreservedAudioStream {
                stream_id,
                owner_pd,
                volume_q15,
                muted,
                sample_rate_hz,
                tail_samples_q15: tail,
            });
            offset += STREAM_RECORD_BYTES;
        }

        let mut digest = [0u8; SHA256_DIGEST_BYTES];
        digest.copy_from_slice(&bytes[offset..offset + SHA256_DIGEST_BYTES]);

        let capsule = Self {
            magic,
            version,
            generation,
            master_volume_q15,
            active_output_device_id,
            shutter: PreservedShutterState {
                shutter_engaged,
                hardware_locked,
            },
            streams,
            sha256_digest: digest,
        };
        capsule.verify_integrity()?;
        Ok(capsule)
    }
}

/// Export live `SexBell` audio state into an integrity-protected
/// [`BellHotswapCapsule`] stamped with a deterministic SHA-256 digest.
pub fn export_bell_state(state: &BellRuntimeState) -> BellHotswapCapsule {
    let clamped_master = if state.master_volume_q15 > Q15_ONE as u16 {
        Q15_ONE as u16
    } else {
        state.master_volume_q15
    };
    let take_streams = if state.streams.len() > MAX_PRESERVED_STREAMS {
        MAX_PRESERVED_STREAMS
    } else {
        state.streams.len()
    };
    let mut sanitized_streams = Vec::with_capacity(take_streams);
    for s in state.streams.iter().take(take_streams) {
        sanitized_streams.push(s.sanitized());
    }

    let mut capsule = BellHotswapCapsule {
        magic: HOTSWAP_CAPSULE_MAGIC,
        version: HOTSWAP_CAPSULE_VERSION,
        generation: state.generation,
        master_volume_q15: clamped_master,
        active_output_device_id: state.active_output_device_id,
        shutter: state.shutter,
        streams: sanitized_streams,
        sha256_digest: [0u8; SHA256_DIGEST_BYTES],
    };
    capsule.sha256_digest = capsule.compute_digest();
    capsule
}

/// Hydrate a newly spawned `SexBell` server from an optional
/// [`BellHotswapCapsule`].
///
/// Security & glitchless guarantees:
/// - If `capsule` is `Some(c)` and `c.verify_integrity()` succeeds, restores
///   every active stream, master volume, output device ID, Hardware Collar Mic
///   Shutter state, and primes a [`CrossfadeSpliceQ15`] per stream.
/// - If `capsule` is `None` or fails SHA-256 / schema validation, strictly
///   falls back to [`BellRuntimeState::fail_closed_default`] with
///   `shutter_engaged = true` and `hardware_locked = true` so microphone
///   capture fails closed to bit-exact zero silence.
pub fn hydrate_bell_state(capsule: Option<&BellHotswapCapsule>) -> HydratedBellServer {
    let cap = match capsule {
        Some(c) => c,
        None => {
            return HydratedBellServer {
                state: BellRuntimeState::fail_closed_default(),
                splices: Vec::new(),
                outcome: HydrationOutcome::MissingCapsuleFailClosed,
            };
        }
    };

    if let Err(err) = cap.verify_integrity() {
        return HydratedBellServer {
            state: BellRuntimeState::fail_closed_default(),
            splices: Vec::new(),
            outcome: HydrationOutcome::CorruptedCapsuleFailClosed(err),
        };
    }

    let clamped_master = if cap.master_volume_q15 > Q15_ONE as u16 {
        Q15_ONE as u16
    } else {
        cap.master_volume_q15
    };
    let mut streams = Vec::with_capacity(cap.streams.len());
    let mut splices = Vec::with_capacity(cap.streams.len());
    for s in &cap.streams {
        let clean = s.sanitized();
        splices.push((clean.stream_id, clean.crossfade_splice()));
        streams.push(clean);
    }

    HydratedBellServer {
        state: BellRuntimeState {
            streams,
            shutter: cap.shutter,
            master_volume_q15: clamped_master,
            active_output_device_id: cap.active_output_device_id,
            generation: cap.generation,
        },
        splices,
        outcome: HydrationOutcome::RestoredFromCapsule,
    }
}

/// Deserialize and hydrate a `SexBell` server directly from raw capsule bytes,
/// failing closed (`shutter_engaged = true`) if bytes are missing or invalid.
pub fn hydrate_bell_state_from_bytes(capsule_bytes: Option<&[u8]>) -> HydratedBellServer {
    let bytes = match capsule_bytes {
        Some(b) => b,
        None => return hydrate_bell_state(None),
    };
    match BellHotswapCapsule::from_bytes(bytes) {
        Ok(capsule) => hydrate_bell_state(Some(&capsule)),
        Err(err) => HydratedBellServer {
            state: BellRuntimeState::fail_closed_default(),
            splices: Vec::new(),
            outcome: HydrationOutcome::CorruptedCapsuleFailClosed(err),
        },
    }
}

#[inline]
const fn decode_bool(b: u8) -> Result<bool, HotswapError> {
    match b {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(HotswapError::InvalidBoolEncoding),
    }
}

/// Constant-time 32-byte digest comparison.
#[inline]
fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    let mut i = 0usize;
    while i < 32 {
        diff |= a[i] ^ b[i];
        i += 1;
    }
    diff == 0
}

// ── Pure-Rust FIPS 180-4 SHA-256 (zero external deps, #![forbid(unsafe_code)]) ──

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA256_INIT: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// Compute deterministic FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state = SHA256_INIT;
    let mut offset = 0usize;

    while offset + 64 <= data.len() {
        let mut block = [0u8; 64];
        block.copy_from_slice(&data[offset..offset + 64]);
        sha256_compress(&mut state, &block);
        offset += 64;
    }

    let rem = data.len() - offset;
    let mut final_block = [0u8; 64];
    final_block[..rem].copy_from_slice(&data[offset..]);
    final_block[rem] = 0x80;

    if rem >= 56 {
        sha256_compress(&mut state, &final_block);
        final_block = [0u8; 64];
    }

    let bit_len = (data.len() as u64).wrapping_mul(8);
    final_block[56..64].copy_from_slice(&bit_len.to_be_bytes());
    sha256_compress(&mut state, &final_block);

    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn make_tail(start: i16, step: i16) -> [i16; CROSSFADE_TAIL_SAMPLES] {
        let mut tail = [0i16; CROSSFADE_TAIL_SAMPLES];
        for (i, slot) in tail.iter_mut().enumerate() {
            *slot = start.saturating_add((i as i16).saturating_mul(step));
        }
        tail
    }

    #[test]
    fn test_sha256_nist_abc_vector() {
        let digest = sha256(b"abc");
        let expected: [u8; 32] = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(digest, expected);
    }

    #[test]
    fn test_multi_stream_volume_mute_and_tail_preservation() {
        let tail_a = make_tail(1_000, 50);
        let tail_b = make_tail(-8_000, 125);
        let tail_c = [16_384i16; CROSSFADE_TAIL_SAMPLES];

        let state = BellRuntimeState {
            streams: vec![
                PreservedAudioStream::new(101, 7, 24_576, false, 48_000, tail_a),
                PreservedAudioStream::new(102, 12, 16_384, true, 48_000, tail_b),
                PreservedAudioStream::new(103, 19, 40_000, false, 0, tail_c),
            ],
            shutter: PreservedShutterState::new(false, false),
            master_volume_q15: 28_000,
            active_output_device_id: 42,
            generation: 9,
        };

        let capsule = export_bell_state(&state);
        assert_eq!(capsule.verify_integrity(), Ok(()));

        // Round-trip through canonical wire bytes as well.
        let wire = capsule.to_bytes();
        let hydrated = hydrate_bell_state_from_bytes(Some(&wire));

        assert_eq!(hydrated.outcome, HydrationOutcome::RestoredFromCapsule);
        assert_eq!(hydrated.state.generation, 9);
        assert_eq!(hydrated.state.master_volume_q15, 28_000);
        assert_eq!(hydrated.state.active_output_device_id, 42);
        assert_eq!(hydrated.state.streams.len(), 3);

        // Stream 101: exact volume, unmuted, tail preserved
        assert_eq!(hydrated.state.streams[0].stream_id, 101);
        assert_eq!(hydrated.state.streams[0].owner_pd, 7);
        assert_eq!(hydrated.state.streams[0].volume_q15, 24_576);
        assert!(!hydrated.state.streams[0].muted);
        assert_eq!(hydrated.state.streams[0].effective_volume_q15(), 24_576);
        assert_eq!(hydrated.state.streams[0].tail_samples_q15, tail_a);

        // Stream 102: muted preserved (effective volume = 0)
        assert_eq!(hydrated.state.streams[1].stream_id, 102);
        assert!(hydrated.state.streams[1].muted);
        assert_eq!(hydrated.state.streams[1].effective_volume_q15(), 0);
        assert_eq!(hydrated.state.streams[1].tail_samples_q15, tail_b);

        // Stream 103: out-of-range volume clamped to Q15_ONE and 0 Hz normalized to 48 kHz
        assert_eq!(hydrated.state.streams[2].volume_q15, Q15_ONE as u16);
        assert_eq!(hydrated.state.streams[2].sample_rate_hz, DEFAULT_SAMPLE_RATE_HZ);
        assert_eq!(hydrated.state.streams[2].tail_samples_q15, tail_c);
    }

    #[test]
    fn test_crossfade_splice_eliminates_dc_step_pop_and_bounds_delta() {
        // Worst-case DC step: +30_000 before hotswap -> -30_000 after hotswap (60_000 raw jump!).
        let old_tail = [30_000i16; CROSSFADE_TAIL_SAMPLES];
        let mut new_buf = [-30_000i16; 64];

        let spliced = apply_hotswap_crossfade_q15(&old_tail, &mut new_buf);
        assert_eq!(spliced, CROSSFADE_TAIL_SAMPLES);

        // Verify monotonicity and bounded sample-to-sample delta across the entire boundary:
        // prev_emitted (+30_000) -> new_buf[0..32] -> new_buf[32] (-30_000).
        let mut prev = old_tail[CROSSFADE_TAIL_SAMPLES - 1] as i32;
        let mut max_delta = 0i32;
        for &s in &new_buf[..=CROSSFADE_TAIL_SAMPLES] {
            let cur = s as i32;
            let delta = (cur - prev).abs();
            if delta > max_delta {
                max_delta = delta;
            }
            assert!(cur <= prev, "DC crossfade must descend monotonically without overshoot");
            prev = cur;
        }

        // Raw step was 60_000; across 33 intervals each step must be ~1_818 (<= 1_820).
        assert!(
            max_delta <= 1_820,
            "expected bounded smooth delta <= 1820, got {}",
            max_delta
        );
        // Samples beyond the 32-sample splice window remain untouched.
        for &s in &new_buf[CROSSFADE_TAIL_SAMPLES..] {
            assert_eq!(s, -30_000);
        }
    }

    #[test]
    fn test_crossfade_splice_extreme_i16_bounds_zero_overflow() {
        // Extreme i16::MIN to i16::MAX and i16::MAX to i16::MIN transitions must never overflow.
        let tail_min = [i16::MIN; CROSSFADE_TAIL_SAMPLES];
        let mut buf_max = [i16::MAX; CROSSFADE_TAIL_SAMPLES];
        apply_hotswap_crossfade_q15(&tail_min, &mut buf_max);

        let mut prev = i16::MIN as i32;
        for &s in &buf_max {
            let cur = s as i32;
            assert!(cur >= prev, "MIN->MAX splice must be non-decreasing");
            assert!((cur - prev) <= 2_000, "delta too large: {}", cur - prev);
            prev = cur;
        }

        let tail_max = [i16::MAX; CROSSFADE_TAIL_SAMPLES];
        let mut buf_min = [i16::MIN; CROSSFADE_TAIL_SAMPLES];
        apply_hotswap_crossfade_q15(&tail_max, &mut buf_min);

        let mut prev2 = i16::MAX as i32;
        for &s in &buf_min {
            let cur = s as i32;
            assert!(cur <= prev2, "MAX->MIN splice must be non-increasing");
            assert!((prev2 - cur) <= 2_000, "delta too large: {}", prev2 - cur);
            prev2 = cur;
        }
    }

    #[test]
    fn test_incremental_chunked_crossfade_matches_oneshot() {
        let old_tail = make_tail(-12_000, 600);
        let mut oneshot = [18_000i16; 40];
        apply_hotswap_crossfade_q15(&old_tail, &mut oneshot);

        let mut chunked = [18_000i16; 40];
        let mut splice = CrossfadeSpliceQ15::new(old_tail);
        assert_eq!(splice.remaining(), 32);
        assert_eq!(splice.apply_in_place(&mut chunked[0..10]), 10);
        assert_eq!(splice.remaining(), 22);
        assert_eq!(splice.apply_in_place(&mut chunked[10..25]), 15);
        assert_eq!(splice.remaining(), 7);
        assert_eq!(splice.apply_in_place(&mut chunked[25..40]), 7);
        assert!(splice.is_complete());
        assert_eq!(splice.apply_in_place(&mut chunked[32..40]), 0);

        assert_eq!(chunked, oneshot);
    }

    #[test]
    fn test_shutter_state_preserved_across_valid_hotswap() {
        // Case 1: shutter engaged + hardware locked
        let locked_state = BellRuntimeState {
            streams: Vec::new(),
            shutter: PreservedShutterState::new(true, true),
            master_volume_q15: Q15_ONE as u16,
            active_output_device_id: 1,
            generation: 1,
        };
        let cap1 = export_bell_state(&locked_state);
        let hyd1 = hydrate_bell_state(Some(&cap1));
        assert_eq!(hyd1.outcome, HydrationOutcome::RestoredFromCapsule);
        assert!(hyd1.is_shutter_engaged());
        assert!(hyd1.state.shutter.hardware_locked);
        assert!(!hyd1.state.shutter.can_software_open());

        let mut mic_buf = [12_345i16; 16];
        assert!(hyd1.state.shutter.enforce_capture_silence(&mut mic_buf));
        assert!(mic_buf.iter().all(|&s| s == 0));

        // Case 2: shutter explicitly open + unlocked
        let open_state = BellRuntimeState {
            streams: Vec::new(),
            shutter: PreservedShutterState::new(false, false),
            master_volume_q15: Q15_ONE as u16,
            active_output_device_id: 2,
            generation: 2,
        };
        let cap2 = export_bell_state(&open_state);
        let hyd2 = hydrate_bell_state(Some(&cap2));
        assert_eq!(hyd2.outcome, HydrationOutcome::RestoredFromCapsule);
        assert!(!hyd2.is_shutter_engaged());
        assert!(hyd2.state.shutter.can_software_open());

        let mut live_mic = [4_321i16; 8];
        assert!(!hyd2.state.shutter.enforce_capture_silence(&mut live_mic));
        assert!(live_mic.iter().all(|&s| s == 4_321));
    }

    #[test]
    fn test_missing_capsule_fails_closed_shutter_engaged() {
        let hydrated = hydrate_bell_state(None);
        assert_eq!(hydrated.outcome, HydrationOutcome::MissingCapsuleFailClosed);
        assert!(hydrated.is_shutter_engaged());
        assert!(hydrated.state.shutter.hardware_locked);
        assert!(hydrated.state.streams.is_empty());

        let mut mic_capture = [9_999i16; 32];
        assert!(hydrated.state.shutter.enforce_capture_silence(&mut mic_capture));
        assert!(mic_capture.iter().all(|&s| s == 0));
    }

    #[test]
    fn test_sha256_tamper_refusal_and_fail_closed_shutter() {
        // Export a capsule with shutter OPEN, then tamper with shutter/volume/tail.
        let state = BellRuntimeState {
            streams: vec![PreservedAudioStream::new(
                7,
                3,
                16_384,
                false,
                48_000,
                [5_000i16; CROSSFADE_TAIL_SAMPLES],
            )],
            shutter: PreservedShutterState::new(false, false),
            master_volume_q15: 20_000,
            active_output_device_id: 5,
            generation: 11,
        };

        let mut tampered_struct = export_bell_state(&state);
        // Flip a single bit in master_volume_q15 without recomputing SHA-256.
        tampered_struct.master_volume_q15 ^= 1;
        assert_eq!(
            tampered_struct.verify_integrity(),
            Err(HotswapError::DigestMismatch)
        );

        let hydrated = hydrate_bell_state(Some(&tampered_struct));
        assert_eq!(
            hydrated.outcome,
            HydrationOutcome::CorruptedCapsuleFailClosed(HotswapError::DigestMismatch)
        );
        // CRITICAL: even though the original capsule had shutter_engaged = false,
        // tamper refusal MUST fail closed to shutter_engaged = true!
        assert!(hydrated.is_shutter_engaged());
        assert!(hydrated.state.shutter.hardware_locked);
        assert!(hydrated.state.streams.is_empty());

        // Also test wire-byte tampering on the shutter flag byte (offset 20).
        let mut wire = export_bell_state(&state).to_bytes();
        wire[20] ^= 1;
        let hydrated_wire = hydrate_bell_state_from_bytes(Some(&wire));
        assert_eq!(
            hydrated_wire.outcome,
            HydrationOutcome::CorruptedCapsuleFailClosed(HotswapError::DigestMismatch)
        );
        assert!(hydrated_wire.is_shutter_engaged());
    }

    #[test]
    fn test_malformed_and_truncated_wire_capsules_fail_closed() {
        // Truncated bytes
        let short = [0u8; 10];
        let hyd_short = hydrate_bell_state_from_bytes(Some(&short));
        assert_eq!(
            hyd_short.outcome,
            HydrationOutcome::CorruptedCapsuleFailClosed(HotswapError::TruncatedPayload)
        );
        assert!(hyd_short.is_shutter_engaged());

        // Bad magic
        let mut bad_magic = export_bell_state(&BellRuntimeState::fail_closed_default()).to_bytes();
        bad_magic[0] = b'X';
        let hyd_magic = hydrate_bell_state_from_bytes(Some(&bad_magic));
        assert_eq!(
            hyd_magic.outcome,
            HydrationOutcome::CorruptedCapsuleFailClosed(HotswapError::InvalidMagic)
        );
        assert!(hyd_magic.is_shutter_engaged());

        // Trailing garbage bytes
        let mut trailing = export_bell_state(&BellRuntimeState::fail_closed_default()).to_bytes();
        trailing.push(0xAA);
        let hyd_trailing = hydrate_bell_state_from_bytes(Some(&trailing));
        assert_eq!(
            hyd_trailing.outcome,
            HydrationOutcome::CorruptedCapsuleFailClosed(HotswapError::TrailingBytes)
        );
        assert!(hyd_trailing.is_shutter_engaged());
    }

    #[test]
    fn test_hydrated_server_applies_stream_crossfade_by_id() {
        let state = BellRuntimeState {
            streams: vec![PreservedAudioStream::new(
                55,
                4,
                Q15_ONE as u16,
                false,
                48_000,
                [20_000i16; CROSSFADE_TAIL_SAMPLES],
            )],
            shutter: PreservedShutterState::new(true, false),
            master_volume_q15: Q15_ONE as u16,
            active_output_device_id: 3,
            generation: 77,
        };
        let cap = export_bell_state(&state);
        let mut hydrated = hydrate_bell_state(Some(&cap));
        assert_eq!(hydrated.outcome, HydrationOutcome::RestoredFromCapsule);

        let mut buf = [-20_000i16; 48];
        let n = hydrated.apply_stream_crossfade(55, &mut buf);
        assert_eq!(n, CROSSFADE_TAIL_SAMPLES);
        // Unknown stream ID performs no splice.
        assert_eq!(hydrated.apply_stream_crossfade(999, &mut buf), 0);
        // First sample should be close to +20_000, not -20_000.
        assert!(buf[0] > 18_000, "expected smooth start near +20000, got {}", buf[0]);
        // Sample 32 is past splice window and stays -20_000.
        assert_eq!(buf[32], -20_000);
    }
}
