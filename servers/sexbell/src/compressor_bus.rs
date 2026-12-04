// SPDX-License-Identifier: GPL-3.0-only
//! Zero-alloc, zero-float OS-wide 2-band master bus dynamics processor for
//! SexBell (`48 kHz` stereo).
//!
//! Architecture:
//! - 2-band crossover split (`OnePole` 6 dB/oct complementary or
//!   `LinkwitzRiley2` 12 dB/oct all-pass flat sum) separating Low and High bands.
//! - Per-band stereo-linked Peak or RMS envelope follower with configurable
//!   attack and release time constants (ms).
//! - Pure-integer Q8 dB gain computer with threshold, ratio, and quadratic
//!   soft-knee gain reduction.
//! - Sidechain ducking bus (e.g., notifications/voice ducking background music)
//!   with independent threshold, ratio, max duck depth, and attack/release.
//! - Master makeup gain + brickwall ceiling clamp (never wraps or exceeds
//!   ceiling).
//!
//! Compiles both inside `servers/sexbell` (`#![no_std]`) and standalone on the
//! host via `rustc --edition=2021 --test`.

/// Unity gain in Q15 fixed-point (`1 << 15 = 32768`).
pub const Q15_ONE: i32 = 32_768;
/// Fractional bit shift for Q15 arithmetic.
pub const Q15_SHIFT: u32 = 15;
const Q15_HALF: i64 = (Q15_ONE as i64) / 2;

/// Fixed-point 1.0 dB in Q8 (`256 == 1.0 dB`).
pub const DB_Q8_ONE: i32 = 256;
/// Noise floor / silence representation in Q8 dB (`-96.0 dBFS`).
pub const MIN_DB_Q8: i32 = -96 * DB_Q8_ONE;
/// Default sample rate in Hz.
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 48_000;
/// Default crossover split frequency in Hz.
pub const DEFAULT_CROSSOVER_HZ: u32 = 250;
/// Default brickwall ceiling (~-0.1 dBFS).
pub const DEFAULT_CEILING_LINEAR: i32 = 32_440;

/// Safe pre-limiter `i32` headroom clamp.
const MIX_CLAMP_LIMIT: i64 = 262_144;

/// Helper to construct Q8 dB values from whole decibels (e.g. `db_q8(-12)`).
#[inline]
pub const fn db_q8(db: i32) -> i32 {
    db * DB_Q8_ONE
}

/// Helper to construct Q8 ratio values from `num / den` (e.g. `ratio_q8(4, 1)` for 4:1).
#[inline]
pub const fn ratio_q8(num: u16, den: u16) -> u16 {
    if den == 0 {
        return u16::MAX;
    }
    let r = ((num as u32) * 256) / (den as u32);
    if r < 256 {
        256
    } else if r > u16::MAX as u32 {
        u16::MAX
    } else {
        r as u16
    }
}

/// 2-band crossover filter topology.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossoverMode {
    /// 1-pole complementary crossover (`6 dB/oct`, exact bit-identical `lp + hp == x`).
    OnePole,
    /// 2-pole Linkwitz-Riley crossover (`12 dB/oct`, all-pass flat sum `lp2 - hp2`).
    LinkwitzRiley2,
}

/// Per-band level detector mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectorMode {
    /// Instantaneous stereo-linked peak magnitude `max(|L|, |R|)`.
    Peak,
    /// Stereo-linked RMS energy `sqrt((L^2 + R^2) / 2)`.
    Rms,
}

/// Per-band compressor configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BandCompressorConfig {
    /// Enable compression on this band.
    pub enabled: bool,
    /// Threshold in Q8 dBFS (e.g., `db_q8(-18)`).
    pub threshold_db_q8: i32,
    /// Compression ratio in Q8 (`256` = 1:1, `1024` = 4:1, `u16::MAX` = limiter).
    pub ratio_q8: u16,
    /// Soft-knee width in Q8 dB (`0` = hard knee, `db_q8(6)` = 6 dB knee).
    pub knee_db_q8: i32,
    /// Envelope attack time in milliseconds (`>= 1`).
    pub attack_ms: u16,
    /// Envelope release time in milliseconds (`>= 1`).
    pub release_ms: u16,
    /// Detector type (`Peak` or `Rms`).
    pub detector: DetectorMode,
    /// Band output makeup gain in Q8 dB.
    pub makeup_db_q8: i32,
}

impl BandCompressorConfig {
    /// Gentle low-band master bus default.
    pub const DEFAULT_LOW: Self = Self {
        enabled: true,
        threshold_db_q8: db_q8(-16),
        ratio_q8: ratio_q8(3, 1),
        knee_db_q8: db_q8(6),
        attack_ms: 15,
        release_ms: 140,
        detector: DetectorMode::Rms,
        makeup_db_q8: 0,
    };

    /// Gentle high-band master bus default.
    pub const DEFAULT_HIGH: Self = Self {
        enabled: true,
        threshold_db_q8: db_q8(-14),
        ratio_q8: ratio_q8(3, 1),
        knee_db_q8: db_q8(6),
        attack_ms: 5,
        release_ms: 90,
        detector: DetectorMode::Peak,
        makeup_db_q8: 0,
    };

    /// Sanitize parameters into safe operational bounds.
    pub const fn sanitized(self) -> Self {
        Self {
            enabled: self.enabled,
            threshold_db_q8: clamp_i32(self.threshold_db_q8, MIN_DB_Q8, 0),
            ratio_q8: if self.ratio_q8 < 256 { 256 } else { self.ratio_q8 },
            knee_db_q8: clamp_i32(self.knee_db_q8, 0, db_q8(24)),
            attack_ms: if self.attack_ms == 0 { 1 } else { self.attack_ms },
            release_ms: if self.release_ms == 0 { 1 } else { self.release_ms },
            detector: self.detector,
            makeup_db_q8: clamp_i32(self.makeup_db_q8, db_q8(-24), db_q8(24)),
        }
    }
}

/// Sidechain ducking configuration (e.g., notifications or voice ducking music).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SidechainConfig {
    /// Enable sidechain ducking.
    pub enabled: bool,
    /// Sidechain trigger threshold in Q8 dBFS (e.g., `db_q8(-24)`).
    pub threshold_db_q8: i32,
    /// Ducking ratio in Q8 (e.g., `ratio_q8(6, 1)`).
    pub ratio_q8: u16,
    /// Maximum ducking attenuation in Q8 dB (positive magnitude, e.g. `db_q8(12)` = up to -12 dB).
    pub max_duck_db_q8: i32,
    /// Soft-knee width in Q8 dB.
    pub knee_db_q8: i32,
    /// Fast duck attack time in milliseconds.
    pub attack_ms: u16,
    /// Smooth duck release time in milliseconds.
    pub release_ms: u16,
}

impl SidechainConfig {
    /// Default OS notification/voice ducking preset (disabled until activated).
    pub const DEFAULT: Self = Self {
        enabled: false,
        threshold_db_q8: db_q8(-24),
        ratio_q8: ratio_q8(6, 1),
        max_duck_db_q8: db_q8(12),
        knee_db_q8: db_q8(4),
        attack_ms: 5,
        release_ms: 200,
    };

    /// Sanitize sidechain parameters.
    pub const fn sanitized(self) -> Self {
        Self {
            enabled: self.enabled,
            threshold_db_q8: clamp_i32(self.threshold_db_q8, MIN_DB_Q8, 0),
            ratio_q8: if self.ratio_q8 < 256 { 256 } else { self.ratio_q8 },
            max_duck_db_q8: clamp_i32(self.max_duck_db_q8, 0, db_q8(48)),
            knee_db_q8: clamp_i32(self.knee_db_q8, 0, db_q8(24)),
            attack_ms: if self.attack_ms == 0 { 1 } else { self.attack_ms },
            release_ms: if self.release_ms == 0 { 1 } else { self.release_ms },
        }
    }
}

/// Top-level configuration for `MasterBusCompressor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MasterBusConfig {
    /// Sample rate in Hz (default `48_000`).
    pub sample_rate_hz: u32,
    /// Crossover split frequency in Hz (default `250`).
    pub crossover_hz: u32,
    /// Crossover topology (`OnePole` or `LinkwitzRiley2`).
    pub crossover_mode: CrossoverMode,
    /// Low-band compressor settings.
    pub low: BandCompressorConfig,
    /// High-band compressor settings.
    pub high: BandCompressorConfig,
    /// Sidechain ducking settings.
    pub sidechain: SidechainConfig,
    /// Master bus makeup gain in Q8 dB (`-24..=+24 dB`).
    pub master_makeup_db_q8: i32,
    /// Brickwall output ceiling in linear S16 units (`1..=32767`).
    pub ceiling_linear: i32,
    /// Global bypass flag.
    pub bypass: bool,
}

impl MasterBusConfig {
    /// Default OS-wide master bus dynamics configuration.
    pub const DEFAULT: Self = Self {
        sample_rate_hz: DEFAULT_SAMPLE_RATE_HZ,
        crossover_hz: DEFAULT_CROSSOVER_HZ,
        crossover_mode: CrossoverMode::LinkwitzRiley2,
        low: BandCompressorConfig::DEFAULT_LOW,
        high: BandCompressorConfig::DEFAULT_HIGH,
        sidechain: SidechainConfig::DEFAULT,
        master_makeup_db_q8: 0,
        ceiling_linear: DEFAULT_CEILING_LINEAR,
        bypass: false,
    };

    /// Sanitize all fields into valid ranges.
    pub const fn sanitized(self) -> Self {
        let sr = if self.sample_rate_hz < 8_000 {
            8_000
        } else if self.sample_rate_hz > 192_000 {
            192_000
        } else {
            self.sample_rate_hz
        };
        let max_fc = sr / 4;
        let fc = if self.crossover_hz < 20 {
            20
        } else if self.crossover_hz > max_fc {
            max_fc
        } else {
            self.crossover_hz
        };
        Self {
            sample_rate_hz: sr,
            crossover_hz: fc,
            crossover_mode: self.crossover_mode,
            low: self.low.sanitized(),
            high: self.high.sanitized(),
            sidechain: self.sidechain.sanitized(),
            master_makeup_db_q8: clamp_i32(self.master_makeup_db_q8, db_q8(-24), db_q8(24)),
            ceiling_linear: clamp_i32(self.ceiling_linear, 1, i16::MAX as i32),
            bypass: self.bypass,
        }
    }
}

impl Default for MasterBusConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Internal per-channel 1-pole / LR2 crossover filter state (Q15 fractional state).
#[derive(Clone, Copy)]
struct CrossoverChannelState {
    lp1_q15: i64,
    lp2_q15: i64,
    hp_lp_q15: i64,
}

impl CrossoverChannelState {
    const fn new() -> Self {
        Self {
            lp1_q15: 0,
            lp2_q15: 0,
            hp_lp_q15: 0,
        }
    }

    /// `coeff_q15` is the 1-pole `alpha` for `OnePole` and the TPT gain
    /// `G = g / (1 + g)` (see [`crossover_tpt_gain_q15`]) for `LinkwitzRiley2`.
    #[inline]
    fn split(&mut self, sample: i32, coeff_q15: i64, mode: CrossoverMode) -> (i32, i32) {
        let x_q15 = (sample as i64) << Q15_SHIFT;
        match mode {
            CrossoverMode::OnePole => {
                // y1 += alpha * (x - y1)
                let d1 = x_q15 - self.lp1_q15;
                self.lp1_q15 = self.lp1_q15.saturating_add(mul_q15(d1, coeff_q15));
                let low = round_shift_q15(self.lp1_q15);
                let high = (sample as i64) - low;
                (clamp_mix_i32(low), clamp_mix_i32(high))
            }
            CrossoverMode::LinkwitzRiley2 => {
                // Bilinear (TPT) 1-pole lowpass P and its complement 1 - P. With
                // LP2 = P^2 and HP2 = (1 - P)^2, LP2 - HP2 = 2P - 1, which is an
                // all-pass for a bilinear P, so the bands sum back at unit
                // magnitude at every frequency.
                let lp1 = tpt_lowpass(&mut self.lp1_q15, x_q15, coeff_q15);
                let hp1 = x_q15 - lp1;
                let lp2 = tpt_lowpass(&mut self.lp2_q15, lp1, coeff_q15);
                let hp2 = hp1 - tpt_lowpass(&mut self.hp_lp_q15, hp1, coeff_q15);
                // Invert highpass polarity so `low + high == LP2 - HP2`.
                let low = round_shift_q15(lp2);
                let high = round_shift_q15(-hp2);
                (clamp_mix_i32(low), clamp_mix_i32(high))
            }
        }
    }
}

/// Internal stereo-linked envelope follower state.
#[derive(Clone, Copy)]
struct EnvelopeFollower {
    /// Smoothed envelope in linear Q15 units (for Peak) or mean-square (for RMS).
    env_q15: u64,
    /// Attack smoothing coefficient in Q15 (`0..=32768`).
    attack_alpha_q15: u64,
    /// Release smoothing coefficient in Q15 (`0..=32768`).
    release_alpha_q15: u64,
    /// Last computed gain reduction in Q8 dB (non-negative magnitude).
    last_gr_db_q8: i32,
}

impl EnvelopeFollower {
    const fn new(attack_alpha_q15: u64, release_alpha_q15: u64) -> Self {
        Self {
            env_q15: 0,
            attack_alpha_q15,
            release_alpha_q15,
            last_gr_db_q8: 0,
        }
    }

    fn reset(&mut self) {
        self.env_q15 = 0;
        self.last_gr_db_q8 = 0;
    }

    #[inline]
    fn update_peak(&mut self, left: i32, right: i32) -> u32 {
        let abs_l = (left as i64).unsigned_abs();
        let abs_r = (right as i64).unsigned_abs();
        let peak = if abs_l > abs_r { abs_l } else { abs_r };
        let target = peak << Q15_SHIFT;
        if target > self.env_q15 {
            let diff = target - self.env_q15;
            self.env_q15 = self
                .env_q15
                .saturating_add((diff.saturating_mul(self.attack_alpha_q15)) >> Q15_SHIFT);
        } else {
            let diff = self.env_q15 - target;
            self.env_q15 = self
                .env_q15
                .saturating_sub((diff.saturating_mul(self.release_alpha_q15)) >> Q15_SHIFT);
        }
        let lin = self.env_q15 >> Q15_SHIFT;
        if lin > u32::MAX as u64 {
            u32::MAX
        } else {
            lin as u32
        }
    }

    #[inline]
    fn update_rms(&mut self, left: i32, right: i32) -> u32 {
        let al = (left as i64).unsigned_abs();
        let ar = (right as i64).unsigned_abs();
        let mean_sq = (al.saturating_mul(al).saturating_add(ar.saturating_mul(ar))) >> 1;
        if mean_sq > self.env_q15 {
            let diff = mean_sq - self.env_q15;
            self.env_q15 = self
                .env_q15
                .saturating_add((diff.saturating_mul(self.attack_alpha_q15)) >> Q15_SHIFT);
        } else {
            let diff = self.env_q15 - mean_sq;
            self.env_q15 = self
                .env_q15
                .saturating_sub((diff.saturating_mul(self.release_alpha_q15)) >> Q15_SHIFT);
        }
        let rms = isqrt_u64(self.env_q15);
        if rms > u32::MAX as u64 {
            u32::MAX
        } else {
            rms as u32
        }
    }
}

/// Zero-alloc OS-wide 2-band master bus compressor with sidechain ducking and
/// brickwall ceiling.
pub struct MasterBusCompressor {
    config: MasterBusConfig,
    crossover_alpha_q15: i64,
    crossover_tpt_g_q15: i64,
    xover_l: CrossoverChannelState,
    xover_r: CrossoverChannelState,
    low_env: EnvelopeFollower,
    high_env: EnvelopeFollower,
    duck_env: EnvelopeFollower,
    low_makeup_q15: u32,
    high_makeup_q15: u32,
    master_makeup_q15: u32,
}

impl MasterBusCompressor {
    /// Construct a new `MasterBusCompressor` with default master bus settings.
    pub fn new() -> Self {
        Self::with_config(MasterBusConfig::DEFAULT)
    }

    /// Construct a new `MasterBusCompressor` from a `MasterBusConfig`.
    pub fn with_config(config: MasterBusConfig) -> Self {
        let cfg = config.sanitized();
        let xover_alpha = crossover_alpha_q15(cfg.crossover_hz, cfg.sample_rate_hz);
        let low_env = EnvelopeFollower::new(
            time_ms_to_alpha_q15(cfg.low.attack_ms, cfg.sample_rate_hz),
            time_ms_to_alpha_q15(cfg.low.release_ms, cfg.sample_rate_hz),
        );
        let high_env = EnvelopeFollower::new(
            time_ms_to_alpha_q15(cfg.high.attack_ms, cfg.sample_rate_hz),
            time_ms_to_alpha_q15(cfg.high.release_ms, cfg.sample_rate_hz),
        );
        let duck_env = EnvelopeFollower::new(
            time_ms_to_alpha_q15(cfg.sidechain.attack_ms, cfg.sample_rate_hz),
            time_ms_to_alpha_q15(cfg.sidechain.release_ms, cfg.sample_rate_hz),
        );
        Self {
            config: cfg,
            crossover_alpha_q15: xover_alpha,
            crossover_tpt_g_q15: crossover_tpt_gain_q15(cfg.crossover_hz, cfg.sample_rate_hz),
            xover_l: CrossoverChannelState::new(),
            xover_r: CrossoverChannelState::new(),
            low_env,
            high_env,
            duck_env,
            low_makeup_q15: db_q8_to_gain_q15(cfg.low.makeup_db_q8),
            high_makeup_q15: db_q8_to_gain_q15(cfg.high.makeup_db_q8),
            master_makeup_q15: db_q8_to_gain_q15(cfg.master_makeup_db_q8),
        }
    }

    /// Update configuration without clearing filter/envelope history.
    pub fn set_config(&mut self, config: MasterBusConfig) {
        let cfg = config.sanitized();
        self.config = cfg;
        self.crossover_alpha_q15 = crossover_alpha_q15(cfg.crossover_hz, cfg.sample_rate_hz);
        self.crossover_tpt_g_q15 = crossover_tpt_gain_q15(cfg.crossover_hz, cfg.sample_rate_hz);
        self.low_env.attack_alpha_q15 =
            time_ms_to_alpha_q15(cfg.low.attack_ms, cfg.sample_rate_hz);
        self.low_env.release_alpha_q15 =
            time_ms_to_alpha_q15(cfg.low.release_ms, cfg.sample_rate_hz);
        self.high_env.attack_alpha_q15 =
            time_ms_to_alpha_q15(cfg.high.attack_ms, cfg.sample_rate_hz);
        self.high_env.release_alpha_q15 =
            time_ms_to_alpha_q15(cfg.high.release_ms, cfg.sample_rate_hz);
        self.duck_env.attack_alpha_q15 =
            time_ms_to_alpha_q15(cfg.sidechain.attack_ms, cfg.sample_rate_hz);
        self.duck_env.release_alpha_q15 =
            time_ms_to_alpha_q15(cfg.sidechain.release_ms, cfg.sample_rate_hz);
        self.low_makeup_q15 = db_q8_to_gain_q15(cfg.low.makeup_db_q8);
        self.high_makeup_q15 = db_q8_to_gain_q15(cfg.high.makeup_db_q8);
        self.master_makeup_q15 = db_q8_to_gain_q15(cfg.master_makeup_db_q8);
    }

    /// Return the active sanitized configuration.
    #[inline]
    pub const fn config(&self) -> MasterBusConfig {
        self.config
    }

    /// Return whether the master bus compressor is bypassed.
    #[inline]
    pub const fn is_bypassed(&self) -> bool {
        self.config.bypass
    }

    /// Clear crossover and envelope follower states.
    pub fn reset_state(&mut self) {
        self.xover_l = CrossoverChannelState::new();
        self.xover_r = CrossoverChannelState::new();
        self.low_env.reset();
        self.high_env.reset();
        self.duck_env.reset();
    }

    /// Latest low-band gain reduction magnitude in Q8 dB (`>= 0`).
    #[inline]
    pub const fn low_gain_reduction_db_q8(&self) -> i32 {
        self.low_env.last_gr_db_q8
    }

    /// Latest high-band gain reduction magnitude in Q8 dB (`>= 0`).
    #[inline]
    pub const fn high_gain_reduction_db_q8(&self) -> i32 {
        self.high_env.last_gr_db_q8
    }

    /// Latest sidechain ducking gain reduction magnitude in Q8 dB (`>= 0`).
    #[inline]
    pub const fn duck_gain_reduction_db_q8(&self) -> i32 {
        self.duck_env.last_gr_db_q8
    }

    /// Process stereo `i32` frames in-place without an external sidechain signal.
    pub fn process_i32_stereo(&mut self, frames: &mut [[i32; 2]]) {
        self.process_i32_stereo_with_sidechain(frames, &[]);
    }

    /// Process stereo `i32` frames in-place with an optional stereo sidechain
    /// buffer (e.g., notification chime or voice stream). If `sidechain` is
    /// shorter than `frames`, trailing sidechain frames are treated as silence
    /// so the ducking envelope releases smoothly.
    pub fn process_i32_stereo_with_sidechain(
        &mut self,
        frames: &mut [[i32; 2]],
        sidechain: &[[i32; 2]],
    ) {
        if self.config.bypass || frames.is_empty() {
            return;
        }

        let xover_mode = self.config.crossover_mode;
        let xover_alpha = match xover_mode {
            CrossoverMode::OnePole => self.crossover_alpha_q15,
            CrossoverMode::LinkwitzRiley2 => self.crossover_tpt_g_q15,
        };
        let low_cfg = self.config.low;
        let high_cfg = self.config.high;
        let sc_cfg = self.config.sidechain;
        let ceiling = self.config.ceiling_linear as i64;

        for (i, frame) in frames.iter_mut().enumerate() {
            let (low_l, high_l) = self.xover_l.split(frame[0], xover_alpha, xover_mode);
            let (low_r, high_r) = self.xover_r.split(frame[1], xover_alpha, xover_mode);

            // Low-band dynamics.
            let low_gain_q15 = if low_cfg.enabled {
                let env_lin = match low_cfg.detector {
                    DetectorMode::Peak => self.low_env.update_peak(low_l, low_r),
                    DetectorMode::Rms => self.low_env.update_rms(low_l, low_r),
                };
                let gr_db = compute_gain_reduction_db_q8(
                    lin_to_db_q8(env_lin),
                    low_cfg.threshold_db_q8,
                    low_cfg.ratio_q8,
                    low_cfg.knee_db_q8,
                );
                self.low_env.last_gr_db_q8 = gr_db;
                mul_gain_q15(db_q8_to_gain_q15(-gr_db), self.low_makeup_q15)
            } else {
                self.low_env.last_gr_db_q8 = 0;
                self.low_makeup_q15
            };

            // High-band dynamics.
            let high_gain_q15 = if high_cfg.enabled {
                let env_lin = match high_cfg.detector {
                    DetectorMode::Peak => self.high_env.update_peak(high_l, high_r),
                    DetectorMode::Rms => self.high_env.update_rms(high_l, high_r),
                };
                let gr_db = compute_gain_reduction_db_q8(
                    lin_to_db_q8(env_lin),
                    high_cfg.threshold_db_q8,
                    high_cfg.ratio_q8,
                    high_cfg.knee_db_q8,
                );
                self.high_env.last_gr_db_q8 = gr_db;
                mul_gain_q15(db_q8_to_gain_q15(-gr_db), self.high_makeup_q15)
            } else {
                self.high_env.last_gr_db_q8 = 0;
                self.high_makeup_q15
            };

            // Sidechain ducking envelope.
            let duck_gain_q15 = if sc_cfg.enabled {
                let sc = if i < sidechain.len() {
                    sidechain[i]
                } else {
                    [0, 0]
                };
                let sc_lin = self.duck_env.update_peak(sc[0], sc[1]);
                let raw_duck_db = compute_gain_reduction_db_q8(
                    lin_to_db_q8(sc_lin),
                    sc_cfg.threshold_db_q8,
                    sc_cfg.ratio_q8,
                    sc_cfg.knee_db_q8,
                );
                let duck_db = raw_duck_db.min(sc_cfg.max_duck_db_q8);
                self.duck_env.last_gr_db_q8 = duck_db;
                db_q8_to_gain_q15(-duck_db)
            } else {
                self.duck_env.last_gr_db_q8 = 0;
                Q15_ONE as u32
            };

            // Sum compressed bands.
            let sum_l = apply_gain_q15(low_l, low_gain_q15)
                .saturating_add(apply_gain_q15(high_l, high_gain_q15));
            let sum_r = apply_gain_q15(low_r, low_gain_q15)
                .saturating_add(apply_gain_q15(high_r, high_gain_q15));

            // Apply sidechain ducking + master makeup gain.
            let master_gain = mul_gain_q15(duck_gain_q15, self.master_makeup_q15);
            let out_l = round_shift_q15(sum_l.saturating_mul(master_gain as i64));
            let out_r = round_shift_q15(sum_r.saturating_mul(master_gain as i64));

            // Brickwall ceiling clamp.
            frame[0] = clamp_i64(out_l, -ceiling, ceiling) as i32;
            frame[1] = clamp_i64(out_r, -ceiling, ceiling) as i32;
        }
    }

    /// Process stereo `i16` PCM frames in-place with an optional `i16` sidechain.
    pub fn process_i16_stereo_with_sidechain(
        &mut self,
        frames: &mut [[i16; 2]],
        sidechain: &[[i16; 2]],
    ) {
        if self.config.bypass || frames.is_empty() {
            return;
        }
        let mut main_buf = [[0i32; 2]; 64];
        let mut sc_buf = [[0i32; 2]; 64];
        let mut offset = 0;
        while offset < frames.len() {
            let n = (frames.len() - offset).min(64);
            for i in 0..n {
                main_buf[i] = [frames[offset + i][0] as i32, frames[offset + i][1] as i32];
                if offset + i < sidechain.len() {
                    sc_buf[i] = [
                        sidechain[offset + i][0] as i32,
                        sidechain[offset + i][1] as i32,
                    ];
                } else {
                    sc_buf[i] = [0, 0];
                }
            }
            self.process_i32_stereo_with_sidechain(&mut main_buf[..n], &sc_buf[..n]);
            for i in 0..n {
                frames[offset + i] = [
                    clamp_i64(main_buf[i][0] as i64, i16::MIN as i64, i16::MAX as i64) as i16,
                    clamp_i64(main_buf[i][1] as i64, i16::MIN as i64, i16::MAX as i64) as i16,
                ];
            }
            offset += n;
        }
    }
}

impl Default for MasterBusCompressor {
    fn default() -> Self {
        Self::new()
    }
}

// ── Pure-Integer Fixed-Point DSP Math ─────────────────────────────────

/// 16-entry `log2(1 + i/16)` table in Q16 (`0..=65536`).
const LOG2_LUT_Q16: [u32; 17] = [
    0, 5_732, 11_136, 16_248, 21_098, 25_711, 30_109, 34_312, 38_336, 42_196, 45_904, 49_472,
    52_911, 56_229, 59_434, 62_534, 65_536,
];

/// 16-entry `2^(i/16)` table in Q15 (`32768..=65536`).
const EXP2_LUT_Q15: [u32; 17] = [
    32_768, 34_219, 35_734, 37_316, 38_968, 40_693, 42_495, 44_376, 46_341, 48_393, 50_535,
    52_773, 55_109, 57_549, 60_097, 62_757, 65_536,
];

/// Convert a linear amplitude (`32768 == 0 dBFS`) to Q8 dBFS (`256 == 1 dB`).
pub fn lin_to_db_q8(linear: u32) -> i32 {
    if linear == 0 {
        return MIN_DB_Q8;
    }
    let msb = 31 - linear.leading_zeros();
    let frac_q16 = if msb >= 16 {
        (linear >> (msb - 16)) & 0xFFFF
    } else {
        (linear << (16 - msb)) & 0xFFFF
    };
    let idx = (frac_q16 >> 12) as usize; // 0..=15
    let rem = frac_q16 & 0x0FFF; // 12-bit interpolation weight
    let y0 = LOG2_LUT_Q16[idx];
    let y1 = LOG2_LUT_Q16[idx + 1];
    let log2_frac = y0 + (((y1 - y0) * rem) >> 12);

    // log2(linear / 32768) in Q16.
    let log2_q16 = (((msb as i64) - 15) << 16) + (log2_frac as i64);
    // 20 * log10(2) * 256 * 256 ≈ 394566.03 -> shift right 24 to get Q8 dB.
    let db = (log2_q16 * 394_566) >> 24;
    clamp_i32(db as i32, MIN_DB_Q8, db_q8(48))
}

/// Convert a Q8 dB value (`256 == 1 dB`) to a Q15 linear gain (`32768 == 1.0`).
pub fn db_q8_to_gain_q15(val_db_q8: i32) -> u32 {
    if val_db_q8 == 0 {
        return Q15_ONE as u32;
    }
    if val_db_q8 <= MIN_DB_Q8 {
        return 0;
    }
    let clamped = clamp_i32(val_db_q8, MIN_DB_Q8, db_q8(36));
    // octaves_q16 = db_q8 * (256 / 6.020599913) = (db_q8 * 10885) >> 8
    let oct_q16 = ((clamped as i64) * 10_885) >> 8;
    let int_part = oct_q16 >> 16; // arithmetic floor
    let frac_q16 = (oct_q16 & 0xFFFF) as u32;

    let idx = (frac_q16 >> 12) as usize;
    let rem = frac_q16 & 0x0FFF;
    let y0 = EXP2_LUT_Q15[idx];
    let y1 = EXP2_LUT_Q15[idx + 1];
    let mantissa_q15 = (y0 + (((y1 - y0) * rem) >> 12)) as u64;

    if int_part >= 0 {
        let shift = (int_part as u32).min(15);
        let scaled = mantissa_q15 << shift;
        if scaled > (1u64 << 24) {
            1u32 << 24
        } else {
            scaled as u32
        }
    } else {
        let shift = (-int_part) as u32;
        if shift >= 31 {
            0
        } else {
            ((mantissa_q15 + (1u64 << (shift - 1))) >> shift) as u32
        }
    }
}

/// Compute soft-knee gain reduction magnitude in Q8 dB (`>= 0`).
pub fn compute_gain_reduction_db_q8(
    env_db_q8: i32,
    threshold_db_q8: i32,
    ratio_q8: u16,
    knee_db_q8: i32,
) -> i32 {
    if ratio_q8 <= 256 {
        return 0;
    }
    let over = env_db_q8 - threshold_db_q8;
    let half_knee = knee_db_q8 / 2;

    if knee_db_q8 <= 0 {
        if over <= 0 {
            return 0;
        }
        return hard_knee_gr(over, ratio_q8);
    }

    if over <= -half_knee {
        0
    } else if over >= half_knee {
        hard_knee_gr(over, ratio_q8)
    } else {
        // Quadratic soft knee: gr = (1 - 1/R) * (over + W/2)^2 / (2 * W)
        let x = (over + half_knee) as i64;
        let w2 = (2 * knee_db_q8) as i64;
        let r = ratio_q8 as i64;
        // (1 - 256/r) = (r - 256) / r
        let num = x * x * (r - 256);
        let den = w2 * r;
        if den <= 0 {
            0
        } else {
            (num / den) as i32
        }
    }
}

#[inline]
const fn hard_knee_gr(over_db_q8: i32, ratio_q8: u16) -> i32 {
    if ratio_q8 == u16::MAX {
        return over_db_q8;
    }
    let over = over_db_q8 as i64;
    let r = ratio_q8 as i64;
    let out_over = (over * 256) / r;
    (over - out_over) as i32
}

/// Compute 1-pole crossover smoothing coefficient `alpha` in Q15:
/// `alpha = (2*pi*fc) / (fs + 2*pi*fc)`.
const fn crossover_alpha_q15(fc_hz: u32, fs_hz: u32) -> i64 {
    let omega_milli = 6_283u64 * (fc_hz as u64);
    let denom = 1_000u64 * (fs_hz as u64) + omega_milli;
    if denom == 0 {
        return Q15_ONE as i64;
    }
    let alpha = (omega_milli * (Q15_ONE as u64) + (denom / 2)) / denom;
    if alpha == 0 {
        1
    } else if alpha > Q15_ONE as u64 {
        Q15_ONE as i64
    } else {
        alpha as i64
    }
}

/// Compute 1-pole envelope smoothing coefficient `alpha` in Q15 from time
/// constant in ms: `alpha = 1 / (1 + tau_samples)`.
const fn time_ms_to_alpha_q15(time_ms: u16, fs_hz: u32) -> u64 {
    let tau_samples = ((time_ms as u64) * (fs_hz as u64)) / 1_000;
    let denom = 1 + tau_samples;
    let alpha = ((Q15_ONE as u64) + (denom / 2)) / denom;
    if alpha == 0 {
        1
    } else if alpha > Q15_ONE as u64 {
        Q15_ONE as u64
    } else {
        alpha
    }
}

/// One step of a zero-delay-feedback (TPT) 1-pole lowpass with state `s`:
/// `v = G (x - s); y = v + s; s = y + v`.
#[inline]
fn tpt_lowpass(state: &mut i64, x: i64, g_q15: i64) -> i64 {
    let v = mul_q15(x.saturating_sub(*state), g_q15);
    let y = v.saturating_add(*state);
    *state = y.saturating_add(v);
    y
}

/// TPT 1-pole gain `G = g / (1 + g)` in Q15, with `g = tan(pi * fc / fs)`.
/// `fc <= fs / 4` after sanitizing, so `pi * fc / fs <= pi / 4` and a Taylor
/// series in Q30 is accurate to well under 0.1 %.
const fn crossover_tpt_gain_q15(fc_hz: u32, fs_hz: u32) -> i64 {
    if fs_hz == 0 {
        return Q15_ONE as i64 / 2;
    }
    const PI_Q30: u64 = 3_373_259_426;
    const ONE_Q30: u64 = 1 << 30;
    let x = PI_Q30 * fc_hz as u64 / fs_hz as u64;
    let x2 = (x * x) >> 30;
    // tan x = x (1 + x^2/3 + 2x^4/15 + 17x^6/315 + 62x^8/2835 + 1382x^10/155925)
    let x4 = (x2 * x2) >> 30;
    let x6 = (x4 * x2) >> 30;
    let x8 = (x4 * x4) >> 30;
    let x10 = (x8 * x2) >> 30;
    let series = ONE_Q30 + x2 / 3 + 2 * x4 / 15 + 17 * x6 / 315 + 62 * x8 / 2_835
        + 1_382 * x10 / 155_925;
    let g = (x * series) >> 30;
    let gq = ((g << 15) + (ONE_Q30 + g) / 2) / (ONE_Q30 + g);
    if gq == 0 {
        1
    } else {
        gq as i64
    }
}

#[inline]
const fn mul_q15(a: i64, b_q15: i64) -> i64 {
    round_shift_q15(a.saturating_mul(b_q15))
}

#[inline]
const fn apply_gain_q15(sample: i32, gain_q15: u32) -> i64 {
    round_shift_q15((sample as i64).saturating_mul(gain_q15 as i64))
}

#[inline]
const fn mul_gain_q15(a_q15: u32, b_q15: u32) -> u32 {
    let prod = (a_q15 as u64).saturating_mul(b_q15 as u64);
    let rounded = prod.saturating_add(Q15_HALF as u64) >> Q15_SHIFT;
    if rounded > (1u64 << 24) {
        1u32 << 24
    } else {
        rounded as u32
    }
}

#[inline]
const fn round_shift_q15(acc: i64) -> i64 {
    if acc >= 0 {
        acc.saturating_add(Q15_HALF) >> Q15_SHIFT
    } else {
        let mag = acc.unsigned_abs();
        let rounded = mag.saturating_add(Q15_HALF as u64) >> Q15_SHIFT;
        -(rounded as i64)
    }
}

#[inline]
const fn clamp_i32(v: i32, lo: i32, hi: i32) -> i32 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

#[inline]
const fn clamp_i64(v: i64, lo: i64, hi: i64) -> i64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

#[inline]
const fn clamp_mix_i32(v: i64) -> i32 {
    clamp_i64(v, -MIX_CLAMP_LIMIT, MIX_CLAMP_LIMIT) as i32
}

#[inline]
const fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let shift = (64 - n.leading_zeros() + 1) / 2;
    let mut x = 1u64 << shift;
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_point_db_conversions_are_accurate() {
        assert_eq!(lin_to_db_q8(32_768), 0);
        assert_eq!(db_q8_to_gain_q15(0), 32_768);
        assert_eq!(lin_to_db_q8(0), MIN_DB_Q8);

        // -6.02 dB == 0.5x linear (16384).
        let db_half = lin_to_db_q8(16_384);
        assert!((db_half - (-1_541)).abs() <= 4, "got {db_half}");
        let gain_half = db_q8_to_gain_q15(db_half) as i32;
        assert!((gain_half - 16_384).abs() <= 64, "got {gain_half}");

        // -12.04 dB == 0.25x linear (8192).
        let db_quarter = lin_to_db_q8(8_192);
        assert!((db_quarter - (-3_082)).abs() <= 6, "got {db_quarter}");
        let gain_quarter = db_q8_to_gain_q15(db_quarter) as i32;
        assert!((gain_quarter - 8_192).abs() <= 64, "got {gain_quarter}");
    }

    #[test]
    fn compressor_reduces_gain_above_threshold_and_passes_below() {
        let cfg = MasterBusConfig {
            crossover_mode: CrossoverMode::OnePole,
            low: BandCompressorConfig {
                enabled: true,
                threshold_db_q8: db_q8(-12),
                ratio_q8: ratio_q8(4, 1),
                knee_db_q8: 0, // hard knee for exact verification
                attack_ms: 1,
                release_ms: 50,
                detector: DetectorMode::Peak,
                makeup_db_q8: 0,
            },
            high: BandCompressorConfig {
                enabled: true,
                threshold_db_q8: db_q8(-12),
                ratio_q8: ratio_q8(4, 1),
                knee_db_q8: 0,
                attack_ms: 1,
                release_ms: 50,
                detector: DetectorMode::Peak,
                makeup_db_q8: 0,
            },
            sidechain: SidechainConfig::DEFAULT,
            master_makeup_db_q8: 0,
            ceiling_linear: 32_767,
            ..MasterBusConfig::DEFAULT
        };

        let mut comp = MasterBusCompressor::with_config(cfg);

        // Quiet signal at ~-24 dBFS (2048) is well below -12 dBFS threshold:
        // must pass with 0 dB gain reduction.
        let mut quiet = [[2_048i32, 2_048]; 512];
        comp.process_i32_stereo(&mut quiet);
        assert_eq!(comp.low_gain_reduction_db_q8(), 0);
        assert_eq!(comp.high_gain_reduction_db_q8(), 0);
        assert!(
            (quiet[511][0] - 2_048).abs() <= 2,
            "below-threshold signal altered: {}",
            quiet[511][0]
        );

        // Loud DC/low-band signal at ~0 dBFS (32000) is +12 dB over -12 dB threshold.
        // At 4:1 ratio, expected gain reduction is ~9 dB (output ~11350).
        comp.reset_state();
        let mut loud = [[32_000i32, 32_000]; 4_096];
        comp.process_i32_stereo(&mut loud);
        let gr_db = comp.low_gain_reduction_db_q8();
        assert!(
            gr_db >= db_q8(8) && gr_db <= db_q8(10),
            "expected ~9 dB GR, got {:.2} dB",
            gr_db as f32 / 256.0
        );
        let steady = loud[4_095][0];
        assert!(
            steady < 14_000 && steady > 9_000,
            "compressed level out of expected range: {steady}"
        );
    }

    #[test]
    fn soft_knee_transition_is_smooth_and_monotonic() {
        let thresh = db_q8(-12);
        let ratio = ratio_q8(4, 1);
        let knee = db_q8(6);

        // Below knee (-15 dB): 0 GR.
        assert_eq!(compute_gain_reduction_db_q8(db_q8(-16), thresh, ratio, knee), 0);
        assert_eq!(compute_gain_reduction_db_q8(db_q8(-15), thresh, ratio, knee), 0);

        // Inside knee (-15..-9 dB): strictly increasing, less than hard-knee at 0 over.
        let mut prev = 0;
        for db in -14..=-9 {
            let gr = compute_gain_reduction_db_q8(db_q8(db), thresh, ratio, knee);
            assert!(gr > prev, "soft knee must be strictly increasing at {db} dB");
            prev = gr;
        }

        // Above knee (-6 dB = +6 dB over): matches hard-knee 6 * (1 - 1/4) = 4.5 dB.
        let gr_above = compute_gain_reduction_db_q8(db_q8(-6), thresh, ratio, knee);
        assert!((gr_above - (4 * 256 + 128)).abs() <= 2, "got {gr_above}");
    }

    #[test]
    fn sidechain_ducking_attacks_and_releases_cleanly() {
        let mut cfg = MasterBusConfig::DEFAULT;
        cfg.crossover_mode = CrossoverMode::OnePole;
        cfg.low.enabled = false;
        cfg.high.enabled = false;
        cfg.sidechain = SidechainConfig {
            enabled: true,
            threshold_db_q8: db_q8(-24),
            ratio_q8: ratio_q8(8, 1),
            max_duck_db_q8: db_q8(12),
            knee_db_q8: 0,
            attack_ms: 2,
            release_ms: 20,
        };
        cfg.ceiling_linear = 32_767;

        let mut comp = MasterBusCompressor::with_config(cfg);

        // Phase 1: loud notification chime on sidechain ducks background music.
        let mut music = [[16_000i32, -16_000]; 2_048];
        let chime = [[28_000i32, 28_000]; 2_048];
        comp.process_i32_stereo_with_sidechain(&mut music, &chime);

        let ducked_gr = comp.duck_gain_reduction_db_q8();
        assert!(
            ducked_gr >= db_q8(11),
            "expected ~12 dB ducking GR, got {ducked_gr}"
        );
        // -12 dB on 16000 ≈ 4019.
        assert!(
            music[2_047][0] < 5_000 && music[2_047][0] > 3_200,
            "ducked music amplitude unexpected: {}",
            music[2_047][0]
        );

        // Phase 2: sidechain goes silent; music recovers back toward unity (16000).
        let mut recovery = [[16_000i32, -16_000]; 8_192];
        comp.process_i32_stereo_with_sidechain(&mut recovery, &[]);
        assert!(
            comp.duck_gain_reduction_db_q8() < db_q8(1),
            "sidechain did not release: GR={}",
            comp.duck_gain_reduction_db_q8()
        );
        assert!(
            recovery[8_191][0] > 15_000,
            "music did not recover after sidechain ended: {}",
            recovery[8_191][0]
        );
    }

    #[test]
    fn makeup_gain_and_brickwall_ceiling_prevent_overflow() {
        let mut cfg = MasterBusConfig::DEFAULT;
        cfg.low.enabled = false;
        cfg.high.enabled = false;
        cfg.master_makeup_db_q8 = db_q8(18);
        cfg.ceiling_linear = 28_000;

        let mut comp = MasterBusCompressor::with_config(cfg);
        let mut hot = [[20_000i32, -20_000]; 256];
        comp.process_i32_stereo(&mut hot);

        for &[l, r] in &hot {
            assert!(l <= 28_000 && l >= -28_000, "left exceeded ceiling: {l}");
            assert!(r <= 28_000 && r >= -28_000, "right exceeded ceiling: {r}");
        }
        assert_eq!(hot[255], [28_000, -28_000]);
    }

    #[test]
    fn two_band_crossover_separates_low_and_high_energy() {
        let mut cfg = MasterBusConfig::DEFAULT;
        cfg.crossover_hz = 300;
        cfg.crossover_mode = CrossoverMode::LinkwitzRiley2;
        cfg.low.threshold_db_q8 = db_q8(-12);
        cfg.low.ratio_q8 = ratio_q8(6, 1);
        cfg.low.attack_ms = 2;
        cfg.high.threshold_db_q8 = db_q8(-12);
        cfg.high.ratio_q8 = ratio_q8(6, 1);
        cfg.high.attack_ms = 2;

        // Pure DC/sub-bass drives low band GR while high band stays at 0 GR.
        let mut comp = MasterBusCompressor::with_config(cfg);
        let mut dc = [[28_000i32, 28_000]; 4_096];
        comp.process_i32_stereo(&mut dc);
        assert!(comp.low_gain_reduction_db_q8() > db_q8(6));
        assert_eq!(comp.high_gain_reduction_db_q8(), 0);

        // Nyquist alternating tone (+28000 / -28000) drives high band GR while low band stays 0.
        comp.reset_state();
        let mut nyq = [[0i32; 2]; 4_096];
        for (i, f) in nyq.iter_mut().enumerate() {
            let v = if i % 2 == 0 { 28_000 } else { -28_000 };
            *f = [v, v];
        }
        comp.process_i32_stereo(&mut nyq);
        assert!(comp.high_gain_reduction_db_q8() > db_q8(6));
        assert_eq!(comp.low_gain_reduction_db_q8(), 0);
    }

    /// RMS of `low + high` over RMS of the input, over the last half of a sine
    /// run through the LR2 split.
    fn lr2_sum_gain(freq_hz: u32, fc_hz: u32, fs_hz: u32, amp: f64) -> f64 {
        let g = crossover_tpt_gain_q15(fc_hz, fs_hz);
        let mut st = CrossoverChannelState::new();
        // The measured half (4800 samples) holds whole cycles of every test tone.
        let n = 9_600;
        let (mut sum_in, mut sum_out) = (0f64, 0f64);
        for i in 0..n {
            let ph = 2.0 * core::f64::consts::PI * freq_hz as f64 * i as f64 / fs_hz as f64;
            let x = (amp * ph.sin()) as i32;
            let (lo, hi) = st.split(x, g, CrossoverMode::LinkwitzRiley2);
            if i >= n / 2 {
                sum_in += (x as f64) * (x as f64);
                sum_out += ((lo + hi) as f64) * ((lo + hi) as f64);
            }
        }
        (sum_out / sum_in).sqrt()
    }

    #[test]
    fn lr2_bands_sum_to_unit_magnitude() {
        for &fc in &[300u32, 1_000, 12_000] {
            for &f in &[50u32, 300, 1_000, 3_000, 8_000, 12_000, 18_000] {
                let gain = lr2_sum_gain(f, fc, 48_000, 16_000.0);
                // Within about 0.1 dB of unity.
                assert!((gain - 1.0).abs() < 0.012, "fc={fc} f={f}: sum gain {gain}");
            }
        }
    }

    #[test]
    fn tpt_gain_matches_tan_formula() {
        for &(fc, fs) in &[(20u32, 48_000u32), (300, 48_000), (12_000, 48_000), (2_000, 8_000)] {
            let t = (core::f64::consts::PI * fc as f64 / fs as f64).tan();
            let want = t / (1.0 + t) * 32_768.0;
            let got = crossover_tpt_gain_q15(fc, fs) as f64;
            assert!((got - want).abs() <= 2.0, "fc={fc} fs={fs}: {got} vs {want}");
        }
    }
}
