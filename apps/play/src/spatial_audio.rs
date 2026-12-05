// SPDX-License-Identifier: GPL-3.0-only
//! Qupid 5.1 / 7.1 multichannel-to-stereo binaural spatial audio downmixer
//! and Bauer-style headphone crossfeed processor.
//!
//! Pure `#![no_std]` with zero runtime heap allocations so it compiles cleanly
//! into Qupid (`x86_64-sex-app.json`) and is directly host-testable via `rustc --test`.

#![allow(dead_code)]

use core::f32::consts::PI;

/// Maximum fractional delay line length per channel (supports up to 192 kHz).
pub const MAX_DELAY_SAMPLES: usize = 128;
/// Maximum supported input channels (7.1 surround).
pub const MAX_CHANNELS: usize = 8;

/// Acoustic constants for the Woodworth spherical-head ITD model.
const HEAD_RADIUS_M: f32 = 0.0875;
const SPEED_OF_SOUND_MPS: f32 = 343.0;

/// Supported input channel layouts (SMPTE / ITU-R channel order).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelLayout {
    /// 2.0 Stereo: `[FL, FR]`
    Stereo,
    /// 5.1 Surround: `[FL, FR, FC, LFE, BL, BR]`
    Surround51,
    /// 7.1 Surround: `[FL, FR, FC, LFE, BL, BR, SL, SR]`
    Surround71,
}

impl ChannelLayout {
    /// Number of interleaved input channels for this layout.
    pub const fn channels(self) -> usize {
        match self {
            ChannelLayout::Stereo => 2,
            ChannelLayout::Surround51 => 6,
            ChannelLayout::Surround71 => 8,
        }
    }
}

/// Bauer-style headphone crossfeed presets for stereo playback.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CrossfeedPreset {
    Off,
    /// Classic Bauer stereophonic-to-binaural (700 Hz, ~-9 dB feed, 250 us delay).
    Default,
    /// Chu Moy style (700 Hz, stronger feed, 260 us delay).
    Cmoy,
    /// Jan Meier gentle crossfeed (650 Hz, subtle feed, 220 us delay).
    JanMeier,
    /// Custom parameters: low-pass cutoff (Hz), crossfeed mix (0.0..=0.7), ITD delay (us).
    Custom {
        cutoff_hz: f32,
        feed_level: f32,
        delay_us: f32,
    },
}

impl CrossfeedPreset {
    fn params(self) -> Option<(f32, f32, f32)> {
        match self {
            CrossfeedPreset::Off => None,
            CrossfeedPreset::Default => Some((700.0, 0.35, 250.0)),
            CrossfeedPreset::Cmoy => Some((700.0, 0.45, 260.0)),
            CrossfeedPreset::JanMeier => Some((650.0, 0.30, 220.0)),
            CrossfeedPreset::Custom {
                cutoff_hz,
                feed_level,
                delay_us,
            } => Some((
                cutoff_hz.clamp(150.0, 4000.0),
                feed_level.clamp(0.0, 0.70),
                delay_us.clamp(0.0, 650.0),
            )),
        }
    }
}

/// Configuration for [`SpatialDownmixer`].
#[derive(Clone, Copy, Debug)]
pub struct SpatialConfig {
    pub sample_rate: u32,
    pub layout: ChannelLayout,
    pub crossfeed: CrossfeedPreset,
    /// LFE gain applied equally to left and right channels after LFE low-pass filtering.
    pub lfe_gain: f32,
    /// LFE low-pass cutoff frequency in Hz (typically 80..=120 Hz).
    pub lfe_cutoff_hz: f32,
    /// Overall output trim gain before soft-clipping.
    pub master_gain: f32,
    /// Soft-clip limiter knee threshold in `(0.5, 0.99]`.
    pub limiter_threshold: f32,
}

impl SpatialConfig {
    pub const fn new(sample_rate: u32, layout: ChannelLayout) -> Self {
        Self {
            sample_rate,
            layout,
            crossfeed: CrossfeedPreset::Off,
            lfe_gain: 0.50,
            lfe_cutoff_hz: 120.0,
            master_gain: 1.0,
            limiter_threshold: 0.85,
        }
    }
}

/// Fixed-capacity fractional-sample delay line (linear interpolation).
#[derive(Clone, Copy, Debug)]
struct ShortDelayLine {
    buf: [f32; MAX_DELAY_SAMPLES],
    write_pos: usize,
}

impl ShortDelayLine {
    const fn new() -> Self {
        Self {
            buf: [0.0; MAX_DELAY_SAMPLES],
            write_pos: 0,
        }
    }

    fn reset(&mut self) {
        self.buf = [0.0; MAX_DELAY_SAMPLES];
        self.write_pos = 0;
    }

    #[inline]
    fn push_and_read(&mut self, sample: f32, delay_samples: f32) -> f32 {
        let pos = self.write_pos;
        self.buf[pos] = sample;
        self.write_pos = (pos + 1) & (MAX_DELAY_SAMPLES - 1);

        if delay_samples <= 0.0 {
            return sample;
        }
        let max_d = (MAX_DELAY_SAMPLES - 2) as f32;
        let d = delay_samples.clamp(0.0, max_d);
        let d_int = d as usize;
        let frac = d - (d_int as f32);

        let idx0 = pos.wrapping_sub(d_int) & (MAX_DELAY_SAMPLES - 1);
        let idx1 = pos.wrapping_sub(d_int + 1) & (MAX_DELAY_SAMPLES - 1);
        self.buf[idx0] + frac * (self.buf[idx1] - self.buf[idx0])
    }
}

/// Single-pole IIR low-pass filter: `y[n] = (1 - a) * x[n] + a * y[n - 1]`.
#[derive(Clone, Copy, Debug)]
struct OnePoleLpf {
    coeff: f32,
    state: f32,
}

impl OnePoleLpf {
    fn new(cutoff_hz: f32, sample_rate: f32) -> Self {
        let mut f = Self {
            coeff: 0.0,
            state: 0.0,
        };
        f.set_cutoff(cutoff_hz, sample_rate);
        f
    }

    fn set_cutoff(&mut self, cutoff_hz: f32, sample_rate: f32) {
        let sr = sample_rate.max(8_000.0);
        let fc = cutoff_hz.clamp(20.0, sr * 0.45);
        self.coeff = exp_f32(-2.0 * PI * fc / sr).clamp(0.0, 0.9999);
    }

    fn reset(&mut self) {
        self.state = 0.0;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.state = (1.0 - self.coeff) * x + self.coeff * self.state;
        self.state
    }
}

/// Precomputed per-speaker binaural parameters & filter/delay state.
#[derive(Clone, Copy, Debug)]
struct SpeakerBinaural {
    azimuth_deg: f32,
    /// True if this channel is the omnidirectional LFE channel.
    is_lfe: bool,
    /// Interaural time difference in samples (positive = delayed on left ear, i.e., speaker on right).
    delay_left_samples: f32,
    delay_right_samples: f32,
    /// Interaural level difference linear gains for left and right ears.
    gain_left: f32,
    gain_right: f32,
    /// Head-shadow / pinna low-pass filters for left and right ear paths.
    lpf_left: OnePoleLpf,
    lpf_right: OnePoleLpf,
    /// Short ITD delay line (applied to whichever ear is contralateral).
    delay_line: ShortDelayLine,
}

impl SpeakerBinaural {
    fn from_azimuth(azimuth_deg: f32, is_lfe: bool, sample_rate: f32, lfe_gain: f32, lfe_cutoff_hz: f32) -> Self {
        if is_lfe {
            let lpf = OnePoleLpf::new(lfe_cutoff_hz, sample_rate);
            return Self {
                azimuth_deg: 0.0,
                is_lfe: true,
                delay_left_samples: 0.0,
                delay_right_samples: 0.0,
                gain_left: lfe_gain,
                gain_right: lfe_gain,
                lpf_left: lpf,
                lpf_right: lpf,
                delay_line: ShortDelayLine::new(),
            };
        }

        let rad = azimuth_deg * (PI / 180.0);
        let abs_rad = if rad < 0.0 { -rad } else { rad };
        // Fold azimuth into [0, pi/2] for spherical-head Woodworth ITD.
        let phi = if abs_rad > PI * 0.5 {
            (PI - abs_rad).max(0.0)
        } else {
            abs_rad
        };
        let itd_sec = (HEAD_RADIUS_M / SPEED_OF_SOUND_MPS) * (sin_f32(phi) + phi);
        let itd_samples = itd_sec * sample_rate;

        // Lateral factor in [0.0, 1.0]: 0 at center/rear, 1 at ±90 deg.
        let lateral = sin_f32(phi).clamp(0.0, 1.0);
        // Subtle rear-hemisphere pinna cue (attenuate rear speakers slightly & soften highs).
        let is_rear = abs_rad > PI * 0.55;
        let rear_gain = if is_rear { 0.84 } else { 1.0 };

        // ILD: ipsilateral ear stays strong; contralateral ear attenuates up to ~6.5 dB (0.47x).
        let ipsi_gain = (1.0 + 0.08 * lateral) * rear_gain;
        let contra_gain = (1.0 - 0.53 * lateral) * rear_gain;

        // Head-shadow cutoff: contralateral ear rolls off down to ~1.8 kHz at full lateralization.
        let ipsi_fc = if is_rear { 7_500.0 } else { 19_000.0 };
        let contra_fc = (18_000.0 - 16_200.0 * lateral).max(1_800.0);

        let (delay_left, delay_right, gain_left, gain_right, fc_left, fc_right) =
            if azimuth_deg > 0.5 {
                // Speaker is on the right: left ear is contralateral (delayed + shadowed).
                (itd_samples, 0.0, contra_gain, ipsi_gain, contra_fc, ipsi_fc)
            } else if azimuth_deg < -0.5 {
                // Speaker is on the left: right ear is contralateral (delayed + shadowed).
                (0.0, itd_samples, ipsi_gain, contra_gain, ipsi_fc, contra_fc)
            } else {
                // Center speaker (0 deg): equal level (-3 dB / 0.7071 per ear for constant power), zero ITD.
                (0.0, 0.0, 0.70710678, 0.70710678, 19_000.0, 19_000.0)
            };

        Self {
            azimuth_deg,
            is_lfe: false,
            delay_left_samples: delay_left,
            delay_right_samples: delay_right,
            gain_left,
            gain_right,
            lpf_left: OnePoleLpf::new(fc_left, sample_rate),
            lpf_right: OnePoleLpf::new(fc_right, sample_rate),
            delay_line: ShortDelayLine::new(),
        }
    }

    fn reset(&mut self) {
        self.lpf_left.reset();
        self.lpf_right.reset();
        self.delay_line.reset();
    }

    #[inline]
    fn process(&mut self, sample: f32) -> (f32, f32) {
        if self.is_lfe {
            let sub = self.lpf_left.process(sample);
            return (sub * self.gain_left, sub * self.gain_right);
        }

        if self.delay_left_samples > 0.0 {
            // Right-side speaker: left ear delayed & shadowed, right ear direct.
            let delayed = self.delay_line.push_and_read(sample, self.delay_left_samples);
            let l = self.lpf_left.process(delayed) * self.gain_left;
            let r = self.lpf_right.process(sample) * self.gain_right;
            (l, r)
        } else if self.delay_right_samples > 0.0 {
            // Left-side speaker: right ear delayed & shadowed, left ear direct.
            let delayed = self.delay_line.push_and_read(sample, self.delay_right_samples);
            let l = self.lpf_left.process(sample) * self.gain_left;
            let r = self.lpf_right.process(delayed) * self.gain_right;
            (l, r)
        } else {
            // Center speaker.
            (sample * self.gain_left, sample * self.gain_right)
        }
    }
}

/// Bauer-style headphone crossfeed processor for stereo signals.
#[derive(Clone, Copy, Debug)]
pub struct BauerCrossfeed {
    enabled: bool,
    direct_gain: f32,
    feed_level: f32,
    delay_samples: f32,
    lpf_l_to_r: OnePoleLpf,
    lpf_r_to_l: OnePoleLpf,
    delay_l_to_r: ShortDelayLine,
    delay_r_to_l: ShortDelayLine,
}

impl BauerCrossfeed {
    pub fn new(preset: CrossfeedPreset, sample_rate: u32) -> Self {
        let sr = (sample_rate.max(8_000)) as f32;
        let mut cf = Self {
            enabled: false,
            direct_gain: 1.0,
            feed_level: 0.0,
            delay_samples: 0.0,
            lpf_l_to_r: OnePoleLpf::new(700.0, sr),
            lpf_r_to_l: OnePoleLpf::new(700.0, sr),
            delay_l_to_r: ShortDelayLine::new(),
            delay_r_to_l: ShortDelayLine::new(),
        };
        cf.set_preset(preset, sample_rate);
        cf
    }

    pub fn set_preset(&mut self, preset: CrossfeedPreset, sample_rate: u32) {
        let sr = (sample_rate.max(8_000)) as f32;
        match preset.params() {
            Some((fc, feed, delay_us)) => {
                self.enabled = true;
                self.feed_level = feed;
                self.direct_gain = 1.0 / (1.0 + feed * 0.5);
                self.delay_samples = (delay_us * 1e-6) * sr;
                self.lpf_l_to_r.set_cutoff(fc, sr);
                self.lpf_r_to_l.set_cutoff(fc, sr);
            }
            None => {
                self.enabled = false;
                self.direct_gain = 1.0;
                self.feed_level = 0.0;
                self.delay_samples = 0.0;
            }
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn reset(&mut self) {
        self.lpf_l_to_r.reset();
        self.lpf_r_to_l.reset();
        self.delay_l_to_r.reset();
        self.delay_r_to_l.reset();
    }

    #[inline]
    pub fn process_frame(&mut self, left: f32, right: f32) -> [f32; 2] {
        if !self.enabled {
            return [left, right];
        }
        let l_delayed = self.delay_l_to_r.push_and_read(left, self.delay_samples);
        let r_delayed = self.delay_r_to_l.push_and_read(right, self.delay_samples);
        let l_cross = self.lpf_l_to_r.process(l_delayed) * self.feed_level;
        let r_cross = self.lpf_r_to_l.process(r_delayed) * self.feed_level;

        [
            left * self.direct_gain + r_cross,
            right * self.direct_gain + l_cross,
        ]
    }
}

/// Multichannel (5.1 / 7.1) binaural spatial downmixer with stereo Bauer crossfeed
/// and soft-clip output limiter.
#[derive(Clone, Debug)]
pub struct SpatialDownmixer {
    config: SpatialConfig,
    speakers: [SpeakerBinaural; MAX_CHANNELS],
    crossfeed: BauerCrossfeed,
    /// Normalization factor to prevent multichannel summing overload.
    layout_norm: f32,
}

impl SpatialDownmixer {
    pub fn new(config: SpatialConfig) -> Self {
        let sr = config.sample_rate.max(8_000) as f32;
        let dummy = SpeakerBinaural::from_azimuth(0.0, false, sr, config.lfe_gain, config.lfe_cutoff_hz);
        let mut engine = Self {
            config,
            speakers: [dummy; MAX_CHANNELS],
            crossfeed: BauerCrossfeed::new(config.crossfeed, config.sample_rate),
            layout_norm: 1.0,
        };
        engine.configure_layout(config.layout);
        engine
    }

    pub fn config(&self) -> SpatialConfig {
        self.config
    }

    pub fn set_layout(&mut self, layout: ChannelLayout) {
        self.config.layout = layout;
        self.configure_layout(layout);
    }

    pub fn set_crossfeed(&mut self, preset: CrossfeedPreset) {
        self.config.crossfeed = preset;
        self.crossfeed.set_preset(preset, self.config.sample_rate);
    }

    pub fn reset(&mut self) {
        for sp in &mut self.speakers {
            sp.reset();
        }
        self.crossfeed.reset();
    }

    fn configure_layout(&mut self, layout: ChannelLayout) {
        let sr = self.config.sample_rate.max(8_000) as f32;
        let lfe_g = self.config.lfe_gain;
        let lfe_fc = self.config.lfe_cutoff_hz;

        match layout {
            ChannelLayout::Stereo => {
                self.speakers[0] = SpeakerBinaural::from_azimuth(-30.0, false, sr, lfe_g, lfe_fc);
                self.speakers[1] = SpeakerBinaural::from_azimuth(30.0, false, sr, lfe_g, lfe_fc);
                self.layout_norm = 1.0;
            }
            ChannelLayout::Surround51 => {
                // ITU-R BS.775: FL(-30), FR(+30), FC(0), LFE, BL(-110), BR(+110)
                let spec: [(f32, bool); 6] = [
                    (-30.0, false),
                    (30.0, false),
                    (0.0, false),
                    (0.0, true),
                    (-110.0, false),
                    (110.0, false),
                ];
                for (i, &(az, is_lfe)) in spec.iter().enumerate() {
                    self.speakers[i] = SpeakerBinaural::from_azimuth(az, is_lfe, sr, lfe_g, lfe_fc);
                }
                self.layout_norm = 0.65;
            }
            ChannelLayout::Surround71 => {
                // ITU-R 7.1: FL(-30), FR(+30), FC(0), LFE, BL(-135), BR(+135), SL(-90), SR(+90)
                let spec: [(f32, bool); 8] = [
                    (-30.0, false),
                    (30.0, false),
                    (0.0, false),
                    (0.0, true),
                    (-135.0, false),
                    (135.0, false),
                    (-90.0, false),
                    (90.0, false),
                ];
                for (i, &(az, is_lfe)) in spec.iter().enumerate() {
                    self.speakers[i] = SpeakerBinaural::from_azimuth(az, is_lfe, sr, lfe_g, lfe_fc);
                }
                self.layout_norm = 0.55;
            }
        }
    }

    /// Signed ITD in samples for a given channel (`> 0` means left ear delayed; `< 0` means right ear delayed).
    pub fn speaker_itd_samples(&self, channel_idx: usize) -> f32 {
        if channel_idx >= self.config.layout.channels() {
            return 0.0;
        }
        let sp = &self.speakers[channel_idx];
        sp.delay_left_samples - sp.delay_right_samples
    }

    /// Configured `(left_gain, right_gain)` ILD gains for a given channel.
    pub fn speaker_gains(&self, channel_idx: usize) -> (f32, f32) {
        if channel_idx >= self.config.layout.channels() {
            return (0.0, 0.0);
        }
        let sp = &self.speakers[channel_idx];
        (sp.gain_left, sp.gain_right)
    }

    /// Downmix a single multichannel frame to stereo `[L, R]`.
    #[inline]
    pub fn process_frame(&mut self, input: &[f32]) -> [f32; 2] {
        let ch = self.config.layout.channels();
        if input.len() < ch {
            return [0.0, 0.0];
        }

        let (mut l_sum, mut r_sum) = if self.config.layout == ChannelLayout::Stereo {
            let [l, r] = self.crossfeed.process_frame(input[0], input[1]);
            (l, r)
        } else {
            let mut l = 0.0f32;
            let mut r = 0.0f32;
            for i in 0..ch {
                let (sl, sr) = self.speakers[i].process(input[i]);
                l += sl;
                r += sr;
            }
            (l * self.layout_norm, r * self.layout_norm)
        };

        l_sum *= self.config.master_gain;
        r_sum *= self.config.master_gain;

        let thresh = self.config.limiter_threshold;
        [soft_clip(l_sum, thresh), soft_clip(r_sum, thresh)]
    }

    /// Process a buffer of interleaved multichannel frames into interleaved stereo output.
    /// Returns the number of stereo frames written.
    pub fn process_interleaved(&mut self, input: &[f32], output_stereo: &mut [f32]) -> usize {
        let ch = self.config.layout.channels();
        if ch == 0 {
            return 0;
        }
        let in_frames = input.len() / ch;
        let out_frames = output_stereo.len() / 2;
        let frames = in_frames.min(out_frames);

        for f in 0..frames {
            let in_slice = &input[f * ch..(f + 1) * ch];
            let [l, r] = self.process_frame(in_slice);
            output_stereo[f * 2] = l;
            output_stereo[f * 2 + 1] = r;
        }
        frames
    }
}

/// Smooth soft-clip limiter: linear within `[-threshold, threshold]`, asymptotically bounded to `(-1, 1)`.
#[inline]
pub fn soft_clip(x: f32, threshold: f32) -> f32 {
    let t = threshold.clamp(0.5, 0.99);
    let ax = if x < 0.0 { -x } else { x };
    if ax <= t {
        return x;
    }
    let headroom = 1.0 - t;
    let excess = (ax - t) / headroom;
    let shaped = t + headroom * tanh_f32(excess);
    if x < 0.0 { -shaped } else { shaped }
}

// ============================================================================
// Pure-core math helpers (no libm / std dependency)
// ============================================================================

/// Fast sine approximation for `x` in `[-pi, pi]` (Bhaskara/minimax polynomial, < 1e-4 error).
#[inline]
fn sin_f32(x: f32) -> f32 {
    let mut t = x;
    while t > PI {
        t -= 2.0 * PI;
    }
    while t < -PI {
        t += 2.0 * PI;
    }
    // Fold to [-pi/2, pi/2]
    if t > PI * 0.5 {
        t = PI - t;
    } else if t < -PI * 0.5 {
        t = -PI - t;
    }
    let t2 = t * t;
    t * (1.0 - t2 * (1.0 / 6.0 - t2 * (1.0 / 120.0 - t2 * (1.0 / 5040.0))))
}

/// Fast exponential approximation for `x <= 0` using range reduction + 5th-order Taylor.
#[inline]
fn exp_f32(x: f32) -> f32 {
    if x < -20.0 {
        return 0.0;
    }
    if x > 20.0 {
        return 4.851_652e8;
    }
    // Range-reduce by halving 4 times (x / 16) so |u| <= 1.25.
    let u = x * 0.0625;
    let mut e = 1.0 + u * (1.0 + u * (0.5 + u * (1.0 / 6.0 + u * (1.0 / 24.0 + u * (1.0 / 120.0)))));
    // Square 4 times.
    e *= e;
    e *= e;
    e *= e;
    e *= e;
    e
}

/// Smooth rational `tanh(x)` approximation strictly bounded in `[-1.0, 1.0]`.
#[inline]
fn tanh_f32(x: f32) -> f32 {
    if x >= 4.5 {
        return 1.0;
    }
    if x <= -4.5 {
        return -1.0;
    }
    let x2 = x * x;
    let num = x * (27.0 + x2);
    let den = 27.0 + 9.0 * x2;
    (num / den).clamp(-1.0, 1.0)
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_51_downmix_itd_and_ild_for_right_surround() {
        let cfg = SpatialConfig::new(48_000, ChannelLayout::Surround51);
        let mut dm = SpatialDownmixer::new(cfg);

        // Channel 5 is BR (+110 deg): right ear is ipsilateral, left ear is delayed (ITD > 0).
        let itd_br = dm.speaker_itd_samples(5);
        assert!(itd_br > 20.0 && itd_br < 40.0, "unexpected BR ITD: {}", itd_br);
        let (gl, gr) = dm.speaker_gains(5);
        assert!(gr > gl * 1.5, "expected right ear louder than left for BR: ({}, {})", gl, gr);

        // Feed a unit impulse into BR (ch 5) and measure peak arrival index in L vs R.
        let mut peak_l_idx = 0usize;
        let mut peak_r_idx = 0usize;
        let mut peak_l_val = 0.0f32;
        let mut peak_r_val = 0.0f32;

        for n in 0..96 {
            let mut frame = [0.0f32; 6];
            if n == 10 {
                frame[5] = 1.0;
            }
            let [l, r] = dm.process_frame(&frame);
            if l.abs() > peak_l_val {
                peak_l_val = l.abs();
                peak_l_idx = n;
            }
            if r.abs() > peak_r_val {
                peak_r_val = r.abs();
                peak_r_idx = n;
            }
        }

        assert_eq!(peak_r_idx, 10, "ipsilateral right ear should peak immediately");
        assert!(
            peak_l_idx > peak_r_idx + 15,
            "contralateral left ear should be delayed by ITD (L={}, R={})",
            peak_l_idx,
            peak_r_idx
        );
        assert!(peak_r_val > peak_l_val, "ILD + head shadow must attenuate contralateral ear");
    }

    #[test]
    fn test_71_downmix_energy_and_side_symmetry() {
        let cfg = SpatialConfig::new(48_000, ChannelLayout::Surround71);
        let mut dm = SpatialDownmixer::new(cfg);

        // Verify SL (-90 deg) and SR (+90 deg) have symmetric opposite ITDs (~31.5 samples at 48 kHz).
        let itd_sl = dm.speaker_itd_samples(6);
        let itd_sr = dm.speaker_itd_samples(7);
        assert!((itd_sl + itd_sr).abs() < 0.01, "SL/SR ITD must be symmetric: {} vs {}", itd_sl, itd_sr);
        assert!(itd_sr > 28.0 && itd_sr < 35.0, "90 deg ITD at 48 kHz should be ~31.5 samples, got {}", itd_sr);

        // Drive FC (ch 2) with a sine wave -> equal energy in L and R.
        let mut e_l = 0.0f32;
        let mut e_r = 0.0f32;
        for n in 0..256 {
            let mut frame = [0.0f32; 8];
            frame[2] = sin_f32(2.0 * PI * 440.0 * (n as f32) / 48_000.0);
            let [l, r] = dm.process_frame(&frame);
            e_l += l * l;
            e_r += r * r;
        }
        assert!(e_l > 1.0 && (e_l - e_r).abs() < 1e-4, "FC must produce balanced L/R energy");
    }

    #[test]
    fn test_lfe_lowpass_and_soft_clip_limiter() {
        let cfg = SpatialConfig::new(48_000, ChannelLayout::Surround51);
        let mut dm = SpatialDownmixer::new(cfg);

        // Compare LFE response at 60 Hz (passband) vs 4000 Hz (stopband).
        let mut e_low = 0.0f32;
        for n in 0..1024 {
            let mut frame = [0.0f32; 6];
            frame[3] = sin_f32(2.0 * PI * 60.0 * (n as f32) / 48_000.0);
            let [l, _] = dm.process_frame(&frame);
            e_low += l * l;
        }

        dm.reset();
        let mut e_high = 0.0f32;
        for n in 0..1024 {
            let mut frame = [0.0f32; 6];
            frame[3] = sin_f32(2.0 * PI * 4_000.0 * (n as f32) / 48_000.0);
            let [l, _] = dm.process_frame(&frame);
            e_high += l * l;
        }
        assert!(e_low > e_high * 50.0, "LFE LPF must strongly attenuate 4 kHz vs 60 Hz ({} vs {})", e_low, e_high);

        // Soft-clip limiter must strictly bound extreme overload to (-1.0, 1.0).
        let clipped_pos = soft_clip(12.0, 0.85);
        let clipped_neg = soft_clip(-12.0, 0.85);
        assert!(clipped_pos > 0.95 && clipped_pos <= 1.0);
        assert!(clipped_neg < -0.95 && clipped_neg >= -1.0);
        assert!((soft_clip(0.5, 0.85) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn test_bauer_headphone_crossfeed_low_vs_high_freq() {
        let mut cfg = SpatialConfig::new(48_000, ChannelLayout::Stereo);
        cfg.crossfeed = CrossfeedPreset::Default;
        let mut dm = SpatialDownmixer::new(cfg);

        // Hard-panned left-only 200 Hz tone -> significant crossfeed into right ear.
        let mut r_low_energy = 0.0f32;
        let mut l_low_energy = 0.0f32;
        for n in 0..1024 {
            let s = sin_f32(2.0 * PI * 200.0 * (n as f32) / 48_000.0);
            let [l, r] = dm.process_frame(&[s, 0.0]);
            l_low_energy += l * l;
            r_low_energy += r * r;
        }
        assert!(r_low_energy > l_low_energy * 0.05, "200 Hz should crossfeed into right ear");

        // Hard-panned left-only 8000 Hz tone -> much less crossfeed into right ear (LPF at 700 Hz).
        dm.reset();
        let mut r_high_energy = 0.0f32;
        for n in 0..1024 {
            let s = sin_f32(2.0 * PI * 8_000.0 * (n as f32) / 48_000.0);
            let [_, r] = dm.process_frame(&[s, 0.0]);
            r_high_energy += r * r;
        }
        assert!(
            r_low_energy > r_high_energy * 20.0,
            "Bauer crossfeed must attenuate high frequencies into opposite ear ({} vs {})",
            r_low_energy,
            r_high_energy
        );

        // Off preset -> zero bleed.
        dm.set_crossfeed(CrossfeedPreset::Off);
        dm.reset();
        let [l, r] = dm.process_frame(&[0.5, 0.0]);
        assert!((l - 0.5).abs() < 1e-6 && r == 0.0);
    }

    #[test]
    fn test_process_interleaved_batch() {
        let cfg = SpatialConfig::new(48_000, ChannelLayout::Surround51);
        let mut dm = SpatialDownmixer::new(cfg);
        let input = [0.5f32; 6 * 4]; // 4 frames of 5.1
        let mut out = [0.0f32; 2 * 4];
        let written = dm.process_interleaved(&input, &mut out);
        assert_eq!(written, 4);
        assert!(out.iter().all(|&s| s.is_finite() && s.abs() <= 1.0));
    }
}
