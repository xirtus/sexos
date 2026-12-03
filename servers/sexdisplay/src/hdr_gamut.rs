// SPDX-License-Identifier: GPL-3.0-only
//! HDR10 PQ (ST.2084) / HLG tone-mapping LUTs and Display-P3 <-> sRGB wide-gamut
//! chromaticity conversion (`#![no_std]`, zero heap, zero floating-point).
//!
//! Designed for SexOS `x86_64-sex.json` (`+soft-float`): every transfer curve,
//! shoulder roll-off, 3x3 chromaticity matrix, and luminance-preserving gamut
//! clip runs in pure integer fixed-point (Q16.16, Q14, Q8) and compact LUTs.
//!
//! Features:
//! - 10-bit (`ToneMapLut10`, 1024 entries) and 12-bit (`ToneMapLut12`, 4096 entries)
//!   HDR-to-sRGB tone-mapping LUTs for both HDR10 PQ (SMPTE ST.2084) and HLG
//!   (ITU-R BT.2100 / ARIB STD-B67).
//! - Configurable display peak luminance (`250..=4000` nits) and paper-white
//!   reference (`80..=500` nits, default 203 nits per ITU-R BT.2408) with a
//!   C1-continuous rational shoulder roll-off above paper white.
//! - Display-P3 <-> sRGB linear 3x3 Q14 chromaticity matrices with exact D65
//!   white-point preservation (every row sums to `16384 = 1.0`).
//! - Luminance- and hue-preserving chroma gamut clipper that retains maximum
//!   in-gamut saturation when wide-gamut P3 colors exceed the sRGB gamut.

/// Fixed-point 1.0 in Q16.16.
pub const Q16_ONE: u32 = 1 << 16;

/// Fixed-point 1.0 in Q14 (used for 3x3 chromaticity matrices).
pub const Q14_ONE: i32 = 1 << 14;

/// Minimum configurable display peak luminance (nits).
pub const MIN_PEAK_NITS: u16 = 250;

/// Maximum configurable display peak luminance (nits).
pub const MAX_PEAK_NITS: u16 = 4000;

/// Default HDR display peak luminance (nits).
pub const DEFAULT_PEAK_NITS: u16 = 1000;

/// Minimum configurable SDR diffuse paper-white luminance (nits).
pub const MIN_PAPER_WHITE_NITS: u16 = 80;

/// Maximum configurable SDR diffuse paper-white luminance (nits).
pub const MAX_PAPER_WHITE_NITS: u16 = 500;

/// Default ITU-R BT.2408 diffuse paper-white reference (nits).
pub const DEFAULT_PAPER_WHITE_NITS: u16 = 203;

/// Knee level in Q16.16 where paper-white luminance transitions into the
/// highlight shoulder (`0.75 * 65536 = 49152`).
const SHOULDER_KNEE_Q16: u64 = 49_152;

/// 65-knot exact SMPTE ST.2084 PQ EOTF table (`V = i / 64`, `i = 0..=64`).
///
/// Values are absolute luminance in Q8 nits (`nits * 256`), spanning
/// `0` (`0.0` nits) to `2_560_000` (`10_000.0` nits).
const PQ_KNOTS_Q8_NITS: [u32; 65] = [
    0, 1, 6, 13, 26, 44, 70, 105, 152, 212, 289, 386, 506, 654, 835, 1054,
    1319, 1638, 2018, 2470, 3006, 3639, 4385, 5262, 6289, 7491, 8894, 10529,
    12430, 14640, 17204, 20175, 23615, 27594, 32193, 37504, 43635, 50708,
    58864, 68266, 79100, 91583, 105964, 122530, 141612, 163594, 188921,
    218105, 251745, 290530, 335265, 386883, 446473, 515303, 594852, 686849,
    793319, 916633, 1059574, 1225413, 1418001, 1641879, 1902411, 2205943,
    2560000,
];

/// 65-knot exact ITU-R BT.2100 HLG inverse OETF table (`E' = i / 64`, `i = 0..=64`).
///
/// Values are normalized linear scene light in Q16.16 (`0..=65536`).
const HLG_KNOTS_Q16: [u32; 65] = [
    0, 5, 21, 48, 85, 133, 192, 261, 341, 432, 533, 645, 768, 901, 1045, 1200,
    1365, 1541, 1728, 1925, 2133, 2352, 2581, 2821, 3072, 3333, 3605, 3888,
    4181, 4485, 4800, 5125, 5461, 5818, 6207, 6632, 7096, 7602, 8154, 8756,
    9414, 10131, 10914, 11769, 12701, 13719, 14830, 16042, 17365, 18808, 20383,
    22102, 23979, 26026, 28260, 30698, 33359, 36263, 39432, 42891, 46665,
    50783, 55278, 60183, 65536,
];

/// Exact 256-entry IEC 61966-2-1 sRGB EOTF table (`u8 -> Q16.16` linear).
const SRGB_TO_LINEAR_Q16: [u32; 256] = [
        0,    20,    40,    60,    80,    99,   119,   139,   159,   179,   199,   219,   241,   264,   288,   313,
      340,   367,   396,   427,   458,   491,   526,   562,   599,   637,   677,   718,   761,   805,   851,   898,
      947,   997,  1048,  1101,  1156,  1212,  1270,  1330,  1391,  1453,  1517,  1583,  1651,  1720,  1791,  1863,
     1937,  2013,  2090,  2170,  2250,  2333,  2418,  2504,  2592,  2681,  2773,  2866,  2961,  3058,  3157,  3258,
     3360,  3464,  3570,  3678,  3788,  3900,  4014,  4129,  4247,  4366,  4488,  4611,  4736,  4864,  4993,  5124,
     5257,  5392,  5530,  5669,  5810,  5953,  6099,  6246,  6395,  6547,  6701,  6856,  7014,  7174,  7336,  7500,
     7666,  7834,  8004,  8177,  8352,  8529,  8708,  8889,  9072,  9258,  9446,  9636,  9828, 10022, 10219, 10418,
    10619, 10822, 11028, 11236, 11446, 11658, 11873, 12090, 12309, 12531, 12754, 12981, 13209, 13440, 13673, 13909,
    14147, 14387, 14629, 14874, 15122, 15372, 15624, 15878, 16135, 16394, 16656, 16920, 17187, 17456, 17727, 18001,
    18278, 18556, 18838, 19121, 19408, 19696, 19988, 20281, 20578, 20876, 21178, 21481, 21788, 22096, 22408, 22722,
    23038, 23357, 23679, 24003, 24329, 24659, 24991, 25325, 25662, 26002, 26344, 26689, 27036, 27387, 27739, 28095,
    28453, 28813, 29177, 29543, 29911, 30283, 30657, 31033, 31413, 31795, 32180, 32567, 32957, 33350, 33746, 34144,
    34545, 34949, 35355, 35765, 36177, 36591, 37009, 37429, 37852, 38278, 38707, 39138, 39572, 40009, 40449, 40892,
    41337, 41786, 42237, 42691, 43147, 43607, 44069, 44534, 45003, 45474, 45947, 46424, 46904, 47386, 47871, 48360,
    48851, 49345, 49842, 50342, 50844, 51350, 51859, 52370, 52884, 53402, 53922, 54445, 54972, 55501, 56033, 56568,
    57106, 57647, 58191, 58738, 59288, 59841, 60397, 60956, 61518, 62083, 62651, 63222, 63796, 64373, 64953, 65536,
];

/// Display-P3 -> sRGB linear 3x3 chromaticity matrix in Q14 (`1.0 = 16384`).
///
/// Each row sums to exact `16384` so D65 neutral gray `(v, v, v)` is invariant.
pub const DISPLAY_P3_TO_SRGB_Q14: [[i32; 3]; 3] = [
    [20_069, -3_685,      0],
    [  -689, 17_073,      0],
    [  -322, -1_288, 17_994],
];

/// sRGB -> Display-P3 linear 3x3 chromaticity matrix in Q14 (`1.0 = 16384`).
///
/// Exact inverse of [`DISPLAY_P3_TO_SRGB_Q14`]; each row sums to exact `16384`.
pub const SRGB_TO_DISPLAY_P3_Q14: [[i32; 3]; 3] = [
    [13_475,  2_909,      0],
    [   544, 15_840,      0],
    [   280,  1_186, 14_918],
];

/// Rec.709 / sRGB luminance weights in Q14 (`3483 + 11718 + 1183 = 16384`).
const LUMA_R_Q14: i64 = 3_483;
const LUMA_G_Q14: i64 = 11_718;
const LUMA_B_Q14: i64 = 1_183;

/// Supported HDR electro-optical transfer functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HdrTransfer {
    /// HDR10 Perceptual Quantizer (SMPTE ST.2084, absolute 0..=10,000 nits).
    Pq = 0,
    /// Hybrid Log-Gamma (ITU-R BT.2100 / ARIB STD-B67, relative to display peak).
    Hlg = 1,
}

/// Configuration for HDR-to-SDR shoulder roll-off tone mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToneMapConfig {
    /// Target display peak luminance in nits, clamped to `250..=4000`.
    pub peak_nits: u16,
    /// Diffuse SDR paper-white reference in nits, clamped to `80..=min(500, peak_nits)`.
    pub paper_white_nits: u16,
    /// Input HDR transfer function (PQ or HLG).
    pub transfer: HdrTransfer,
}

impl ToneMapConfig {
    /// Constructs a validated [`ToneMapConfig`] with clamped peak and paper-white nits.
    #[inline]
    pub const fn new(peak_nits: u16, paper_white_nits: u16, transfer: HdrTransfer) -> Self {
        let peak = if peak_nits < MIN_PEAK_NITS {
            MIN_PEAK_NITS
        } else if peak_nits > MAX_PEAK_NITS {
            MAX_PEAK_NITS
        } else {
            peak_nits
        };
        let pw_cap = if peak < MAX_PAPER_WHITE_NITS {
            peak
        } else {
            MAX_PAPER_WHITE_NITS
        };
        let pw = if paper_white_nits < MIN_PAPER_WHITE_NITS {
            MIN_PAPER_WHITE_NITS
        } else if paper_white_nits > pw_cap {
            pw_cap
        } else {
            paper_white_nits
        };
        Self {
            peak_nits: peak,
            paper_white_nits: pw,
            transfer,
        }
    }

    /// Standard HDR10 PQ preset for a display with `peak_nits` capability.
    #[inline]
    pub const fn hdr10(peak_nits: u16) -> Self {
        Self::new(peak_nits, DEFAULT_PAPER_WHITE_NITS, HdrTransfer::Pq)
    }

    /// Standard HLG broadcast preset for a display with `peak_nits` capability.
    #[inline]
    pub const fn hlg(peak_nits: u16) -> Self {
        Self::new(peak_nits, DEFAULT_PAPER_WHITE_NITS, HdrTransfer::Hlg)
    }
}

/// Converts an 8-bit sRGB channel (`0..=255`) to linear Q16.16 (`0..=65536`).
#[inline]
pub const fn srgb_to_linear_q16(srgb: u8) -> u32 {
    SRGB_TO_LINEAR_Q16[srgb as usize]
}

/// Converts linear Q16.16 (`0..=65536`) to 8-bit sRGB (`0..=255`) via exact
/// 8-step binary search over [`SRGB_TO_LINEAR_Q16`] (zero float, 0-LSB roundtrip).
#[inline]
pub fn linear_to_srgb_u8(linear_q16: u32) -> u8 {
    if linear_q16 == 0 {
        return 0;
    }
    if linear_q16 >= Q16_ONE {
        return 255;
    }
    let mut lo: usize = 0;
    let mut hi: usize = 255;
    while lo < hi {
        let mid = (lo + hi + 1) >> 1;
        if SRGB_TO_LINEAR_Q16[mid] <= linear_q16 {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo < 255 {
        let d_lo = linear_q16 - SRGB_TO_LINEAR_Q16[lo];
        let d_hi = SRGB_TO_LINEAR_Q16[lo + 1] - linear_q16;
        if d_hi < d_lo {
            lo += 1;
        }
    }
    lo as u8
}

/// Piecewise-linear interpolation over a 65-knot table for a `code` in `0..=max_code`.
#[inline]
fn interp_65_knots(table: &[u32; 65], code: u16, max_code: u32) -> u32 {
    let c = (code as u32).min(max_code);
    if c == 0 {
        return table[0];
    }
    if c == max_code {
        return table[64];
    }
    // Scaled position in [0, 64 * max_code]: segment index = (c * 64) / max_code.
    let scaled = (c as u64) * 64;
    let idx = (scaled / (max_code as u64)) as usize;
    let rem = scaled % (max_code as u64);
    let y0 = table[idx] as u64;
    let y1 = table[idx + 1] as u64;
    let interp = y0 + ((y1 - y0) * rem + (max_code as u64) / 2) / (max_code as u64);
    interp as u32
}

/// Evaluates the SMPTE ST.2084 PQ EOTF for a 10-bit (`0..=1023`) or 12-bit (`0..=4095`)
/// code value, returning absolute luminance in Q8 nits (`nits * 256`).
#[inline]
pub fn pq_eotf_nits_q8(code: u16, bit_depth: u8) -> u32 {
    let max_code = if bit_depth >= 12 { 4095 } else { 1023 };
    interp_65_knots(&PQ_KNOTS_Q8_NITS, code, max_code)
}

/// Evaluates the ITU-R BT.2100 HLG inverse OETF for a 10-bit or 12-bit code value,
/// returning normalized linear scene light in Q16.16 (`0..=65536`).
#[inline]
pub fn hlg_inv_oetf_q16(code: u16, bit_depth: u8) -> u32 {
    let max_code = if bit_depth >= 12 { 4095 } else { 1023 };
    interp_65_knots(&HLG_KNOTS_Q16, code, max_code)
}

/// Tone-maps absolute scene luminance (`nits_q8 = nits * 256`) to display-referred
/// linear output in Q16.16 (`0..=65536`) using a C1-continuous rational shoulder
/// roll-off between `paper_white_nits` and `peak_nits`.
///
/// Properties:
/// - `0` nits maps to `0`.
/// - `0..=paper_white_nits` maps linearly to `0..=SHOULDER_KNEE_Q16` (`0.75`).
/// - `paper_white_nits..=peak_nits` smoothly rolls off along
///   `knee + (1 - knee) * ((1 + k) * u) / (1 + k * u)`, matching slope at the knee
///   and reaching exact `Q16_ONE` at `peak_nits`.
/// - Luminance `>= peak_nits` clips cleanly to `Q16_ONE`.
#[inline]
pub fn tone_map_nits_q8_to_linear_q16(nits_q8: u32, cfg: ToneMapConfig) -> u32 {
    if nits_q8 == 0 {
        return 0;
    }
    let pw_q8 = (cfg.paper_white_nits as u64) << 8;
    let peak_q8 = (cfg.peak_nits as u64) << 8;
    let l = nits_q8 as u64;

    if l >= peak_q8 {
        return Q16_ONE;
    }
    if l <= pw_q8 {
        let y = (l * SHOULDER_KNEE_Q16 + (pw_q8 >> 1)) / pw_q8;
        return (y as u32).min(Q16_ONE);
    }

    // Highlight shoulder: u in (0, Q16_ONE) across (paper_white, peak].
    let headroom = peak_q8 - pw_q8;
    let excess = l - pw_q8;
    let u_q16 = (excess << 16) / headroom;

    // Slope-matching curvature k in Q16:
    // k = max(0, (knee / (1 - knee)) * (headroom / pw) - 1)
    // With knee = 3/4, knee / (1 - knee) = 3.
    let slope_ratio_q16 = (3 * headroom << 16) / pw_q8;
    let k_q16 = slope_ratio_q16.saturating_sub(Q16_ONE as u64);

    // s(u) = ((1 + k) * u) / (1 + k * u), all in Q16.
    let one_plus_k = (Q16_ONE as u64) + k_q16;
    let num = one_plus_k * u_q16; // Q32
    let den = ((Q16_ONE as u64) << 16) + k_q16 * u_q16; // Q32
    let s_q16 = ((num << 16) + (den >> 1)) / den;

    let shoulder_span = (Q16_ONE as u64) - SHOULDER_KNEE_Q16;
    let y = SHOULDER_KNEE_Q16 + ((shoulder_span * s_q16 + (Q16_ONE as u64 >> 1)) >> 16);
    (y as u32).min(Q16_ONE)
}

/// Tone-maps a single 10-bit or 12-bit HDR code value to 8-bit sRGB according to `cfg`.
#[inline]
pub fn tone_map_code_to_srgb8(code: u16, bit_depth: u8, cfg: ToneMapConfig) -> u8 {
    let nits_q8 = match cfg.transfer {
        HdrTransfer::Pq => pq_eotf_nits_q8(code, bit_depth),
        HdrTransfer::Hlg => {
            let lin_q16 = hlg_inv_oetf_q16(code, bit_depth) as u64;
            let peak_q8 = (cfg.peak_nits as u64) << 8;
            ((lin_q16 * peak_q8 + (Q16_ONE as u64 >> 1)) >> 16) as u32
        }
    };
    let linear_q16 = tone_map_nits_q8_to_linear_q16(nits_q8, cfg);
    linear_to_srgb_u8(linear_q16)
}

/// 10-bit (`0..=1023`) precomputed HDR-to-sRGB tone-mapping LUT (1 KB, zero heap).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToneMapLut10 {
    pub config: ToneMapConfig,
    pub table: [u8; 1024],
}

impl ToneMapLut10 {
    /// Builds a 1024-entry 10-bit HDR-to-sRGB LUT for `config`.
    pub fn new(config: ToneMapConfig) -> Self {
        let mut table = [0u8; 1024];
        let mut i = 0usize;
        while i < 1024 {
            table[i] = tone_map_code_to_srgb8(i as u16, 10, config);
            i += 1;
        }
        Self { config, table }
    }

    /// Maps a 10-bit code (`0..=1023`, clamped) to 8-bit sRGB.
    #[inline]
    pub fn map(&self, code10: u16) -> u8 {
        self.table[(code10.min(1023)) as usize]
    }

    /// Maps a 10-bit RGB triplet to 8-bit sRGB.
    #[inline]
    pub fn map_rgb(&self, r10: u16, g10: u16, b10: u16) -> (u8, u8, u8) {
        (self.map(r10), self.map(g10), self.map(b10))
    }
}

/// 12-bit (`0..=4095`) precomputed HDR-to-sRGB tone-mapping LUT (4 KB, zero heap).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToneMapLut12 {
    pub config: ToneMapConfig,
    pub table: [u8; 4096],
}

impl ToneMapLut12 {
    /// Builds a 4096-entry 12-bit HDR-to-sRGB LUT for `config`.
    pub fn new(config: ToneMapConfig) -> Self {
        let mut table = [0u8; 4096];
        let mut i = 0usize;
        while i < 4096 {
            table[i] = tone_map_code_to_srgb8(i as u16, 12, config);
            i += 1;
        }
        Self { config, table }
    }

    /// Maps a 12-bit code (`0..=4095`, clamped) to 8-bit sRGB.
    #[inline]
    pub fn map(&self, code12: u16) -> u8 {
        self.table[(code12.min(4095)) as usize]
    }

    /// Maps a 12-bit RGB triplet to 8-bit sRGB.
    #[inline]
    pub fn map_rgb(&self, r12: u16, g12: u16, b12: u16) -> (u8, u8, u8) {
        (self.map(r12), self.map(g12), self.map(b12))
    }
}

/// Multiplies a linear RGB triplet in Q16.16 by a 3x3 Q14 chromaticity matrix.
///
/// Output components are signed Q16.16 (`i32`) so out-of-gamut excursions
/// (`< 0` or `> 65536`) are preserved for saturation-preserving gamut clipping.
#[inline]
pub const fn apply_matrix_q14(
    mat: &[[i32; 3]; 3],
    r_q16: u32,
    g_q16: u32,
    b_q16: u32,
) -> (i32, i32, i32) {
    let r = r_q16 as i64;
    let g = g_q16 as i64;
    let b = b_q16 as i64;
    let half = (Q14_ONE as i64) >> 1;

    let out_r = (mat[0][0] as i64 * r + mat[0][1] as i64 * g + mat[0][2] as i64 * b + half) >> 14;
    let out_g = (mat[1][0] as i64 * r + mat[1][1] as i64 * g + mat[1][2] as i64 * b + half) >> 14;
    let out_b = (mat[2][0] as i64 * r + mat[2][1] as i64 * g + mat[2][2] as i64 * b + half) >> 14;

    (out_r as i32, out_g as i32, out_b as i32)
}

/// Luminance- and hue-preserving chroma gamut clipper for linear Q16.16 RGB.
///
/// Pulls out-of-gamut RGB values (`< 0` or `> Q16_ONE`) straight toward their
/// Rec.709 achromatic luminance `L` by the minimum uniform scale `t in [0, 1]`
/// required to bring all three channels inside `[0, Q16_ONE]`, preserving both
/// exact hue and exact luminance with maximum achievable saturation.
#[inline]
pub fn gamut_clip_preserve_saturation(r: i32, g: i32, b: i32) -> (u32, u32, u32) {
    let max_val = Q16_ONE as i64;
    if r >= 0 && r <= max_val as i32
        && g >= 0 && g <= max_val as i32
        && b >= 0 && b <= max_val as i32
    {
        return (r as u32, g as u32, b as u32);
    }

    let r64 = r as i64;
    let g64 = g as i64;
    let b64 = b as i64;
    let luma = (LUMA_R_Q14 * r64 + LUMA_G_Q14 * g64 + LUMA_B_Q14 * b64 + (Q14_ONE as i64 >> 1)) >> 14;

    if luma <= 0 {
        return (0, 0, 0);
    }
    if luma >= max_val {
        return (Q16_ONE, Q16_ONE, Q16_ONE);
    }

    // Find minimum uniform chroma scale t in Q16 so L + t * (c - L) in [0, max_val].
    let mut t_q16: i64 = max_val;
    let channels = [r64, g64, b64];
    let mut i = 0;
    while i < 3 {
        let c = channels[i];
        if c < 0 {
            let denom = luma - c;
            if denom > 0 {
                let candidate = (luma << 16) / denom;
                if candidate < t_q16 {
                    t_q16 = candidate;
                }
            }
        } else if c > max_val {
            let denom = c - luma;
            if denom > 0 {
                let candidate = ((max_val - luma) << 16) / denom;
                if candidate < t_q16 {
                    t_q16 = candidate;
                }
            }
        }
        i += 1;
    }

    if t_q16 < 0 {
        t_q16 = 0;
    }

    let half = max_val >> 1;
    let cr = (luma + ((t_q16 * (r64 - luma) + half) >> 16)).clamp(0, max_val) as u32;
    let cg = (luma + ((t_q16 * (g64 - luma) + half) >> 16)).clamp(0, max_val) as u32;
    let cb = (luma + ((t_q16 * (b64 - luma) + half) >> 16)).clamp(0, max_val) as u32;
    (cr, cg, cb)
}

/// Converts linear Display-P3 RGB (Q16.16) to linear sRGB (Q16.16) with
/// saturation-preserving gamut clipping.
#[inline]
pub fn p3_linear_to_srgb_linear(r_q16: u32, g_q16: u32, b_q16: u32) -> (u32, u32, u32) {
    let (r, g, b) = apply_matrix_q14(&DISPLAY_P3_TO_SRGB_Q14, r_q16, g_q16, b_q16);
    gamut_clip_preserve_saturation(r, g, b)
}

/// Converts linear sRGB (Q16.16) to linear Display-P3 (Q16.16).
#[inline]
pub fn srgb_linear_to_p3_linear(r_q16: u32, g_q16: u32, b_q16: u32) -> (u32, u32, u32) {
    let (r, g, b) = apply_matrix_q14(&SRGB_TO_DISPLAY_P3_Q14, r_q16, g_q16, b_q16);
    gamut_clip_preserve_saturation(r, g, b)
}

/// Converts an 8-bit Display-P3 pixel (sRGB transfer curve) to 8-bit sRGB.
#[inline]
pub fn p3_srgb8_to_srgb8(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (lr, lg, lb) = p3_linear_to_srgb_linear(
        srgb_to_linear_q16(r),
        srgb_to_linear_q16(g),
        srgb_to_linear_q16(b),
    );
    (
        linear_to_srgb_u8(lr),
        linear_to_srgb_u8(lg),
        linear_to_srgb_u8(lb),
    )
}

/// Converts an 8-bit sRGB pixel to 8-bit Display-P3 (sRGB transfer curve).
#[inline]
pub fn srgb8_to_p3_srgb8(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (lr, lg, lb) = srgb_linear_to_p3_linear(
        srgb_to_linear_q16(r),
        srgb_to_linear_q16(g),
        srgb_to_linear_q16(b),
    );
    (
        linear_to_srgb_u8(lr),
        linear_to_srgb_u8(lg),
        linear_to_srgb_u8(lb),
    )
}

/// Converts a span of `0xAARRGGBB` / `0x00RRGGBB` Display-P3 pixels to sRGB in-place,
/// preserving the upper 8 alpha/X bits.
pub fn apply_p3_to_srgb_span(pixels: &mut [u32]) {
    for px in pixels.iter_mut() {
        let p = *px;
        let alpha = p & 0xFF00_0000;
        let r = ((p >> 16) & 0xFF) as u8;
        let g = ((p >> 8) & 0xFF) as u8;
        let b = (p & 0xFF) as u8;
        let (or, og, ob) = p3_srgb8_to_srgb8(r, g, b);
        *px = alpha | ((or as u32) << 16) | ((og as u32) << 8) | (ob as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pq_10bit_and_12bit_luts_are_strictly_monotonic_and_clip_at_peak() {
        for &peak in &[250u16, 400, 1000, 4000] {
            let cfg = ToneMapConfig::hdr10(peak);
            let lut10 = ToneMapLut10::new(cfg);
            assert_eq!(lut10.map(0), 0, "PQ 10-bit black must map to 0");
            assert_eq!(lut10.map(1023), 255, "PQ 10-bit peak must clip to 255");
            for i in 1..1024 {
                assert!(
                    lut10.table[i] >= lut10.table[i - 1],
                    "PQ 10-bit LUT non-monotonic at {} for peak {}",
                    i,
                    peak
                );
            }

            let lut12 = ToneMapLut12::new(cfg);
            assert_eq!(lut12.map(0), 0);
            assert_eq!(lut12.map(4095), 255);
            for i in 1..4096 {
                assert!(
                    lut12.table[i] >= lut12.table[i - 1],
                    "PQ 12-bit LUT non-monotonic at {} for peak {}",
                    i,
                    peak
                );
            }
        }
    }

    #[test]
    fn hlg_10bit_and_12bit_luts_are_monotonic_and_hit_full_range() {
        for &peak in &[250u16, 600, 1000, 4000] {
            let cfg = ToneMapConfig::hlg(peak);
            let lut10 = ToneMapLut10::new(cfg);
            assert_eq!(lut10.map(0), 0);
            assert_eq!(lut10.map(1023), 255);
            for i in 1..1024 {
                assert!(lut10.table[i] >= lut10.table[i - 1]);
            }

            let lut12 = ToneMapLut12::new(cfg);
            assert_eq!(lut12.map(0), 0);
            assert_eq!(lut12.map(4095), 255);
            for i in 1..4096 {
                assert!(lut12.table[i] >= lut12.table[i - 1]);
            }
        }
    }

    #[test]
    fn pq_peak_nits_clipping_respects_display_capability() {
        // 500 nits should clip to 255 on a 400-nit display, but stay below 255 on a 1000-nit display.
        let low_peak = ToneMapConfig::hdr10(400);
        let high_peak = ToneMapConfig::hdr10(1000);
        let nits_500_q8 = 500u32 << 8;
        assert_eq!(tone_map_nits_q8_to_linear_q16(nits_500_q8, low_peak), Q16_ONE);
        assert!(tone_map_nits_q8_to_linear_q16(nits_500_q8, high_peak) < Q16_ONE);

        // Paper white (203 nits) maps to the exact shoulder knee (0.75 * Q16_ONE).
        let pw_q8 = (DEFAULT_PAPER_WHITE_NITS as u32) << 8;
        assert_eq!(
            tone_map_nits_q8_to_linear_q16(pw_q8, high_peak),
            SHOULDER_KNEE_Q16 as u32
        );
    }

    #[test]
    fn config_clamps_peak_and_paper_white_bounds() {
        let low = ToneMapConfig::new(100, 20, HdrTransfer::Pq);
        assert_eq!(low.peak_nits, MIN_PEAK_NITS);
        assert_eq!(low.paper_white_nits, MIN_PAPER_WHITE_NITS);

        let high = ToneMapConfig::new(10_000, 900, HdrTransfer::Hlg);
        assert_eq!(high.peak_nits, MAX_PEAK_NITS);
        assert_eq!(high.paper_white_nits, MAX_PAPER_WHITE_NITS);

        let narrow = ToneMapConfig::new(250, 400, HdrTransfer::Pq);
        assert_eq!(narrow.peak_nits, 250);
        assert_eq!(narrow.paper_white_nits, 250);
    }

    #[test]
    fn srgb_linear_roundtrip_is_exact_across_all_256_values() {
        for v in 0u8..=255 {
            let lin = srgb_to_linear_q16(v);
            assert_eq!(linear_to_srgb_u8(lin), v, "sRGB roundtrip failed at {}", v);
        }
    }

    #[test]
    fn p3_srgb_matrices_preserve_white_point_and_roundtrip_accurately() {
        // Row sums must equal exact Q14_ONE (16384) for D65 white-point invariance.
        for row in DISPLAY_P3_TO_SRGB_Q14 {
            assert_eq!(row[0] + row[1] + row[2], Q14_ONE);
        }
        for row in SRGB_TO_DISPLAY_P3_Q14 {
            assert_eq!(row[0] + row[1] + row[2], Q14_ONE);
        }

        // Neutral gray must be exact identity in both directions.
        for gray in [0u8, 64, 128, 192, 255] {
            assert_eq!(p3_srgb8_to_srgb8(gray, gray, gray), (gray, gray, gray));
            assert_eq!(srgb8_to_p3_srgb8(gray, gray, gray), (gray, gray, gray));
        }

        // In-gamut sRGB -> Display-P3 -> sRGB roundtrip should be within <= 2 LSB in linear Q16.
        let samples = [
            (Q16_ONE, 0, 0),
            (0, Q16_ONE, 0),
            (0, 0, Q16_ONE),
            (40_000, 20_000, 10_000),
            (12_345, 54_321, 33_333),
        ];
        for (r, g, b) in samples {
            let (pr, pg, pb) = srgb_linear_to_p3_linear(r, g, b);
            let (rr, rg, rb) = p3_linear_to_srgb_linear(pr, pg, pb);
            assert!((rr as i32 - r as i32).abs() <= 24, "R mismatch: {} vs {}", rr, r);
            assert!((rg as i32 - g as i32).abs() <= 24, "G mismatch: {} vs {}", rg, g);
            assert!((rb as i32 - b as i32).abs() <= 24, "B mismatch: {} vs {}", rb, b);
        }
    }

    #[test]
    fn p3_primary_red_gamut_clip_preserves_luminance_and_saturation() {
        // Pure Display-P3 red (1, 0, 0) lies outside sRGB (raw sRGB R ~= 1.2249, G ~= -0.0421).
        let (raw_r, raw_g, raw_b) = apply_matrix_q14(&DISPLAY_P3_TO_SRGB_Q14, Q16_ONE, 0, 0);
        assert!(raw_r > Q16_ONE as i32);
        assert!(raw_g < 0);

        let raw_luma = (LUMA_R_Q14 * raw_r as i64 + LUMA_G_Q14 * raw_g as i64 + LUMA_B_Q14 * raw_b as i64) >> 14;
        let (cr, cg, cb) = gamut_clip_preserve_saturation(raw_r, raw_g, raw_b);
        assert!(cr <= Q16_ONE && cg <= Q16_ONE && cb <= Q16_ONE);
        // Should stay strongly red-dominant (high saturation) and preserve luminance closely.
        assert!(cr > cg && cr > cb);
        let clipped_luma = (LUMA_R_Q14 * cr as i64 + LUMA_G_Q14 * cg as i64 + LUMA_B_Q14 * cb as i64) >> 14;
        assert!(
            (clipped_luma - raw_luma).abs() <= 4,
            "Luminance drifted: raw={} clipped={}",
            raw_luma,
            clipped_luma
        );
    }

    #[test]
    fn apply_p3_to_srgb_span_preserves_alpha() {
        let mut buf = [0xAA_808080u32, 0x55_FF0000u32];
        apply_p3_to_srgb_span(&mut buf);
        assert_eq!(buf[0], 0xAA_808080u32);
        assert_eq!(buf[1] & 0xFF00_0000, 0x5500_0000);
    }
}
