// SPDX-License-Identifier: GPL-3.0-only
//! Exact SMPTE 12M Timecode Engine & PLL Chase-Sync Drift Corrector (`#![no_std]` + `alloc`).
//!
//! Provides:
//! - [`FrameRate`] covering cinema, PAL, NTSC drop-frame/non-drop-frame, and 60 fps rates.
//! - [`SmpteTimecode`] with exact SMPTE 12M drop-frame arithmetic (dropping frames 0 and 1
//!   at the start of every minute except every 10th minute for `29.97 DF`), canonical
//!   `HH:MM:SS;FF` / `HH:MM:SS:FF` formatting and parsing, and exact `u128` rational
//!   sample-accurate audio-frame <-> timecode conversion.
//! - [`SmpteChaseLock`], a critically damped second-order Phase-Locked Loop (PI controller)
//!   with jam-sync acquisition for sample-accurate chase locking to an external video
//!   timeline (e.g. Splicy).

use alloc::format;
use alloc::string::String;
use core::fmt;

/// Frames in one 10-minute block of 29.97 drop-frame timecode (`10 * 60 * 30 - 9 * 2`).
const DF2997_FRAMES_PER_10MIN: u64 = 17_982;
/// Frames in the first minute of a 10-minute block of 29.97 DF (no frames dropped).
const DF2997_FRAMES_PER_FIRST_MIN: u64 = 1_800;
/// Frames in minutes 1..=9 of a 10-minute block of 29.97 DF (frames 0 & 1 dropped).
const DF2997_FRAMES_PER_SUBSEQUENT_MIN: u64 = 1_798;
/// Frames in one hour of 29.97 DF (`6 * 17_982`).
const DF2997_FRAMES_PER_HOUR: u64 = 107_892;

/// Standard SMPTE / film / broadcast frame rates supported by Moan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameRate {
    /// 23.976 fps (`24000 / 1001`, non-drop).
    Fps23976 = 0,
    /// True 24 fps cinema (`24 / 1`, non-drop).
    Fps24 = 1,
    /// 25 fps PAL / EBU (`25 / 1`, non-drop).
    Fps25 = 2,
    /// 29.97 fps NTSC Drop-Frame (`30000 / 1001`, drops frames 0 & 1 every minute except every 10th).
    Fps2997Drop = 3,
    /// 29.97 fps NTSC Non-Drop-Frame (`30000 / 1001`, non-drop).
    Fps2997NonDrop = 4,
    /// True 30 fps (`30 / 1`, non-drop).
    Fps30 = 5,
    /// True 60 fps (`60 / 1`, non-drop).
    Fps60 = 6,
}

impl FrameRate {
    /// All supported frame rates in canonical order.
    pub const ALL: [FrameRate; 7] = [
        FrameRate::Fps23976,
        FrameRate::Fps24,
        FrameRate::Fps25,
        FrameRate::Fps2997Drop,
        FrameRate::Fps2997NonDrop,
        FrameRate::Fps30,
        FrameRate::Fps60,
    ];

    /// Nominal integer frames-per-second timebase used for timecode display.
    #[inline]
    pub const fn nominal_fps(self) -> u32 {
        match self {
            FrameRate::Fps23976 | FrameRate::Fps24 => 24,
            FrameRate::Fps25 => 25,
            FrameRate::Fps2997Drop | FrameRate::Fps2997NonDrop | FrameRate::Fps30 => 30,
            FrameRate::Fps60 => 60,
        }
    }

    /// Exact rational frame rate `(numerator, denominator)` in frames per second.
    #[inline]
    pub const fn rational_fps(self) -> (u64, u64) {
        match self {
            FrameRate::Fps23976 => (24_000, 1_001),
            FrameRate::Fps24 => (24, 1),
            FrameRate::Fps25 => (25, 1),
            FrameRate::Fps2997Drop | FrameRate::Fps2997NonDrop => (30_000, 1_001),
            FrameRate::Fps30 => (30, 1),
            FrameRate::Fps60 => (60, 1),
        }
    }

    /// Exact floating-point frame rate in frames per second.
    #[inline]
    pub const fn fps_f64(self) -> f64 {
        let (num, den) = self.rational_fps();
        (num as f64) / (den as f64)
    }

    /// Returns `true` if this rate uses SMPTE drop-frame counting (`29.97 DF`).
    #[inline]
    pub const fn is_drop_frame(self) -> bool {
        matches!(self, FrameRate::Fps2997Drop)
    }

    /// Canonical seconds-to-frames separator: `';'` for drop-frame, `':'` for non-drop.
    #[inline]
    pub const fn separator(self) -> char {
        if self.is_drop_frame() {
            ';'
        } else {
            ':'
        }
    }

    /// Exact number of timecode frames in one clock hour.
    #[inline]
    pub const fn frames_per_hour(self) -> u64 {
        if self.is_drop_frame() {
            DF2997_FRAMES_PER_HOUR
        } else {
            (self.nominal_fps() as u64) * 3_600
        }
    }

    /// Exact number of timecode frames in a 24-hour SMPTE rollover cycle.
    #[inline]
    pub const fn frames_per_24h(self) -> u64 {
        self.frames_per_hour() * 24
    }

    /// Wire code used in `SXST` binary manifests.
    #[inline]
    pub const fn to_wire_code(self) -> u8 {
        self as u8
    }

    /// Decode from an `SXST` binary manifest wire code.
    #[inline]
    pub const fn from_wire_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(FrameRate::Fps23976),
            1 => Some(FrameRate::Fps24),
            2 => Some(FrameRate::Fps25),
            3 => Some(FrameRate::Fps2997Drop),
            4 => Some(FrameRate::Fps2997NonDrop),
            5 => Some(FrameRate::Fps30),
            6 => Some(FrameRate::Fps60),
            _ => None,
        }
    }

    /// Stable textual tag for manifests and logs.
    #[inline]
    pub const fn as_tag(self) -> &'static str {
        match self {
            FrameRate::Fps23976 => "23.976",
            FrameRate::Fps24 => "24",
            FrameRate::Fps25 => "25",
            FrameRate::Fps2997Drop => "29.97df",
            FrameRate::Fps2997NonDrop => "29.97ndf",
            FrameRate::Fps30 => "30",
            FrameRate::Fps60 => "60",
        }
    }

    /// Parse a textual frame-rate tag.
    pub fn parse_tag(tag: &str) -> Option<Self> {
        match tag {
            "23.976" | "23.98" => Some(FrameRate::Fps23976),
            "24" | "24.0" => Some(FrameRate::Fps24),
            "25" | "25.0" => Some(FrameRate::Fps25),
            "29.97df" | "29.97DF" | "29.97_df" => Some(FrameRate::Fps2997Drop),
            "29.97ndf" | "29.97NDF" | "29.97" => Some(FrameRate::Fps2997NonDrop),
            "30" | "30.0" => Some(FrameRate::Fps30),
            "60" | "60.0" => Some(FrameRate::Fps60),
            _ => None,
        }
    }
}

/// Errors produced by SMPTE timecode validation, parsing, or sample conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmpteError {
    /// Hours must be in `0..=23`.
    InvalidHours,
    /// Minutes must be in `0..=59`.
    InvalidMinutes,
    /// Seconds must be in `0..=59`.
    InvalidSeconds,
    /// Frame number must be strictly less than `rate.nominal_fps()`.
    InvalidFrames,
    /// Frame `00` or `01` does not exist at the start of non-10th minutes in 29.97 DF.
    DroppedFrame,
    /// Input string does not match `HH:MM:SS:FF` or `HH:MM:SS;FF`.
    InvalidFormat,
    /// Sample rate must be at least `rate.nominal_fps()` (non-zero audio rate).
    InvalidSampleRate,
}

/// SMPTE 12M Timecode (`HH:MM:SS:FF` or `HH:MM:SS;FF`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SmpteTimecode {
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
    pub frames: u8,
    pub rate: FrameRate,
}

impl SmpteTimecode {
    /// Construct a validated SMPTE timecode.
    ///
    /// Rejects out-of-range components as well as illegal dropped frame labels
    /// (`frames < 2` when `seconds == 0` and `minutes % 10 != 0` under `Fps2997Drop`).
    pub const fn new(
        hours: u8,
        minutes: u8,
        seconds: u8,
        frames: u8,
        rate: FrameRate,
    ) -> Result<Self, SmpteError> {
        if hours >= 24 {
            return Err(SmpteError::InvalidHours);
        }
        if minutes >= 60 {
            return Err(SmpteError::InvalidMinutes);
        }
        if seconds >= 60 {
            return Err(SmpteError::InvalidSeconds);
        }
        if (frames as u32) >= rate.nominal_fps() {
            return Err(SmpteError::InvalidFrames);
        }
        if rate.is_drop_frame() && seconds == 0 && (minutes % 10) != 0 && frames < 2 {
            return Err(SmpteError::DroppedFrame);
        }
        Ok(Self {
            hours,
            minutes,
            seconds,
            frames,
            rate,
        })
    }

    /// Zero timecode (`00:00:00:00` or `00:00:00;00`) at `rate`.
    #[inline]
    pub const fn zero(rate: FrameRate) -> Self {
        Self {
            hours: 0,
            minutes: 0,
            seconds: 0,
            frames: 0,
            rate,
        }
    }

    /// Convert this timecode to an exact zero-based frame count.
    ///
    /// For [`FrameRate::Fps2997Drop`], subtracts 2 dropped frame labels for every
    /// elapsed minute that is not a multiple of 10 (`total_mins - total_mins / 10`).
    #[inline]
    pub const fn to_frame_number(self) -> u64 {
        let h = self.hours as u64;
        let m = self.minutes as u64;
        let s = self.seconds as u64;
        let f = self.frames as u64;
        let nom = self.rate.nominal_fps() as u64;
        let raw = ((h * 3_600) + (m * 60) + s) * nom + f;

        if self.rate.is_drop_frame() {
            let total_minutes = h * 60 + m;
            let dropped = 2 * (total_minutes - (total_minutes / 10));
            raw - dropped
        } else {
            raw
        }
    }

    /// Convert a zero-based frame count to a [`SmpteTimecode`] at `rate`.
    ///
    /// Wraps cleanly modulo 24 hours (`rate.frames_per_24h()`).
    pub const fn from_frame_number(frame_number: u64, rate: FrameRate) -> Self {
        let wrapped = frame_number % rate.frames_per_24h();
        let nom = rate.nominal_fps() as u64;

        let adjusted = if rate.is_drop_frame() {
            let ten_min_blocks = wrapped / DF2997_FRAMES_PER_10MIN;
            let rem = wrapped % DF2997_FRAMES_PER_10MIN;
            let extra_dropped = if rem < DF2997_FRAMES_PER_FIRST_MIN {
                0
            } else {
                2 * (1 + (rem - DF2997_FRAMES_PER_FIRST_MIN) / DF2997_FRAMES_PER_SUBSEQUENT_MIN)
            };
            wrapped + (18 * ten_min_blocks) + extra_dropped
        } else {
            wrapped
        };

        let frames = (adjusted % nom) as u8;
        let total_secs = adjusted / nom;
        let seconds = (total_secs % 60) as u8;
        let total_mins = total_secs / 60;
        let minutes = (total_mins % 60) as u8;
        let hours = ((total_mins / 60) % 24) as u8;

        Self {
            hours,
            minutes,
            seconds,
            frames,
            rate,
        }
    }

    /// Advance or rewind this timecode by a signed frame delta (wrapping modulo 24 hours).
    #[inline]
    pub const fn offset_frames(self, delta: i64) -> Self {
        let day = self.rate.frames_per_24h() as i128;
        let cur = self.to_frame_number() as i128;
        let next = ((cur + delta as i128) % day + day) % day;
        Self::from_frame_number(next as u64, self.rate)
    }

    /// Convert this timecode to the exact first audio sample index at `sample_rate` Hz.
    ///
    /// Uses exact `u128` rational arithmetic (`ceil(N * sample_rate * fps_den / fps_num)`),
    /// guaranteeing a strict sample-accurate round-trip with [`Self::from_audio_sample`]
    /// across all standard audio rates and frame rates (including 23.976 and 29.97).
    pub const fn to_audio_sample(self, sample_rate: u32) -> Result<u64, SmpteError> {
        if sample_rate < self.rate.nominal_fps() {
            return Err(SmpteError::InvalidSampleRate);
        }
        let n = self.to_frame_number() as u128;
        let (fps_num, fps_den) = self.rate.rational_fps();
        let num = n * (sample_rate as u128) * (fps_den as u128);
        let den = fps_num as u128;
        // Ceiling division ensures `sample >= exact_time(N)` so `from_audio_sample(sample) == self`.
        let sample = if num == 0 { 0 } else { (num + den - 1) / den };
        Ok(sample as u64)
    }

    /// Convert this timecode to an exact fractional audio sample position (`f64`).
    pub fn to_audio_sample_f64(self, sample_rate: u32) -> Result<f64, SmpteError> {
        if sample_rate < self.rate.nominal_fps() {
            return Err(SmpteError::InvalidSampleRate);
        }
        let n = self.to_frame_number() as f64;
        let (fps_num, fps_den) = self.rate.rational_fps();
        Ok(n * (sample_rate as f64) * (fps_den as f64) / (fps_num as f64))
    }

    /// Convert an audio sample index at `sample_rate` Hz to the enclosing [`SmpteTimecode`].
    pub const fn from_audio_sample(
        sample: u64,
        sample_rate: u32,
        rate: FrameRate,
    ) -> Result<Self, SmpteError> {
        if sample_rate < rate.nominal_fps() {
            return Err(SmpteError::InvalidSampleRate);
        }
        let (fps_num, fps_den) = rate.rational_fps();
        let num = (sample as u128) * (fps_num as u128);
        let den = (sample_rate as u128) * (fps_den as u128);
        let frame_number = (num / den) as u64;
        Ok(Self::from_frame_number(frame_number, rate))
    }

    /// Convert an audio sample index to `(SmpteTimecode, sub_frame_samples)` where
    /// `sub_frame_samples` is the non-negative sample offset from the start of that video frame.
    pub const fn from_audio_sample_with_offset(
        sample: u64,
        sample_rate: u32,
        rate: FrameRate,
    ) -> Result<(Self, u32), SmpteError> {
        let tc = match Self::from_audio_sample(sample, sample_rate, rate) {
            Ok(tc) => tc,
            Err(e) => return Err(e),
        };
        let frame_start = match tc.to_audio_sample(sample_rate) {
            Ok(s) => s,
            Err(e) => return Err(e),
        };
        let sub = sample.saturating_sub(frame_start) as u32;
        Ok((tc, sub))
    }

    /// Format as canonical `HH:MM:SS;FF` (drop-frame) or `HH:MM:SS:FF` (non-drop).
    pub fn to_string_canonical(self) -> String {
        format!(
            "{:02}:{:02}:{:02}{}{:02}",
            self.hours,
            self.minutes,
            self.seconds,
            self.rate.separator(),
            self.frames
        )
    }

    /// Parse `HH:MM:SS:FF` or `HH:MM:SS;FF` under the specified [`FrameRate`].
    pub fn parse(input: &str, rate: FrameRate) -> Result<Self, SmpteError> {
        let bytes = input.as_bytes();
        if bytes.len() != 11 {
            return Err(SmpteError::InvalidFormat);
        }
        if bytes[2] != b':' || bytes[5] != b':' {
            return Err(SmpteError::InvalidFormat);
        }
        let sep = bytes[8];
        if rate.is_drop_frame() {
            if sep != b';' && sep != b':' {
                return Err(SmpteError::InvalidFormat);
            }
        } else if sep != b':' {
            return Err(SmpteError::InvalidFormat);
        }

        let hours = parse_two_digits(bytes[0], bytes[1])?;
        let minutes = parse_two_digits(bytes[3], bytes[4])?;
        let seconds = parse_two_digits(bytes[6], bytes[7])?;
        let frames = parse_two_digits(bytes[9], bytes[10])?;
        Self::new(hours, minutes, seconds, frames, rate)
    }
}

#[inline]
fn parse_two_digits(hi: u8, lo: u8) -> Result<u8, SmpteError> {
    if !hi.is_ascii_digit() || !lo.is_ascii_digit() {
        return Err(SmpteError::InvalidFormat);
    }
    Ok((hi - b'0') * 10 + (lo - b'0'))
}

impl fmt::Display for SmpteTimecode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02}:{:02}:{:02}{}{:02}",
            self.hours,
            self.minutes,
            self.seconds,
            self.rate.separator(),
            self.frames
        )
    }
}

// ---------------------------------------------------------------------------
// PLL Chase-Sync Drift Corrector
// ---------------------------------------------------------------------------

/// Lock acquisition state of [`SmpteChaseLock`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChaseLockState {
    /// No master reference received yet or chase sync disabled.
    Freewheeling,
    /// Pulling phase and frequency toward the external SMPTE master.
    Acquiring,
    /// Locked within tolerance to the external SMPTE master.
    Locked,
}

/// Tuning parameters for [`SmpteChaseLock`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChaseLockConfig {
    /// Natural loop bandwidth in Hz (default `1.5 Hz`).
    pub loop_bandwidth_hz: f64,
    /// Damping ratio $\zeta$ (default `0.85`, slightly overdamped for zero audible overshoot).
    pub damping_ratio: f64,
    /// Maximum varispeed pull ratio around `1.0` (default `0.05` = ±5%).
    pub max_pull_ratio: f64,
    /// Phase error threshold in samples above which the engine performs a hard jam-sync
    /// (default `0.5` seconds at 48 kHz = `24_000.0` samples).
    pub jam_threshold_samples: f64,
    /// Phase error tolerance in samples for declaring [`ChaseLockState::Locked`] (default `1.0`).
    pub lock_tolerance_samples: f64,
    /// Consecutive in-tolerance updates required before transitioning to [`ChaseLockState::Locked`].
    pub lock_confirm_blocks: u32,
}

impl Default for ChaseLockConfig {
    fn default() -> Self {
        Self {
            loop_bandwidth_hz: 1.5,
            damping_ratio: 0.85,
            max_pull_ratio: 0.05,
            jam_threshold_samples: 24_000.0,
            lock_tolerance_samples: 1.0,
            lock_confirm_blocks: 8,
        }
    }
}

/// Per-block correction output emitted by [`SmpteChaseLock::update`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChaseCorrection {
    /// Varispeed playback rate ratio (`1.0` = nominal, `> 1.0` = speed up, `< 1.0` = slow down).
    pub playback_rate: f64,
    /// Signed phase error in samples (`master_sample - local_sample`) measured before advancing.
    pub phase_error_samples: f64,
    /// Estimated clock drift offset in parts-per-million (`(integrator) * 1e6`).
    pub estimated_drift_ppm: f64,
    /// `true` if a hard jam-sync snap occurred on this block (e.g., transport seek).
    pub jam_synced: bool,
    /// Updated chase-lock state.
    pub state: ChaseLockState,
}

/// Second-order Phase-Locked Loop (PI) chase-sync drift corrector for locking Moan's
/// audio playhead to an external SMPTE timecode master (such as Splicy).
#[derive(Clone, Debug)]
pub struct SmpteChaseLock {
    sample_rate: f64,
    frame_rate: FrameRate,
    config: ChaseLockConfig,
    /// Current local audio playhead position in fractional samples.
    local_sample: f64,
    /// Integral term storing estimated fractional frequency offset `(f_master / f_local - 1.0)`.
    integrator: f64,
    /// Current playback rate ratio.
    playback_rate: f64,
    /// Consecutive blocks within `lock_tolerance_samples`.
    locked_streak: u32,
    state: ChaseLockState,
}

impl SmpteChaseLock {
    /// Create a new [`SmpteChaseLock`] with default broadcast-grade PLL tuning.
    pub fn new(sample_rate: u32, frame_rate: FrameRate) -> Self {
        let sr = (sample_rate.max(8_000)) as f64;
        let config = ChaseLockConfig {
            jam_threshold_samples: sr * 0.5,
            ..ChaseLockConfig::default()
        };
        Self::with_config(sample_rate, frame_rate, config)
    }

    /// Create a new [`SmpteChaseLock`] with custom [`ChaseLockConfig`].
    pub fn with_config(sample_rate: u32, frame_rate: FrameRate, config: ChaseLockConfig) -> Self {
        Self {
            sample_rate: (sample_rate.max(8_000)) as f64,
            frame_rate,
            config,
            local_sample: 0.0,
            integrator: 0.0,
            playback_rate: 1.0,
            locked_streak: 0,
            state: ChaseLockState::Freewheeling,
        }
    }

    /// Reset local playhead and PLL state to `initial_sample`.
    pub fn reset(&mut self, initial_sample: f64) {
        self.local_sample = initial_sample;
        self.integrator = 0.0;
        self.playback_rate = 1.0;
        self.locked_streak = 0;
        self.state = ChaseLockState::Freewheeling;
    }

    #[inline]
    pub fn local_sample(&self) -> f64 {
        self.local_sample
    }

    #[inline]
    pub fn playback_rate(&self) -> f64 {
        self.playback_rate
    }

    #[inline]
    pub fn state(&self) -> ChaseLockState {
        self.state
    }

    #[inline]
    pub fn frame_rate(&self) -> FrameRate {
        self.frame_rate
    }

    #[inline]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate as u32
    }

    /// Update the PLL with the current external master position (in samples) and advance
    /// the local playhead across one audio block of `block_samples`.
    pub fn update(&mut self, master_sample: f64, block_samples: usize) -> ChaseCorrection {
        let block = (block_samples.max(1)) as f64;
        let dt = block / self.sample_rate;
        let err_samples = master_sample - self.local_sample;

        // Large discontinuity (seek / locate) -> hard jam-sync and re-acquire cleanly.
        if err_samples.abs() > self.config.jam_threshold_samples {
            self.local_sample = master_sample;
            self.integrator = 0.0;
            self.playback_rate = 1.0;
            self.locked_streak = 0;
            self.state = ChaseLockState::Acquiring;
            self.local_sample += block * self.playback_rate;
            return ChaseCorrection {
                playback_rate: self.playback_rate,
                phase_error_samples: err_samples,
                estimated_drift_ppm: 0.0,
                jam_synced: true,
                state: self.state,
            };
        }

        let err_sec = err_samples / self.sample_rate;
        let omega_n = core::f64::consts::TAU * self.config.loop_bandwidth_hz.clamp(0.05, 10.0);
        let zeta = self.config.damping_ratio.clamp(0.2, 2.0);
        // Clamp effective discrete-time gains for unconditional stability at large block sizes.
        let kp = (2.0 * zeta * omega_n).min(0.5 / dt);
        let ki = (omega_n * omega_n).min(0.1 / (dt * dt));

        let max_pull = self.config.max_pull_ratio.clamp(1e-4, 0.25);
        self.integrator = (self.integrator + ki * err_sec * dt).clamp(-max_pull, max_pull);
        let rate_offset = (kp * err_sec + self.integrator).clamp(-max_pull, max_pull);
        self.playback_rate = 1.0 + rate_offset;

        if err_samples.abs() <= self.config.lock_tolerance_samples {
            self.locked_streak = self.locked_streak.saturating_add(1);
            if self.locked_streak >= self.config.lock_confirm_blocks {
                self.state = ChaseLockState::Locked;
            } else {
                self.state = ChaseLockState::Acquiring;
            }
        } else {
            self.locked_streak = 0;
            self.state = ChaseLockState::Acquiring;
        }

        // Advance local playhead by one rendered block at the corrected varispeed rate.
        self.local_sample += block * self.playback_rate;

        ChaseCorrection {
            playback_rate: self.playback_rate,
            phase_error_samples: err_samples,
            estimated_drift_ppm: self.integrator * 1_000_000.0,
            jam_synced: false,
            state: self.state,
        }
    }

    /// Convenience wrapper accepting an external [`SmpteTimecode`] instead of raw samples.
    pub fn update_timecode(
        &mut self,
        master_tc: SmpteTimecode,
        block_samples: usize,
    ) -> Result<ChaseCorrection, SmpteError> {
        let master_sample = master_tc.to_audio_sample_f64(self.sample_rate as u32)?;
        Ok(self.update(master_sample, block_samples))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_frame_2997_rollover_minute_and_ten_minute_boundaries() {
        // 00:00:59;29 -> next frame must skip ;00 and ;01, landing on 00:01:00;02
        let before_min1 = SmpteTimecode::new(0, 0, 59, 29, FrameRate::Fps2997Drop).unwrap();
        assert_eq!(before_min1.to_string_canonical(), "00:00:59;29");
        let f1 = before_min1.to_frame_number();
        assert_eq!(f1, 1_799);

        let at_min1 = SmpteTimecode::from_frame_number(f1 + 1, FrameRate::Fps2997Drop);
        assert_eq!(at_min1.to_string_canonical(), "00:01:00;02");
        assert_eq!(at_min1.to_frame_number(), 1_800);
        assert_eq!(before_min1.offset_frames(1), at_min1);

        // Dropped frame labels 00:01:00;00 and 00:01:00;01 must be rejected.
        assert_eq!(
            SmpteTimecode::new(0, 1, 0, 0, FrameRate::Fps2997Drop),
            Err(SmpteError::DroppedFrame)
        );
        assert_eq!(
            SmpteTimecode::new(0, 1, 0, 1, FrameRate::Fps2997Drop),
            Err(SmpteError::DroppedFrame)
        );

        // 00:09:59;29 -> every 10th minute does NOT drop frames: lands on 00:10:00;00
        let before_min10 = SmpteTimecode::new(0, 9, 59, 29, FrameRate::Fps2997Drop).unwrap();
        assert_eq!(before_min10.to_frame_number(), 17_981);
        let at_min10 = SmpteTimecode::from_frame_number(17_982, FrameRate::Fps2997Drop);
        assert_eq!(at_min10.to_string_canonical(), "00:10:00;00");
        assert_eq!(at_min10.to_frame_number(), 17_982);
        assert_eq!(before_min10.offset_frames(1), at_min10);

        // 00:59:59;29 -> 01:00:00;00 (60 is a multiple of 10 -> no drop)
        let before_hr1 = SmpteTimecode::new(0, 59, 59, 29, FrameRate::Fps2997Drop).unwrap();
        assert_eq!(before_hr1.to_frame_number(), 107_891);
        let at_hr1 = SmpteTimecode::from_frame_number(107_892, FrameRate::Fps2997Drop);
        assert_eq!(at_hr1.to_string_canonical(), "01:00:00;00");
        assert_eq!(at_hr1.to_frame_number(), 107_892);
    }

    #[test]
    fn drop_frame_2997_exhaustive_first_hour_bijection() {
        // Every single frame in the first hour (107,892 frames) must round-trip strictly
        // and monotonically without ever producing an illegal dropped-frame label.
        for n in 0..FrameRate::Fps2997Drop.frames_per_hour() {
            let tc = SmpteTimecode::from_frame_number(n, FrameRate::Fps2997Drop);
            // Re-validate via SmpteTimecode::new
            let validated =
                SmpteTimecode::new(tc.hours, tc.minutes, tc.seconds, tc.frames, tc.rate).unwrap();
            assert_eq!(validated.to_frame_number(), n);
        }
    }

    #[test]
    fn parse_and_format_round_trip_all_rates() {
        for &rate in &FrameRate::ALL {
            let tc = SmpteTimecode::new(1, 23, 45, (rate.nominal_fps() - 1) as u8, rate).unwrap();
            let text = tc.to_string_canonical();
            let parsed = SmpteTimecode::parse(&text, rate).unwrap();
            assert_eq!(parsed, tc);
        }
        assert_eq!(
            SmpteTimecode::parse("00:01:00;00", FrameRate::Fps2997Drop),
            Err(SmpteError::DroppedFrame)
        );
        assert_eq!(
            SmpteTimecode::parse("00:01:00;02", FrameRate::Fps30),
            Err(SmpteError::InvalidFormat)
        );
    }

    #[test]
    fn sample_accurate_round_trip_across_all_frame_rates_and_sample_rates() {
        let sample_rates = [44_100u32, 48_000, 96_000];
        let test_frames = [0u64, 1, 2, 29, 30, 1_799, 1_800, 17_981, 17_982, 107_892, 500_000];

        for &sr in &sample_rates {
            for &rate in &FrameRate::ALL {
                let mut prev_sample = None;
                for &f in &test_frames {
                    let tc = SmpteTimecode::from_frame_number(f, rate);
                    let sample = tc.to_audio_sample(sr).unwrap();
                    if let Some(prev) = prev_sample {
                        assert!(sample > prev, "sample must strictly increase for {rate:?} @ {sr}");
                    }
                    prev_sample = Some(sample);

                    let round_trip = SmpteTimecode::from_audio_sample(sample, sr, rate).unwrap();
                    assert_eq!(
                        round_trip, tc,
                        "round-trip mismatch for frame {f} at {rate:?} @ {sr} Hz"
                    );

                    // Mid-frame sample must still map to the same timecode with positive offset.
                    let (mid_tc, sub_offset) =
                        SmpteTimecode::from_audio_sample_with_offset(sample + 100, sr, rate)
                            .unwrap();
                    assert_eq!(mid_tc, tc);
                    assert_eq!(sub_offset, 100);
                }
            }
        }
    }

    #[test]
    fn pll_chase_lock_converges_on_phase_offset_and_clock_drift() {
        let sr = 48_000u32;
        let block = 256usize;
        let mut pll = SmpteChaseLock::new(sr, FrameRate::Fps2997Drop);
        pll.reset(0.0);

        // Master starts 120 samples ahead and runs +250 ppm faster than local crystal.
        let master_drift = 1.00025f64;
        let mut master_pos = 120.0f64;

        let mut last = ChaseCorrection {
            playback_rate: 1.0,
            phase_error_samples: 0.0,
            estimated_drift_ppm: 0.0,
            jam_synced: false,
            state: ChaseLockState::Freewheeling,
        };

        // Simulate 4 seconds of audio blocks (~750 blocks of 256 samples at 48 kHz).
        for _ in 0..750 {
            last = pll.update(master_pos, block);
            master_pos += (block as f64) * master_drift;
        }

        assert_eq!(last.state, ChaseLockState::Locked);
        assert!(
            last.phase_error_samples.abs() < 0.25,
            "phase error did not converge: {} samples",
            last.phase_error_samples
        );
        assert!(
            (last.estimated_drift_ppm - 250.0).abs() < 5.0,
            "drift estimate did not track +250 ppm: {} ppm",
            last.estimated_drift_ppm
        );
        assert!((last.playback_rate - master_drift).abs() < 1e-5);
    }

    #[test]
    fn pll_chase_lock_jam_syncs_on_large_transport_seek() {
        let mut pll = SmpteChaseLock::new(48_000, FrameRate::Fps24);
        pll.reset(0.0);

        // Seek master forward by 10 seconds (480,000 samples > jam threshold).
        let corr = pll.update(480_000.0, 256);
        assert!(corr.jam_synced);
        assert_eq!(corr.state, ChaseLockState::Acquiring);
        assert!((pll.local_sample() - 480_256.0).abs() < 1e-6);
    }
}
