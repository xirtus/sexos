// SPDX-License-Identifier: GPL-3.0-only
//! 4K proxy-clip planner and exact rational frame-rate conformer for Splicy.
//!
//! `no_std`-compatible and `#![forbid(unsafe_code)]`:
//! - [`ProxyPlanner`] computes macroblock-16 aligned `1/2` or `1/4` proxy
//!   dimensions, integer bitrate & storage estimates, and playback-vs-export
//!   media source selection.
//! - [`FrameRateConformer`] performs exact reduced-rational timeline-to-source
//!   frame mapping across 23.976 / 24 / 25 / 29.97 / 30 / 50 / 59.94 / 60 fps
//!   using `u128` intermediates with zero cumulative drift over 10-hour+ timelines.

use alloc::vec::Vec;
use sex_splice::Micros;

/// Macroblock alignment required for hardware/software video codecs (16x16).
pub const MACROBLOCK_ALIGN: u32 = 16;

/// Microseconds per second.
const MICROS_PER_SEC: u128 = 1_000_000;

/// Exact rational frame rate (`num / den` frames per second), always stored in
/// lowest terms with `num > 0` and `den > 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRate {
    pub num: u64,
    pub den: u64,
}

impl FrameRate {
    pub const FPS_23_976: Self = Self { num: 24_000, den: 1_001 };
    pub const FPS_24: Self = Self { num: 24, den: 1 };
    pub const FPS_25: Self = Self { num: 25, den: 1 };
    pub const FPS_29_97: Self = Self { num: 30_000, den: 1_001 };
    pub const FPS_30: Self = Self { num: 30, den: 1 };
    pub const FPS_50: Self = Self { num: 50, den: 1 };
    pub const FPS_59_94: Self = Self { num: 60_000, den: 1_001 };
    pub const FPS_60: Self = Self { num: 60, den: 1 };

    /// Constructs a reduced rational frame rate, returning `None` if either
    /// numerator or denominator is zero.
    pub const fn new(num: u64, den: u64) -> Option<Self> {
        if num == 0 || den == 0 {
            return None;
        }
        let g = gcd_u64(num, den);
        Some(Self {
            num: num / g,
            den: den / g,
        })
    }

    /// Exact integer microsecond timestamp (floor) of `frame`.
    #[inline]
    pub const fn frame_to_micros(self, frame: u64) -> u64 {
        ((frame as u128 * MICROS_PER_SEC * self.den as u128) / self.num as u128) as u64
    }

    /// Exact integer microsecond timestamp (rounded to nearest) of `frame`.
    #[inline]
    pub const fn frame_to_micros_nearest(self, frame: u64) -> u64 {
        let num = frame as u128 * MICROS_PER_SEC * self.den as u128;
        let den = self.num as u128;
        ((num + den / 2) / den) as u64
    }

    /// Floor frame index at timestamp `micros`.
    #[inline]
    pub const fn micros_to_frame(self, micros: u64) -> u64 {
        ((micros as u128 * self.num as u128) / (MICROS_PER_SEC * self.den as u128)) as u64
    }

    /// Number of whole frames elapsed in `seconds` (floor).
    #[inline]
    pub const fn frames_in_seconds(self, seconds: u64) -> u64 {
        ((seconds as u128 * self.num as u128) / self.den as u128) as u64
    }
}

/// Rounding mode for [`FrameRateConformer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConformMode {
    /// Truncate toward zero (`floor(timeline_frame * P / Q)`).
    Floor,
    /// Round to nearest source frame (half-up).
    Nearest,
}

/// Exact conformed frame position: `source_frame + remainder_num / remainder_den`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConformedFrame {
    pub source_frame: u64,
    pub remainder_num: u64,
    pub remainder_den: u64,
}

impl ConformedFrame {
    /// Returns `true` when the timeline frame lands on an exact source frame boundary.
    #[inline]
    pub const fn is_exact(&self) -> bool {
        self.remainder_num == 0
    }
}

/// Exact rational timeline-to-source frame-rate conformer.
///
/// Maps timeline frame `k` at rate `N_t / D_t` to source frame at rate `N_s / D_s`:
/// `source(k) = k * (D_t * N_s) / (N_t * D_s) = k * ratio_num / ratio_den`.
///
/// All intermediates use `u128`, eliminating floating-point drift even across
/// 10-hour+ timelines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRateConformer {
    source: FrameRate,
    timeline: FrameRate,
    ratio_num: u64,
    ratio_den: u64,
}

impl FrameRateConformer {
    /// Creates a conformer mapping frames from `timeline` rate into `source` rate.
    pub const fn new(source: FrameRate, timeline: FrameRate) -> Self {
        let raw_num = (timeline.den as u128) * (source.num as u128);
        let raw_den = (timeline.num as u128) * (source.den as u128);
        let g = gcd_u128(raw_num, raw_den);
        Self {
            source,
            timeline,
            ratio_num: (raw_num / g) as u64,
            ratio_den: (raw_den / g) as u64,
        }
    }

    /// Source media frame rate.
    #[inline]
    pub const fn source_fps(&self) -> FrameRate {
        self.source
    }

    /// Timeline playback frame rate.
    #[inline]
    pub const fn timeline_fps(&self) -> FrameRate {
        self.timeline
    }

    /// Reduced integer ratio `(P, Q)` such that `source_frame = timeline_frame * P / Q`.
    #[inline]
    pub const fn ratio(&self) -> (u64, u64) {
        (self.ratio_num, self.ratio_den)
    }

    /// Returns `true` when source and timeline frame rates are identical (`1:1`).
    #[inline]
    pub const fn is_exact_match(&self) -> bool {
        self.ratio_num == 1 && self.ratio_den == 1
    }

    /// Exact floor mapping from `timeline_frame` to source frame index.
    #[inline]
    pub const fn timeline_to_source_floor(&self, timeline_frame: u64) -> u64 {
        ((timeline_frame as u128 * self.ratio_num as u128) / self.ratio_den as u128) as u64
    }

    /// Exact nearest-frame (half-up) mapping from `timeline_frame` to source frame index.
    #[inline]
    pub const fn timeline_to_source_nearest(&self, timeline_frame: u64) -> u64 {
        let prod = timeline_frame as u128 * self.ratio_num as u128;
        let den = self.ratio_den as u128;
        ((prod + den / 2) / den) as u64
    }

    /// Maps `timeline_frame` using the requested [`ConformMode`].
    #[inline]
    pub const fn map_frame(&self, timeline_frame: u64, mode: ConformMode) -> u64 {
        match mode {
            ConformMode::Floor => self.timeline_to_source_floor(timeline_frame),
            ConformMode::Nearest => self.timeline_to_source_nearest(timeline_frame),
        }
    }

    /// Returns the exact source frame and rational sub-frame remainder (`0 <= rem < den`).
    #[inline]
    pub const fn timeline_to_source_exact(&self, timeline_frame: u64) -> ConformedFrame {
        let prod = timeline_frame as u128 * self.ratio_num as u128;
        let den = self.ratio_den as u128;
        ConformedFrame {
            source_frame: (prod / den) as u64,
            remainder_num: (prod % den) as u64,
            remainder_den: self.ratio_den,
        }
    }

    /// Inverse floor mapping: converts `source_frame` back to timeline frame index.
    #[inline]
    pub const fn source_to_timeline_floor(&self, source_frame: u64) -> u64 {
        ((source_frame as u128 * self.ratio_den as u128) / self.ratio_num as u128) as u64
    }

    /// Inverse nearest-frame mapping: converts `source_frame` back to timeline frame index.
    #[inline]
    pub const fn source_to_timeline_nearest(&self, source_frame: u64) -> u64 {
        let prod = source_frame as u128 * self.ratio_den as u128;
        let den = self.ratio_num as u128;
        ((prod + den / 2) / den) as u64
    }
}

/// Proxy downscale factor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyScale {
    /// Automatic: `1/4` for 4K+ (`width >= 3840 || height >= 2160`), `1/2` otherwise.
    Auto,
    /// `1/2` linear scale (`1/4` pixel count).
    Half,
    /// `1/4` linear scale (`1/16` pixel count).
    Quarter,
}

impl ProxyScale {
    /// Resolves `Auto` into a concrete divisor (`2` or `4`) for `source_width x source_height`.
    #[inline]
    pub const fn resolve_divisor(self, source_width: u32, source_height: u32) -> u32 {
        match self {
            ProxyScale::Half => 2,
            ProxyScale::Quarter => 4,
            ProxyScale::Auto => {
                if source_width >= 3840 || source_height >= 2160 {
                    4
                } else {
                    2
                }
            }
        }
    }
}

/// Proxy encoding profile used for bitrate & storage estimation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyCodec {
    /// Intra-frame edit-friendly proxy (e.g. ProRes 422 Proxy ~45 Mbps @ 1080p30).
    ProResProxy,
    /// Low-bandwidth intra-frame proxy (e.g. DNxHR LB ~36 Mbps @ 1080p30).
    DnxhdLb,
    /// H.264 All-Intra proxy (~18 Mbps @ 1080p30).
    H264Intra,
    /// HEVC / H.265 compact proxy (~10 Mbps @ 1080p30).
    HevcProxy,
}

impl ProxyCodec {
    /// Reference bitrate in bits/sec at 1920x1080 @ 30 fps.
    #[inline]
    pub const fn reference_1080p30_bps(self) -> u64 {
        match self {
            ProxyCodec::ProResProxy => 45_000_000,
            ProxyCodec::DnxhdLb => 36_000_000,
            ProxyCodec::H264Intra => 18_000_000,
            ProxyCodec::HevcProxy => 10_000_000,
        }
    }
}

/// Purpose of a frame decode request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderPurpose {
    /// Real-time timeline playback.
    Playback,
    /// Interactive scrubbing / shuttle.
    Scrubbing,
    /// Final master export / render.
    Export,
}

/// Availability state of a clip's proxy file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyStatus {
    /// No proxy has been generated yet.
    Missing,
    /// Proxy transcode is currently in progress.
    Generating,
    /// Proxy is complete and ready for playback.
    Ready,
    /// Original camera media is offline; only the proxy is available.
    OfflineOriginal,
}

/// Selected media source for decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaSource {
    Original,
    Proxy,
}

/// Planned proxy specification for a single media clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProxyClipPlan {
    pub clip_id: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub proxy_width: u32,
    pub proxy_height: u32,
    pub scale_divisor: u32,
    pub fps: FrameRate,
    pub duration_us: Micros,
    pub codec: ProxyCodec,
    pub estimated_bitrate_bps: u64,
    pub estimated_bytes: u64,
    pub status: ProxyStatus,
}

impl ProxyClipPlan {
    /// Pixel reduction factor (source pixels / proxy pixels), scaled by 100.
    pub const fn pixel_reduction_x100(&self) -> u32 {
        let src = self.source_width as u64 * self.source_height as u64;
        let dst = self.proxy_width as u64 * self.proxy_height as u64;
        if dst == 0 {
            return 100;
        }
        ((src * 100) / dst) as u32
    }
}

/// Rounds `dim` to the nearest non-zero multiple of [`MACROBLOCK_ALIGN`] (16).
#[inline]
pub const fn align_macroblock_16(dim: u32) -> u32 {
    let rounded = (dim.saturating_add(MACROBLOCK_ALIGN / 2) / MACROBLOCK_ALIGN) * MACROBLOCK_ALIGN;
    if rounded < MACROBLOCK_ALIGN {
        MACROBLOCK_ALIGN
    } else {
        rounded
    }
}

/// Computes optimal `1/2` or `1/4` proxy dimensions aligned to macroblock multiples of 16.
#[inline]
pub const fn compute_proxy_dimensions(
    source_width: u32,
    source_height: u32,
    scale: ProxyScale,
) -> (u32, u32) {
    let div = scale.resolve_divisor(source_width, source_height);
    let raw_w = source_width / div;
    let raw_h = source_height / div;
    (align_macroblock_16(raw_w), align_macroblock_16(raw_h))
}

/// Estimates proxy bitrate (bits/sec) linearly scaled from 1080p30 reference
/// by pixel count and frame rate using exact `u128` arithmetic.
pub const fn estimate_bitrate_bps(
    proxy_width: u32,
    proxy_height: u32,
    fps: FrameRate,
    codec: ProxyCodec,
) -> u64 {
    const REF_PIXELS_PER_SEC: u128 = 1920u128 * 1080u128 * 30u128;
    let ref_bps = codec.reference_1080p30_bps() as u128;
    let num = ref_bps * proxy_width as u128 * proxy_height as u128 * fps.num as u128;
    let den = REF_PIXELS_PER_SEC * fps.den as u128;
    if den == 0 {
        return 0;
    }
    let bps = (num + den / 2) / den;
    if bps == 0 { 1 } else { bps as u64 }
}

/// Estimates total proxy file size in bytes for `duration_us` at `bitrate_bps`.
pub const fn estimate_storage_bytes(bitrate_bps: u64, duration_us: Micros) -> u64 {
    if duration_us <= 0 || bitrate_bps == 0 {
        return 0;
    }
    let bits = (bitrate_bps as u128 * duration_us as u128) / MICROS_PER_SEC;
    bits.div_ceil(8) as u64
}

/// Manages proxy plans and playback-vs-export source routing for Splicy clips.
#[derive(Clone, Debug)]
pub struct ProxyPlanner {
    pub default_scale: ProxyScale,
    pub default_codec: ProxyCodec,
    pub prefer_proxy_playback: bool,
    plans: Vec<ProxyClipPlan>,
}

impl Default for ProxyPlanner {
    fn default() -> Self {
        Self::new(ProxyScale::Auto, ProxyCodec::ProResProxy, true)
    }
}

impl ProxyPlanner {
    /// Creates a new planner with the given defaults.
    pub fn new(
        default_scale: ProxyScale,
        default_codec: ProxyCodec,
        prefer_proxy_playback: bool,
    ) -> Self {
        Self {
            default_scale,
            default_codec,
            prefer_proxy_playback,
            plans: Vec::new(),
        }
    }

    /// Computes a [`ProxyClipPlan`] without storing it.
    pub fn plan_clip(
        &self,
        clip_id: u32,
        source_width: u32,
        source_height: u32,
        fps: FrameRate,
        duration_us: Micros,
        scale_override: Option<ProxyScale>,
        codec_override: Option<ProxyCodec>,
    ) -> ProxyClipPlan {
        let scale = scale_override.unwrap_or(self.default_scale);
        let codec = codec_override.unwrap_or(self.default_codec);
        let scale_divisor = scale.resolve_divisor(source_width, source_height);
        let (proxy_width, proxy_height) =
            compute_proxy_dimensions(source_width, source_height, scale);
        let estimated_bitrate_bps = estimate_bitrate_bps(proxy_width, proxy_height, fps, codec);
        let estimated_bytes = estimate_storage_bytes(estimated_bitrate_bps, duration_us);
        ProxyClipPlan {
            clip_id,
            source_width,
            source_height,
            proxy_width,
            proxy_height,
            scale_divisor,
            fps,
            duration_us,
            codec,
            estimated_bitrate_bps,
            estimated_bytes,
            status: ProxyStatus::Missing,
        }
    }

    /// Plans and registers (or updates) a clip in the planner.
    pub fn register_clip(
        &mut self,
        clip_id: u32,
        source_width: u32,
        source_height: u32,
        fps: FrameRate,
        duration_us: Micros,
        scale_override: Option<ProxyScale>,
        codec_override: Option<ProxyCodec>,
    ) -> ProxyClipPlan {
        let plan = self.plan_clip(
            clip_id,
            source_width,
            source_height,
            fps,
            duration_us,
            scale_override,
            codec_override,
        );
        if let Some(existing) = self.plans.iter_mut().find(|p| p.clip_id == clip_id) {
            *existing = plan;
        } else {
            self.plans.push(plan);
        }
        plan
    }

    /// Updates a registered clip's [`ProxyStatus`].
    pub fn set_status(&mut self, clip_id: u32, status: ProxyStatus) -> bool {
        let Some(plan) = self.plans.iter_mut().find(|p| p.clip_id == clip_id) else {
            return false;
        };
        plan.status = status;
        true
    }

    /// Looks up a registered clip's plan.
    pub fn get_plan(&self, clip_id: u32) -> Option<&ProxyClipPlan> {
        self.plans.iter().find(|p| p.clip_id == clip_id)
    }

    /// All registered clip plans.
    #[inline]
    pub fn plans(&self) -> &[ProxyClipPlan] {
        &self.plans
    }

    /// Aggregate estimated proxy storage in bytes across all registered clips.
    pub fn total_estimated_bytes(&self) -> u64 {
        self.plans
            .iter()
            .fold(0u64, |acc, p| acc.saturating_add(p.estimated_bytes))
    }

    /// Stateless playback-vs-export source selection policy.
    ///
    /// - [`RenderPurpose::Export`] ALWAYS selects [`MediaSource::Original`]
    ///   unless the original is explicitly [`ProxyStatus::OfflineOriginal`].
    /// - [`RenderPurpose::Playback`] and [`RenderPurpose::Scrubbing`] select
    ///   [`MediaSource::Proxy`] when `prefer_proxy_playback` is enabled and the
    ///   proxy is [`ProxyStatus::Ready`] (or when original is offline).
    #[inline]
    pub const fn select_source(
        purpose: RenderPurpose,
        prefer_proxy_playback: bool,
        status: ProxyStatus,
    ) -> MediaSource {
        match (purpose, status) {
            (_, ProxyStatus::OfflineOriginal) => MediaSource::Proxy,
            (RenderPurpose::Export, _) => MediaSource::Original,
            (RenderPurpose::Playback | RenderPurpose::Scrubbing, ProxyStatus::Ready)
                if prefer_proxy_playback =>
            {
                MediaSource::Proxy
            }
            (RenderPurpose::Playback | RenderPurpose::Scrubbing, _) => MediaSource::Original,
        }
    }

    /// Selects the decode source for a registered `clip_id`.
    pub fn source_for(&self, clip_id: u32, purpose: RenderPurpose) -> MediaSource {
        let status = self
            .get_plan(clip_id)
            .map(|p| p.status)
            .unwrap_or(ProxyStatus::Missing);
        Self::select_source(purpose, self.prefer_proxy_playback, status)
    }
}

const fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

const fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_dimensions_are_macroblock_16_aligned() {
        // 4K UHD (3840x2160)
        assert_eq!(compute_proxy_dimensions(3840, 2160, ProxyScale::Half), (1920, 1088));
        assert_eq!(compute_proxy_dimensions(3840, 2160, ProxyScale::Quarter), (960, 544));
        assert_eq!(compute_proxy_dimensions(3840, 2160, ProxyScale::Auto), (960, 544));

        // 4K DCI (4096x2160)
        assert_eq!(compute_proxy_dimensions(4096, 2160, ProxyScale::Half), (2048, 1088));
        assert_eq!(compute_proxy_dimensions(4096, 2160, ProxyScale::Quarter), (1024, 544));

        // 1080p (1920x1080) -> Auto picks Half
        assert_eq!(compute_proxy_dimensions(1920, 1080, ProxyScale::Auto), (960, 544));

        // Odd / tiny dimensions still produce non-zero multiples of 16.
        for &(w, h) in &[(1281, 721), (854, 480), (19, 13), (0, 0)] {
            for scale in [ProxyScale::Auto, ProxyScale::Half, ProxyScale::Quarter] {
                let (pw, ph) = compute_proxy_dimensions(w, h, scale);
                assert!(pw >= 16 && pw % MACROBLOCK_ALIGN == 0, "pw={pw} for {w}x{h}");
                assert!(ph >= 16 && ph % MACROBLOCK_ALIGN == 0, "ph={ph} for {w}x{h}");
            }
        }
    }

    #[test]
    fn proxy_bitrate_storage_and_source_selection() {
        let mut planner = ProxyPlanner::default();
        // 10-minute 4K 29.97fps clip
        let duration_10m: Micros = 600 * 1_000_000;
        let plan = planner.register_clip(
            1,
            3840,
            2160,
            FrameRate::FPS_29_97,
            duration_10m,
            Some(ProxyScale::Quarter),
            Some(ProxyCodec::ProResProxy),
        );
        assert_eq!((plan.proxy_width, plan.proxy_height), (960, 544));
        assert_eq!(plan.scale_divisor, 4);
        assert!(plan.pixel_reduction_x100() >= 1500);
        // 960x544 is ~1/4 pixels of 1080p -> ~11.3 Mbps -> ~850 MB for 10 minutes
        assert!(plan.estimated_bitrate_bps > 10_000_000 && plan.estimated_bitrate_bps < 13_000_000);
        assert!(plan.estimated_bytes > 750_000_000 && plan.estimated_bytes < 950_000_000);
        assert_eq!(planner.total_estimated_bytes(), plan.estimated_bytes);

        // Before proxy is ready, playback and export both use Original.
        assert_eq!(planner.source_for(1, RenderPurpose::Playback), MediaSource::Original);
        assert_eq!(planner.source_for(1, RenderPurpose::Export), MediaSource::Original);

        // Once proxy is ready: Playback/Scrubbing use Proxy, Export STILL uses Original!
        assert!(planner.set_status(1, ProxyStatus::Ready));
        assert_eq!(planner.source_for(1, RenderPurpose::Playback), MediaSource::Proxy);
        assert_eq!(planner.source_for(1, RenderPurpose::Scrubbing), MediaSource::Proxy);
        assert_eq!(planner.source_for(1, RenderPurpose::Export), MediaSource::Original);

        // Disabling proxy playback preference routes playback back to Original.
        planner.prefer_proxy_playback = false;
        assert_eq!(planner.source_for(1, RenderPurpose::Playback), MediaSource::Original);

        // Offline original falls back to Proxy even on Export.
        assert!(planner.set_status(1, ProxyStatus::OfflineOriginal));
        assert_eq!(planner.source_for(1, RenderPurpose::Export), MediaSource::Proxy);
    }

    #[test]
    fn frame_rate_conformer_zero_drift_over_10_hour_timelines() {
        let rates = [
            FrameRate::FPS_23_976,
            FrameRate::FPS_24,
            FrameRate::FPS_25,
            FrameRate::FPS_29_97,
            FrameRate::FPS_30,
            FrameRate::FPS_50,
            FrameRate::FPS_59_94,
            FrameRate::FPS_60,
        ];
        const TEN_HOURS_SECS: u64 = 10 * 3600; // 36,000 seconds

        // 1. Identity mapping at every standard rate has zero error at 10 hours.
        for &r in &rates {
            let c = FrameRateConformer::new(r, r);
            assert!(c.is_exact_match());
            let f10h = r.frames_in_seconds(TEN_HOURS_SECS);
            let exact = c.timeline_to_source_exact(f10h);
            assert_eq!(exact.source_frame, f10h);
            assert!(exact.is_exact());
        }

        // 2. Exact 2:1 / 1:2 NTSC & PAL pairs over 10 hours.
        // 29.97 -> 59.94 is exact 1:2.
        let c_ntsc = FrameRateConformer::new(FrameRate::FPS_29_97, FrameRate::FPS_59_94);
        assert_eq!(c_ntsc.ratio(), (1, 2));
        let tl_10h = FrameRate::FPS_59_94.frames_in_seconds(TEN_HOURS_SECS);
        let even_tl = tl_10h - (tl_10h % 2);
        let mapped = c_ntsc.timeline_to_source_exact(even_tl);
        assert_eq!(mapped.source_frame, even_tl / 2);
        assert!(mapped.is_exact());
        assert_eq!(c_ntsc.source_to_timeline_floor(mapped.source_frame), even_tl);

        // 3. 23.976 source on 59.94 timeline = exact 2:5 ratio (classic 3:2 pulldown).
        let c_pulldown = FrameRateConformer::new(FrameRate::FPS_23_976, FrameRate::FPS_59_94);
        assert_eq!(c_pulldown.ratio(), (2, 5));
        // Verify exact 5-frame cycle: [0, 0, 0, 1, 1] -> source frame 0 held 3x, frame 1 held 2x
        // Wait: floor(k * 2 / 5) for k=0..5 is [0, 0, 0, 1, 1] (3, 2 cadence!).
        let cycle: Vec<u64> = (0..5).map(|k| c_pulldown.timeline_to_source_floor(k)).collect();
        assert_eq!(cycle, alloc::vec![0, 0, 0, 1, 1]);
        // At 10 hours (exact multiple of 5 timeline frames = 2,157,840):
        let tl_5 = 2_157_840u64;
        let exact_10h = c_pulldown.timeline_to_source_exact(tl_5);
        assert!(exact_10h.is_exact());
        assert_eq!(exact_10h.source_frame, tl_5 * 2 / 5); // 863,136 exact, zero drift!

        // 4. Cross-family 23.976 source on 24.000 timeline = exact 1000:1001 ratio.
        let c_film = FrameRateConformer::new(FrameRate::FPS_23_976, FrameRate::FPS_24);
        assert_eq!(c_film.ratio(), (1000, 1001));
        // At 10 hours of 24fps = 864,000 frames; at 864 * 1001 = 864,864 timeline frames,
        // source frame is EXACTLY 864,000 with remainder 0.
        let exact_film = c_film.timeline_to_source_exact(864 * 1001);
        assert!(exact_film.is_exact());
        assert_eq!(exact_film.source_frame, 864_000);

        // 5. All 64 pairs of rates must be monotonically non-decreasing over 10-hour endpoints.
        for &src in &rates {
            for &tl in &rates {
                let c = FrameRateConformer::new(src, tl);
                let f10h = tl.frames_in_seconds(TEN_HOURS_SECS);
                let s0 = c.timeline_to_source_floor(f10h);
                let s1 = c.timeline_to_source_floor(f10h + 1);
                assert!(s1 >= s0);
                // Compare against independent exact u128 wall-clock formula:
                // t = f10h * tl.den / tl.num; expected_src = floor(t * src.num / src.den).
                let expected = ((f10h as u128 * tl.den as u128 * src.num as u128)
                    / (tl.num as u128 * src.den as u128)) as u64;
                assert_eq!(s0, expected, "drift detected for {src:?} -> {tl:?}");
            }
        }
    }
}
