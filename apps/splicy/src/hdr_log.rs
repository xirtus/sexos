// SPDX-License-Identifier: GPL-3.0-only
//! Auto iPhone HDR & Pro Log Camera Color Normalization + Curated Cinematic Looks.
//!
//! Pure `no_std` + `#![forbid(unsafe_code)]` color pipeline for Splicy:
//! - Exact inverse transfer functions (EOTF / inverse OETF) and D65-preserving
//!   3×3 gamut matrices converting wide-gamut HDR/Log camera profiles into
//!   scene-linear Rec.709:
//!   - [`ColorProfile::IphoneHlg`] (ITU-R BT.2100 HLG / Rec.2020)
//!   - [`ColorProfile::DolbyPq`] (SMPTE ST 2084 PQ / Rec.2020)
//!   - [`ColorProfile::AppleLog`] (Apple Log / Rec.2020)
//!   - [`ColorProfile::SonySLog3`] (Sony S-Log3 / S-Gamut3.Cine)
//!   - [`ColorProfile::CanonCLog3`] (Canon Log 3 / Cinema Gamut)
//!   - [`ColorProfile::PanasonicVLog`] (Panasonic V-Log / V-Gamut)
//! - Smooth highlight rolloff via [`ToneMapper::AcesFilmic`] or [`ToneMapper::Reinhard`].
//! - 5 curated cinematic looks ([`CinematicLook`]): `TealOrange`, `CleanDocumentary`,
//!   `WarmFilm`, `NoirMono`, and `VibrantSocial`.

#![forbid(unsafe_code)]

extern crate alloc;

use core::f64::consts::{LN_10, LN_2, SQRT_2};

// ---------------------------------------------------------------------------
// Pure `no_std`, `#![forbid(unsafe_code)]` math primitives
// ---------------------------------------------------------------------------

#[inline]
fn sqrt_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    let bits = x.to_bits();
    let guess_bits = ((bits >> 1) + (0x3ff0_0000_0000_0000u64 >> 1)) & 0x7fff_ffff_ffff_ffffu64;
    let mut g = f64::from_bits(guess_bits);
    for _ in 0..6 {
        g = 0.5 * (g + x / g);
    }
    g
}

#[inline]
fn ln_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return f64::NEG_INFINITY;
    }
    let bits = x.to_bits();
    let exp_raw = ((bits >> 52) & 0x7ff) as i32;
    let mut e = exp_raw - 1023;
    let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffffu64) | 0x3ff0_0000_0000_0000u64);
    if m > SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    let y = (m - 1.0) / (m + 1.0);
    let y2 = y * y;
    let mut term = y;
    let mut sum = y;
    for k in 1..=9 {
        term *= y2;
        sum += term / (2 * k + 1) as f64;
    }
    2.0 * sum + (e as f64) * LN_2
}

#[inline]
fn exp_f64(x: f64) -> f64 {
    if x < -700.0 {
        return 0.0;
    }
    if x > 700.0 {
        return f64::INFINITY;
    }
    let k = if x >= 0.0 {
        (x / LN_2 + 0.5) as i64
    } else {
        (x / LN_2 - 0.5) as i64
    };
    let r = x - (k as f64) * LN_2;
    let mut term = 1.0;
    let mut sum = 1.0;
    for n in 1..=12 {
        term *= r / (n as f64);
        sum += term;
    }
    let exp_bits = ((k + 1023) as u64) << 52;
    sum * f64::from_bits(exp_bits)
}

#[inline]
fn pow_f64(base: f64, exp: f64) -> f64 {
    if base <= 0.0 || !base.is_finite() || !exp.is_finite() {
        return 0.0;
    }
    exp_f64(exp * ln_f64(base))
}

#[inline]
fn pow10_f64(x: f64) -> f64 {
    exp_f64(x * LN_10)
}

#[inline]
fn pow2_f64(x: f64) -> f64 {
    exp_f64(x * LN_2)
}

#[inline]
fn clamp01(x: f64) -> f64 {
    if !x.is_finite() || x <= 0.0 {
        0.0
    } else if x >= 1.0 {
        1.0
    } else {
        x
    }
}

#[inline]
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

// ---------------------------------------------------------------------------
// Color Profiles, Transfer Functions & Gamut Matrices
// ---------------------------------------------------------------------------

/// Supported HDR and Pro Log camera color profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorProfile {
    /// iPhone HDR / ITU-R BT.2100 HLG in Rec.2020 gamut.
    IphoneHlg,
    /// Dolby Vision / HDR10 SMPTE ST 2084 PQ in Rec.2020 gamut.
    DolbyPq,
    /// iPhone Pro Apple Log in Rec.2020 gamut.
    AppleLog,
    /// Sony S-Log3 in S-Gamut3.Cine.
    SonySLog3,
    /// Canon Log 3 in Canon Cinema Gamut.
    CanonCLog3,
    /// Panasonic V-Log in V-Gamut.
    PanasonicVLog,
}

/// Highlight rolloff tone-mapping operator for HDR/Log -> Rec.709 SDR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToneMapper {
    /// Smooth Narkowicz ACES Filmic curve with gentle highlight shoulder.
    AcesFilmic,
    /// Luminance-preserving extended Reinhard highlight rolloff.
    Reinhard,
}

/// Curated AI cinematic looks applied after Rec.709 normalization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CinematicLook {
    /// Classic cinema split-tone: cool teal shadows, warm orange/gold skin highlights.
    TealOrange,
    /// Faithful, balanced documentary grade with clean whites and subtle micro-contrast.
    CleanDocumentary,
    /// Filmic warm amber midtones, lifted matte shadows, and gentle highlight softness.
    WarmFilm,
    /// High-contrast monochrome with Rec.709 luminance weights and crisp silver-gelatin tone.
    NoirMono,
    /// Punchy, vivid contrast and saturation tuned for social and mobile feeds.
    VibrantSocial,
}

/// Configuration for the HDR/Log -> Rec.709 normalization & look pipeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HdrLogConfig {
    /// Source camera color profile.
    pub profile: ColorProfile,
    /// Tone-mapping operator used to compress HDR highlights into SDR `[0, 1]`.
    pub tone_mapper: ToneMapper,
    /// Exposure trim in stops (EV) applied in scene-linear space before tone mapping.
    pub exposure_ev: f32,
    /// Optional curated cinematic look applied in Rec.709 space.
    pub look: Option<CinematicLook>,
    /// Blend intensity of the optional cinematic look in `[0.0, 1.0]` (default `1.0`).
    pub look_intensity: f32,
}

impl Default for HdrLogConfig {
    fn default() -> Self {
        Self {
            profile: ColorProfile::IphoneHlg,
            tone_mapper: ToneMapper::AcesFilmic,
            exposure_ev: 0.0,
            look: None,
            look_intensity: 1.0,
        }
    }
}

/// 3×3 gamut matrix from Rec.2020 linear -> Rec.709 linear (D65, row sums = 1.0).
pub const MAT_REC2020_TO_REC709: [[f64; 3]; 3] = [
    [1.6604910, -0.5876411, -0.0728499],
    [-0.1245505, 1.1328999, -0.0083494],
    [-0.0181508, -0.1005789, 1.1187297],
];

/// 3×3 gamut matrix from Sony S-Gamut3.Cine linear -> Rec.709 linear (D65, row sums = 1.0).
pub const MAT_SGAMUT3_CINE_TO_REC709: [[f64; 3]; 3] = [
    [1.8467790, -0.5259860, -0.3207930],
    [-0.1444540, 1.2505170, -0.1060630],
    [0.0000000, -0.1304680, 1.1304680],
];

/// 3×3 gamut matrix from Canon Cinema Gamut linear -> Rec.709 linear (D65, row sums = 1.0).
pub const MAT_CANON_CINEMA_TO_REC709: [[f64; 3]; 3] = [
    [1.4898140, -0.2608950, -0.2289190],
    [-0.4581650, 1.2616320, 0.1965330],
    [-0.1284610, -0.1916420, 1.3201030],
];

/// 3×3 gamut matrix from Panasonic V-Gamut linear -> Rec.709 linear (D65, row sums = 1.0).
pub const MAT_VGAMUT_TO_REC709: [[f64; 3]; 3] = [
    [1.8065760, -0.6956970, -0.1108790],
    [-0.1700900, 1.3059550, -0.1358650],
    [-0.0252060, -0.1544680, 1.1796740],
];

#[inline]
fn mul_mat3(m: &[[f64; 3]; 3], rgb: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * rgb[0] + m[0][1] * rgb[1] + m[0][2] * rgb[2],
        m[1][0] * rgb[0] + m[1][1] * rgb[1] + m[1][2] * rgb[2],
        m[2][0] * rgb[0] + m[2][1] * rgb[1] + m[2][2] * rgb[2],
    ]
}

/// Decodes a single normalized signal channel (`0.0..=1.0`) from `profile` into scene-linear light.
///
/// Diffuse SDR white is anchored near `1.0` scene-linear across all profiles so
/// downstream tone mapping behaves consistently regardless of source camera.
pub fn decode_transfer(profile: ColorProfile, x: f32) -> f32 {
    let e = clamp01(x as f64);
    let lin = match profile {
        ColorProfile::IphoneHlg => {
            // ITU-R BT.2100 HLG inverse OETF; nominal 75% HLG diffuse white -> ~1.0 linear.
            const A: f64 = 0.17883277;
            const B: f64 = 0.28466892;
            const C: f64 = 0.55991073;
            let raw = if e <= 0.5 {
                (e * e) / 3.0
            } else {
                (exp_f64((e - C) / A) + B) / 12.0
            };
            // Scale by 1 / 0.26496 so 75% HLG diffuse white equals 1.0 scene linear.
            raw * 3.774_105
        }
        ColorProfile::DolbyPq => {
            // SMPTE ST 2084 PQ EOTF normalized to ITU-R BT.2408 203-nit SDR diffuse white.
            const M1: f64 = 0.159_301_757_812_5;
            const M2: f64 = 78.843_75;
            const C1: f64 = 0.835_937_5;
            const C2: f64 = 18.851_562_5;
            const C3: f64 = 18.687_5;
            let p = pow_f64(e, 1.0 / M2);
            let num = (p - C1).max(0.0);
            let den = (C2 - C3 * p).max(1e-12);
            let nits = 10_000.0 * pow_f64(num / den, 1.0 / M1);
            nits / 203.0
        }
        ColorProfile::AppleLog => {
            // Apple Log Profile White Paper inverse curve (18% gray = 0.18 scene linear).
            const R0: f64 = -0.05641088;
            const C: f64 = 47.28711236;
            const BETA: f64 = 0.00964052;
            const GAMMA: f64 = 0.08550479;
            const DELTA: f64 = 0.69336945;
            // P_t = c * (R_t - R_0)^2 with R_t = 0.01
            const PT: f64 = 0.2082941736;
            let r = if e < PT {
                sqrt_f64(e / C) + R0
            } else {
                pow2_f64((e - DELTA) / GAMMA) - BETA
            };
            r.max(0.0)
        }
        ColorProfile::SonySLog3 => {
            // Sony S-Log3 inverse transfer function (18% gray at code 420 / 1023).
            let code = e * 1023.0;
            let r = if code >= 171.210_294_692_9 {
                pow10_f64((code - 420.0) / 261.5) * 0.19 - 0.01
            } else {
                (code - 95.0) * 0.01125 / (171.210_294_692_9 - 95.0)
            };
            r.max(0.0)
        }
        ColorProfile::CanonCLog3 => {
            // Canon Log 3 inverse transfer function.
            let r = if e < 0.097_465_473 {
                -(pow10_f64((0.127_839_01 - e) / 0.367_268_45) - 1.0) / 14.98325
            } else if e <= 0.152_778_91 {
                (e - 0.125_122_19) / 1.975_479_8
            } else {
                (pow10_f64((e - 0.122_405_37) / 0.367_268_45) - 1.0) / 14.98325
            };
            r.max(0.0)
        }
        ColorProfile::PanasonicVLog => {
            // Panasonic V-Log inverse transfer function.
            const CUT2: f64 = 0.181;
            const B: f64 = 0.00873;
            const C: f64 = 0.241514;
            const D: f64 = 0.598206;
            let r = if e < CUT2 {
                (e - 0.125) / 5.6
            } else {
                pow10_f64((e - D) / C) - B
            };
            r.max(0.0)
        }
    };
    lin as f32
}

/// Returns the D65-preserving 3×3 gamut matrix from `profile` into linear Rec.709.
pub const fn gamut_matrix_to_rec709(profile: ColorProfile) -> &'static [[f64; 3]; 3] {
    match profile {
        ColorProfile::IphoneHlg | ColorProfile::DolbyPq | ColorProfile::AppleLog => {
            &MAT_REC2020_TO_REC709
        }
        ColorProfile::SonySLog3 => &MAT_SGAMUT3_CINE_TO_REC709,
        ColorProfile::CanonCLog3 => &MAT_CANON_CINEMA_TO_REC709,
        ColorProfile::PanasonicVLog => &MAT_VGAMUT_TO_REC709,
    }
}

/// Applies tone mapping to scene-linear Rec.709 RGB, compressing HDR peaks smoothly into `[0, 1]`.
pub fn tone_map_linear(rgb: [f32; 3], mapper: ToneMapper) -> [f32; 3] {
    let r = (rgb[0] as f64).max(0.0);
    let g = (rgb[1] as f64).max(0.0);
    let b = (rgb[2] as f64).max(0.0);

    let out = match mapper {
        ToneMapper::AcesFilmic => {
            let aces = |x: f64| -> f64 {
                let num = x * (2.51 * x + 0.03);
                let den = x * (2.43 * x + 0.59) + 0.14;
                clamp01(num / den)
            };
            [aces(r), aces(g), aces(b)]
        }
        ToneMapper::Reinhard => {
            // Luminance-preserving Reinhard so saturated highlights keep their hue.
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            if luma <= 1e-9 {
                [0.0, 0.0, 0.0]
            } else {
                let mapped_luma = luma / (1.0 + luma);
                let scale = mapped_luma / luma;
                [clamp01(r * scale), clamp01(g * scale), clamp01(b * scale)]
            }
        }
    };

    [out[0] as f32, out[1] as f32, out[2] as f32]
}

/// Encodes linear Rec.709 `[0.0, 1.0]` with the standard Rec.709 / sRGB display OETF.
#[inline]
pub fn encode_rec709_oetf(linear: f32) -> f32 {
    let x = clamp01(linear as f64);
    let y = if x < 0.018 {
        4.5 * x
    } else {
        1.099 * pow_f64(x, 0.45) - 0.099
    };
    clamp01(y) as f32
}

/// Applies a smooth S-curve contrast adjustment around midpoint `0.5`.
#[inline]
fn s_curve(x: f64, strength: f64) -> f64 {
    let c = clamp01(x);
    let smooth = c * c * (3.0 - 2.0 * c);
    clamp01(lerp(c, smooth, strength))
}

/// Adjusts saturation of an encoded Rec.709 RGB triple around Rec.709 luma.
#[inline]
fn adjust_saturation(rgb: [f64; 3], sat: f64) -> [f64; 3] {
    let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    [
        clamp01(luma + (rgb[0] - luma) * sat),
        clamp01(luma + (rgb[1] - luma) * sat),
        clamp01(luma + (rgb[2] - luma) * sat),
    ]
}

/// Applies one of the 5 curated AI cinematic looks to Rec.709 SDR RGB in `[0.0, 1.0]`.
pub fn apply_cinematic_look(rgb: [f32; 3], look: CinematicLook, intensity: f32) -> [f32; 3] {
    let base = [
        clamp01(rgb[0] as f64),
        clamp01(rgb[1] as f64),
        clamp01(rgb[2] as f64),
    ];
    let t = clamp01(intensity as f64);
    if t <= 0.0 {
        return [base[0] as f32, base[1] as f32, base[2] as f32];
    }

    let luma = 0.2126 * base[0] + 0.7152 * base[1] + 0.0722 * base[2];

    let graded = match look {
        CinematicLook::TealOrange => {
            // Push shadows toward cool teal, highlights toward warm orange/gold.
            let shadow_w = (1.0 - luma) * (1.0 - luma);
            let high_w = luma * luma;
            let r = s_curve(base[0] - 0.08 * shadow_w + 0.11 * high_w, 0.30);
            let g = s_curve(base[1] + 0.03 * shadow_w + 0.03 * high_w, 0.30);
            let b = s_curve(base[2] + 0.10 * shadow_w - 0.10 * high_w, 0.30);
            adjust_saturation([r, g, b], 1.12)
        }
        CinematicLook::CleanDocumentary => {
            // Subtle crisp micro-contrast, neutral color balance, slight clarity lift.
            let r = s_curve(base[0], 0.14);
            let g = s_curve(base[1], 0.14);
            let b = s_curve(base[2], 0.14);
            adjust_saturation([r, g, b], 1.04)
        }
        CinematicLook::WarmFilm => {
            // Lifted matte toe, warm amber midtones/highlights, slightly restrained saturation.
            let lift = 0.035;
            let r = s_curve(lift + base[0] * (1.0 - lift) * 1.05, 0.22);
            let g = s_curve(lift + base[1] * (1.0 - lift) * 1.01, 0.22);
            let b = s_curve(lift + base[2] * (1.0 - lift) * 0.91, 0.22);
            adjust_saturation([r, g, b], 0.92)
        }
        CinematicLook::NoirMono => {
            // High-contrast monochrome using Rec.709 luma weights + crisp S-curve.
            let mono = s_curve(luma, 0.55);
            [mono, mono, mono]
        }
        CinematicLook::VibrantSocial => {
            // Punchy contrast + lively midtone lift + elevated saturation.
            let r = s_curve(pow_f64(base[0], 0.94), 0.32);
            let g = s_curve(pow_f64(base[1], 0.94), 0.32);
            let b = s_curve(pow_f64(base[2], 0.94), 0.32);
            adjust_saturation([r, g, b], 1.24)
        }
    };

    [
        clamp01(lerp(base[0], graded[0], t)) as f32,
        clamp01(lerp(base[1], graded[1], t)) as f32,
        clamp01(lerp(base[2], graded[2], t)) as f32,
    ]
}

/// Runs the full HDR/Log -> Rec.709 SDR normalization + optional cinematic look on one RGB pixel.
pub fn normalize_hdr_log_rgb(rgb: [f32; 3], config: &HdrLogConfig) -> [f32; 3] {
    // 1. Inverse transfer function -> camera scene-linear.
    let cam_lin = [
        decode_transfer(config.profile, rgb[0]) as f64,
        decode_transfer(config.profile, rgb[1]) as f64,
        decode_transfer(config.profile, rgb[2]) as f64,
    ];

    // 2. Gamut matrix -> linear Rec.709 D65.
    let mat = gamut_matrix_to_rec709(config.profile);
    let rec709_lin = mul_mat3(mat, cam_lin);

    // 3. Optional scene-linear exposure trim.
    let ev = (config.exposure_ev as f64).clamp(-8.0, 8.0);
    let gain = pow2_f64(ev);
    let exposed = [
        (rec709_lin[0] * gain).max(0.0) as f32,
        (rec709_lin[1] * gain).max(0.0) as f32,
        (rec709_lin[2] * gain).max(0.0) as f32,
    ];

    // 4. Smooth highlight rolloff tone mapping.
    let mapped = tone_map_linear(exposed, config.tone_mapper);

    // 5. Encode to Rec.709 SDR display OETF.
    let encoded = [
        encode_rec709_oetf(mapped[0]),
        encode_rec709_oetf(mapped[1]),
        encode_rec709_oetf(mapped[2]),
    ];

    // 6. Optional curated cinematic look.
    match config.look {
        Some(look) => apply_cinematic_look(encoded, look, config.look_intensity),
        None => encoded,
    }
}

/// Normalizes an RGBA8888 frame buffer in place, preserving the alpha channel.
pub fn normalize_rgba8_in_place(rgba: &mut [u8], config: &HdrLogConfig) {
    for px in rgba.chunks_exact_mut(4) {
        let rgb_in = [
            px[0] as f32 / 255.0,
            px[1] as f32 / 255.0,
            px[2] as f32 / 255.0,
        ];
        let rgb_out = normalize_hdr_log_rgb(rgb_in, config);
        px[0] = (clamp01(rgb_out[0] as f64) * 255.0 + 0.5) as u8;
        px[1] = (clamp01(rgb_out[1] as f64) * 255.0 + 0.5) as u8;
        px[2] = (clamp01(rgb_out[2] as f64) * 255.0 + 0.5) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_PROFILES: [ColorProfile; 6] = [
        ColorProfile::IphoneHlg,
        ColorProfile::DolbyPq,
        ColorProfile::AppleLog,
        ColorProfile::SonySLog3,
        ColorProfile::CanonCLog3,
        ColorProfile::PanasonicVLog,
    ];

    const ALL_LOOKS: [CinematicLook; 5] = [
        CinematicLook::TealOrange,
        CinematicLook::CleanDocumentary,
        CinematicLook::WarmFilm,
        CinematicLook::NoirMono,
        CinematicLook::VibrantSocial,
    ];

    #[test]
    fn gamut_matrices_preserve_d65_white_exactly() {
        for profile in ALL_PROFILES {
            let m = gamut_matrix_to_rec709(profile);
            let out = mul_mat3(m, [1.0, 1.0, 1.0]);
            for c in 0..3 {
                assert!(
                    (out[c] - 1.0).abs() < 1e-5,
                    "profile {profile:?} matrix row {c} sum != 1.0: {}",
                    out[c]
                );
            }
        }
    }

    #[test]
    fn all_profiles_decode_monotonically_and_map_neutral_gray_without_cast() {
        for profile in ALL_PROFILES {
            let mut prev = -1.0f32;
            for step in 0..=20 {
                let x = step as f32 / 20.0;
                let lin = decode_transfer(profile, x);
                assert!(lin.is_finite() && lin >= 0.0);
                assert!(
                    lin >= prev - 1e-6,
                    "non-monotonic decode for {profile:?} at x={x}: {lin} < {prev}"
                );
                prev = lin;
            }

            // Neutral mid-gray input must stay neutral after Rec.709 normalization.
            let cfg = HdrLogConfig {
                profile,
                tone_mapper: ToneMapper::AcesFilmic,
                exposure_ev: 0.0,
                look: None,
                look_intensity: 1.0,
            };
            let out = normalize_hdr_log_rgb([0.5, 0.5, 0.5], &cfg);
            assert!((out[0] - out[1]).abs() < 1e-4 && (out[1] - out[2]).abs() < 1e-4);
            assert!(out[0] > 0.1 && out[0] < 0.99);
        }
    }

    #[test]
    fn pq_and_hlg_anchor_diffuse_white_and_roll_off_hdr_peaks() {
        // SMPTE ST 2084: 203 nits is ~0.5807 PQ code -> ~1.0 scene linear.
        let pq_203 = decode_transfer(ColorProfile::DolbyPq, 0.5807);
        assert!(
            (pq_203 - 1.0).abs() < 0.05,
            "expected PQ 203 nits ~1.0 linear, got {pq_203}"
        );
        // 1000 nits is ~0.7518 PQ code -> ~4.93 linear.
        let pq_1000 = decode_transfer(ColorProfile::DolbyPq, 0.7518);
        assert!(
            (pq_1000 - 4.93).abs() < 0.2,
            "expected PQ 1000 nits ~4.93 linear, got {pq_1000}"
        );

        // HLG 75% diffuse white -> ~1.0 linear.
        let hlg_75 = decode_transfer(ColorProfile::IphoneHlg, 0.75);
        assert!(
            (hlg_75 - 1.0).abs() < 0.05,
            "expected HLG 75% ~1.0 linear, got {hlg_75}"
        );

        // Smooth highlight rolloff: 1000-nit peak must stay strictly below 1.0 without hard clip,
        // and exceed 203-nit diffuse white for both ACES and Reinhard.
        for mapper in [ToneMapper::AcesFilmic, ToneMapper::Reinhard] {
            let w203 = tone_map_linear([pq_203; 3], mapper)[0];
            let w1000 = tone_map_linear([pq_1000; 3], mapper)[0];
            assert!(w1000 > w203 && w1000 <= 1.0, "{mapper:?}: {w203} -> {w1000}");
        }
    }

    #[test]
    fn pro_log_curves_match_18_percent_middle_gray() {
        // Sony S-Log3 18% gray is at 420 / 1023 (~0.41056).
        let slog_18 = decode_transfer(ColorProfile::SonySLog3, 420.0 / 1023.0);
        assert!((slog_18 - 0.18).abs() < 0.01, "S-Log3 18% gray: {slog_18}");

        // Apple Log 18% gray is around 0.483.
        let alog_18 = decode_transfer(ColorProfile::AppleLog, 0.483);
        assert!((alog_18 - 0.18).abs() < 0.02, "Apple Log 18% gray: {alog_18}");

        // Panasonic V-Log 18% gray is at ~0.4233.
        let vlog_18 = decode_transfer(ColorProfile::PanasonicVLog, 0.4233);
        assert!((vlog_18 - 0.18).abs() < 0.015, "V-Log 18% gray: {vlog_18}");
    }

    #[test]
    fn curated_cinematic_looks_produce_expected_signatures() {
        let sample = [0.65f32, 0.48, 0.36];
        for look in ALL_LOOKS {
            let out = apply_cinematic_look(sample, look, 1.0);
            for ch in out {
                assert!(ch.is_finite() && (0.0..=1.0).contains(&ch));
            }
        }

        // NoirMono must be strictly achromatic (R == G == B).
        let noir = apply_cinematic_look(sample, CinematicLook::NoirMono, 1.0);
        assert!((noir[0] - noir[1]).abs() < 1e-6 && (noir[1] - noir[2]).abs() < 1e-6);

        // TealOrange pushes cool shadows (B > R) and warm highlights (R > B).
        let shadow_to = apply_cinematic_look([0.15, 0.15, 0.15], CinematicLook::TealOrange, 1.0);
        let high_to = apply_cinematic_look([0.85, 0.85, 0.85], CinematicLook::TealOrange, 1.0);
        assert!(shadow_to[2] > shadow_to[0], "TealOrange shadows should be cool: {shadow_to:?}");
        assert!(high_to[0] > high_to[2], "TealOrange highlights should be warm: {high_to:?}");

        // WarmFilm shifts neutral mid-gray warmer (R > B).
        let warm = apply_cinematic_look([0.5, 0.5, 0.5], CinematicLook::WarmFilm, 1.0);
        assert!(warm[0] > warm[2], "WarmFilm should warm midtones: {warm:?}");

        // VibrantSocial increases chroma spread compared to CleanDocumentary.
        let doc = apply_cinematic_look(sample, CinematicLook::CleanDocumentary, 1.0);
        let vib = apply_cinematic_look(sample, CinematicLook::VibrantSocial, 1.0);
        assert!((vib[0] - vib[2]) > (doc[0] - doc[2]));

        // RGBA8888 in-place helper preserves alpha.
        let mut frame = [140u8, 130, 120, 211];
        let cfg = HdrLogConfig {
            profile: ColorProfile::AppleLog,
            look: Some(CinematicLook::TealOrange),
            ..HdrLogConfig::default()
        };
        normalize_rgba8_in_place(&mut frame, &cfg);
        assert_eq!(frame[3], 211);
    }
}
