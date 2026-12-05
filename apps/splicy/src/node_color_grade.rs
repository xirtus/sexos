// SPDX-License-Identifier: GPL-3.0-only
//! DaVinci-style Node Color Grading Graph (`ColorGradeGraph`) for Splicy.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` node-based color pipeline:
//! - [`ColorGradeGraph`]: DAG of [`ColorNode`]s supporting [`NodeTopology::Source`],
//!   [`NodeTopology::Serial`], [`NodeTopology::Parallel`] (weighted blend), and
//!   [`NodeTopology::Layer`] (alpha-matte composite) with cycle detection and
//!   deterministic topological evaluation.
//! - [`PrimaryWheels`]: 3-way Lift / Gamma / Gain color wheels plus exposure (EV),
//!   contrast + pivot, saturation, and white-balance temperature/tint.
//! - [`HslQualifier`]: Hue/Saturation/Luminance secondary keyer with smoothstep
//!   soft-edge feathering producing a `[0.0, 1.0]` selection matte.
//! - [`Lut3d`]: Adobe `.cube` 3D LUT parser (`LUT_3D_SIZE`, `DOMAIN_MIN`, `DOMAIN_MAX`)
//!   and exact 6-tetrahedra barycentric (tetrahedral) interpolator.
//! - [`PowerWindow`]: Rotatable elliptical vignette mask with smooth radial feathering
//!   and inversion.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::{LN_2, PI, TAU};

/// Unique identifier for a node in a [`ColorGradeGraph`].
pub type NodeId = u32;

/// Maximum supported 3D LUT grid dimension (`129^3` entries).
pub const MAX_LUT_3D_SIZE: usize = 129;

/// Errors returned when validating or evaluating a [`ColorGradeGraph`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphError {
    /// A node with this ID already exists in the graph.
    DuplicateNode(NodeId),
    /// A referenced upstream or output node ID does not exist.
    MissingNode(NodeId),
    /// A cycle was detected involving the given node ID.
    CycleDetected(NodeId),
    /// A [`NodeTopology::Parallel`] node has an empty input list.
    EmptyParallelInputs(NodeId),
    /// Frame buffer length does not match `width * height * 4`.
    InvalidFrameBuffer { expected: usize, actual: usize },
}

/// Errors returned when parsing an Adobe `.cube` 3D LUT.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LutParseError {
    /// The `.cube` text did not declare `LUT_3D_SIZE`.
    MissingLut3dSize,
    /// `LUT_1D_SIZE` was encountered; only 3D LUTs are supported by [`Lut3d`].
    Unsupported1dLut,
    /// `LUT_3D_SIZE` was declared more than once.
    DuplicateLut3dSize,
    /// `LUT_3D_SIZE` was outside `2..=MAX_LUT_3D_SIZE` or failed to parse.
    InvalidSize(usize),
    /// `DOMAIN_MIN` or `DOMAIN_MAX` had malformed values or `min >= max`.
    InvalidDomain,
    /// A data line failed to parse as three finite `f32` RGB values.
    MalformedEntry { line: usize },
    /// The total number of RGB triplets did not equal `size^3`.
    EntryCountMismatch { expected: usize, actual: usize },
}

/// Connection topology of a [`ColorNode`] inside a [`ColorGradeGraph`].
#[derive(Clone, Debug, PartialEq)]
pub enum NodeTopology {
    /// Reads directly from the ungraded source frame pixel.
    Source,
    /// Takes a single upstream node's output (`None` reads the raw source pixel).
    Serial { input: Option<NodeId> },
    /// Blends multiple upstream branches using normalized non-negative weights.
    Parallel { inputs: Vec<(NodeId, f32)> },
    /// Composites `top` over `base` using `top`'s selection matte multiplied by `opacity`.
    Layer { base: NodeId, top: NodeId, opacity: f32 },
}

/// 3-way Lift / Gamma / Gain primary color wheels plus exposure, contrast,
/// saturation, and white-balance temperature/tint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrimaryWheels {
    /// Shadows (black-point) RGB offset. `[0.0, 0.0, 0.0]` is neutral.
    pub lift: [f32; 3],
    /// Midtones RGB gamma (`> 0.0`; `1.0` neutral, `> 1.0` lifts midtones, `< 1.0` darkens).
    pub gamma: [f32; 3],
    /// Highlights (white-point) RGB multiplier. `[1.0, 1.0, 1.0]` is neutral.
    pub gain: [f32; 3],
    /// Exposure shift in stops (EV). `0.0` is neutral (`2^exposure_ev`).
    pub exposure_ev: f32,
    /// Contrast multiplier pivoted around `pivot`. `1.0` is neutral.
    pub contrast: f32,
    /// Contrast pivot in `[0.0, 1.0]`. Default `0.5`.
    pub pivot: f32,
    /// Saturation multiplier (`0.0` monochrome, `1.0` neutral, `> 1.0` vivid).
    pub saturation: f32,
    /// White-balance temperature (`-1.0` cool/blue .. `+1.0` warm/amber, `0.0` neutral).
    pub temperature: f32,
    /// White-balance tint (`-1.0` green .. `+1.0` magenta, `0.0` neutral).
    pub tint: f32,
}

impl Default for PrimaryWheels {
    fn default() -> Self {
        Self {
            lift: [0.0, 0.0, 0.0],
            gamma: [1.0, 1.0, 1.0],
            gain: [1.0, 1.0, 1.0],
            exposure_ev: 0.0,
            contrast: 1.0,
            pivot: 0.5,
            saturation: 1.0,
            temperature: 0.0,
            tint: 0.0,
        }
    }
}

impl PrimaryWheels {
    /// Returns `true` when all primary grading controls are neutral within `1e-5`.
    pub fn is_identity(&self) -> bool {
        const EPS: f32 = 1e-5;
        let near = |a: f32, b: f32| a.is_finite() && abs_f32(a - b) <= EPS;
        near(self.exposure_ev, 0.0)
            && near(self.contrast, 1.0)
            && near(self.saturation, 1.0)
            && near(self.temperature, 0.0)
            && near(self.tint, 0.0)
            && near(self.lift[0], 0.0)
            && near(self.lift[1], 0.0)
            && near(self.lift[2], 0.0)
            && near(self.gamma[0], 1.0)
            && near(self.gamma[1], 1.0)
            && near(self.gamma[2], 1.0)
            && near(self.gain[0], 1.0)
            && near(self.gain[1], 1.0)
            && near(self.gain[2], 1.0)
    }

    /// Applies the primary wheels and color controls to an RGB triple in `[0.0, 1.0]`.
    /// Non-finite inputs/parameters are safely clamped.
    pub fn apply(&self, rgb: [f32; 3]) -> [f32; 3] {
        let mut out = sanitize_rgb(rgb);
        if self.is_identity() {
            return out;
        }

        let ev = clamp_f32(self.exposure_ev, -8.0, 8.0);
        let exposure_mul = exp2_f32(ev);
        let temp = clamp_f32(self.temperature, -1.0, 1.0);
        let tint = clamp_f32(self.tint, -1.0, 1.0);
        let wb = [
            clamp_f32(1.0 + 0.18 * temp + 0.08 * tint, 0.0, 4.0),
            clamp_f32(1.0 + 0.02 * temp - 0.16 * tint, 0.0, 4.0),
            clamp_f32(1.0 - 0.18 * temp + 0.08 * tint, 0.0, 4.0),
        ];
        let contrast = clamp_f32(self.contrast, 0.0, 4.0);
        let pivot = clamp_f32(self.pivot, 0.0, 1.0);

        for c in 0..3 {
            // 1. Exposure + temperature/tint white balance.
            let mut v = out[c] * exposure_mul * wb[c];

            // 2. Lift (shadows) and Gain (highlights): at v=0 -> lift, at v=1 -> gain.
            let lift = clamp_f32(self.lift[c], -1.0, 1.0);
            let gain = clamp_f32(self.gain[c], 0.0, 4.0);
            v = v * gain + lift * (1.0 - v);
            v = clamp01(v);

            // 3. Midtones gamma: v^(1 / gamma).
            let gamma = clamp_f32(self.gamma[c], 0.05, 8.0);
            if v > 0.0 && abs_f32(gamma - 1.0) > 1e-6 {
                v = pow_f32(v, 1.0 / gamma);
            }

            // 4. Contrast around pivot.
            v = (v - pivot) * contrast + pivot;
            out[c] = clamp01(v);
        }

        // 5. Saturation around Rec.709 luminance.
        let sat = clamp_f32(self.saturation, 0.0, 4.0);
        if abs_f32(sat - 1.0) > 1e-6 {
            let luma = 0.2126 * out[0] + 0.7152 * out[1] + 0.0722 * out[2];
            for c in &mut out {
                *c = clamp01(luma + (*c - luma) * sat);
            }
        }

        out
    }
}

/// Secondary HSL Qualifier producing a `[0.0, 1.0]` selection matte with soft-edge feathering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HslQualifier {
    /// Target hue center in degrees `[0.0, 360.0)`.
    pub hue_center_deg: f32,
    /// Full hue selection band width in degrees (`>= 360.0` selects all hues).
    pub hue_width_deg: f32,
    /// Softness/feathering width in degrees outside the core hue band.
    pub hue_softness_deg: f32,
    /// Minimum saturation in `[0.0, 1.0]`.
    pub sat_min: f32,
    /// Maximum saturation in `[0.0, 1.0]`.
    pub sat_max: f32,
    /// Softness/feathering outside `[sat_min, sat_max]`.
    pub sat_softness: f32,
    /// Minimum HSL lightness / luma in `[0.0, 1.0]`.
    pub luma_min: f32,
    /// Maximum HSL lightness / luma in `[0.0, 1.0]`.
    pub luma_max: f32,
    /// Softness/feathering outside `[luma_min, luma_max]`.
    pub luma_softness: f32,
    /// When `true`, inverts the resulting matte (`1.0 - matte`).
    pub invert: bool,
}

impl Default for HslQualifier {
    fn default() -> Self {
        Self {
            hue_center_deg: 0.0,
            hue_width_deg: 360.0,
            hue_softness_deg: 10.0,
            sat_min: 0.0,
            sat_max: 1.0,
            sat_softness: 0.05,
            luma_min: 0.0,
            luma_max: 1.0,
            luma_softness: 0.05,
            invert: false,
        }
    }
}

impl HslQualifier {
    /// Evaluates the qualifier matte in `[0.0, 1.0]` for an RGB pixel in `[0.0, 1.0]`.
    pub fn evaluate(&self, rgb: [f32; 3]) -> f32 {
        let rgb = sanitize_rgb(rgb);
        let (h_deg, s, l) = rgb_to_hsl(rgb);

        let hue_width = clamp_f32(self.hue_width_deg, 0.0, 360.0);
        let hue_m = if hue_width >= 360.0 {
            1.0
        } else {
            let half_w = hue_width * 0.5;
            let dist = circular_hue_distance_deg(h_deg, self.hue_center_deg);
            band_falloff(dist, half_w, clamp_f32(self.hue_softness_deg, 0.0, 180.0))
        };

        let sat_lo = clamp01(self.sat_min);
        let sat_hi = clamp01(self.sat_max).max(sat_lo);
        let sat_m = range_feather(s, sat_lo, sat_hi, clamp01(self.sat_softness));

        let luma_lo = clamp01(self.luma_min);
        let luma_hi = clamp01(self.luma_max).max(luma_lo);
        let luma_m = range_feather(l, luma_lo, luma_hi, clamp01(self.luma_softness));

        let matte = clamp01(hue_m * sat_m * luma_m);
        if self.invert {
            1.0 - matte
        } else {
            matte
        }
    }
}

/// Elliptical Vignette Power-Window masking a node's color grade in normalized frame coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PowerWindow {
    /// Center X in normalized frame coordinates `[0.0, 1.0]`.
    pub center_x: f32,
    /// Center Y in normalized frame coordinates `[0.0, 1.0]`.
    pub center_y: f32,
    /// Semi-major/horizontal radius in normalized frame units (`> 0.0`).
    pub rx: f32,
    /// Semi-minor/vertical radius in normalized frame units (`> 0.0`).
    pub ry: f32,
    /// Rotation angle in degrees.
    pub rotation_deg: f32,
    /// Radial feather width in normalized elliptical radius units (`>= 0.0`).
    pub feather: f32,
    /// When `true`, selects outside the ellipse (classic darkening vignette).
    pub invert: bool,
}

impl Default for PowerWindow {
    fn default() -> Self {
        Self {
            center_x: 0.5,
            center_y: 0.5,
            rx: 0.35,
            ry: 0.35,
            rotation_deg: 0.0,
            feather: 0.2,
            invert: false,
        }
    }
}

impl PowerWindow {
    /// Evaluates the power-window matte in `[0.0, 1.0]` at normalized frame coordinate `(x_norm, y_norm)`.
    pub fn evaluate(&self, x_norm: f32, y_norm: f32) -> f32 {
        let x = if x_norm.is_finite() { x_norm } else { 0.5 };
        let y = if y_norm.is_finite() { y_norm } else { 0.5 };
        let cx = if self.center_x.is_finite() { self.center_x } else { 0.5 };
        let cy = if self.center_y.is_finite() { self.center_y } else { 0.5 };
        let rx = if self.rx.is_finite() { self.rx.max(1e-5) } else { 0.35 };
        let ry = if self.ry.is_finite() { self.ry.max(1e-5) } else { 0.35 };
        let rot_rad = if self.rotation_deg.is_finite() {
            self.rotation_deg * (PI / 180.0)
        } else {
            0.0
        };
        let feather = if self.feather.is_finite() {
            self.feather.max(0.0)
        } else {
            0.0
        };

        let dx = x - cx;
        let dy = y - cy;
        let c = cos_f32(rot_rad);
        let s = sin_f32(rot_rad);
        // Rotate point into ellipse-local coordinates.
        let u = dx * c + dy * s;
        let v = -dx * s + dy * c;
        let dist = sqrt_f32((u / rx) * (u / rx) + (v / ry) * (v / ry));

        let inner = band_falloff(dist, 1.0, feather);
        if self.invert {
            1.0 - inner
        } else {
            inner
        }
    }
}

/// 3D `.cube` Lookup Table with exact 6-tetrahedra barycentric (tetrahedral) interpolation.
#[derive(Clone, Debug, PartialEq)]
pub struct Lut3d {
    /// Optional `TITLE` metadata parsed from the `.cube` header.
    pub title: Option<String>,
    /// Cube grid dimension `N` (`table.len() == N * N * N`).
    pub size: usize,
    /// Input domain minimum per channel (default `[0.0, 0.0, 0.0]`).
    pub domain_min: [f32; 3],
    /// Input domain maximum per channel (default `[1.0, 1.0, 1.0]`).
    pub domain_max: [f32; 3],
    /// LUT RGB triplets in Adobe `.cube` order: R varies fastest, then G, then B.
    pub table: Vec<[f32; 3]>,
}

impl Lut3d {
    /// Builds an identity 3D LUT of dimension `size` (`2..=MAX_LUT_3D_SIZE`).
    pub fn identity(size: usize) -> Result<Self, LutParseError> {
        if !(2..=MAX_LUT_3D_SIZE).contains(&size) {
            return Err(LutParseError::InvalidSize(size));
        }
        let denom = (size - 1) as f32;
        let mut table = Vec::with_capacity(size * size * size);
        for b in 0..size {
            let bf = b as f32 / denom;
            for g in 0..size {
                let gf = g as f32 / denom;
                for r in 0..size {
                    let rf = r as f32 / denom;
                    table.push([rf, gf, bf]);
                }
            }
        }
        Ok(Self {
            title: Some(String::from("Identity")),
            size,
            domain_min: [0.0, 0.0, 0.0],
            domain_max: [1.0, 1.0, 1.0],
            table,
        })
    }

    /// Parses an Adobe `.cube` 3D LUT from UTF-8 text.
    pub fn parse_cube(text: &str) -> Result<Self, LutParseError> {
        let mut title: Option<String> = None;
        let mut size: Option<usize> = None;
        let mut domain_min = [0.0_f32; 3];
        let mut domain_max = [1.0_f32; 3];
        let mut table: Vec<[f32; 3]> = Vec::new();

        for (idx, raw_line) in text.lines().enumerate() {
            let line_no = idx + 1;
            // Strip inline `#` comments and surrounding whitespace.
            let line = match raw_line.split_once('#') {
                Some((before, _)) => before.trim(),
                None => raw_line.trim(),
            };
            if line.is_empty() {
                continue;
            }

            if let Some(rest) = strip_keyword(line, "TITLE") {
                let cleaned = rest.trim().trim_matches('"');
                title = Some(cleaned.to_string());
                continue;
            }
            if strip_keyword(line, "LUT_1D_SIZE").is_some() {
                return Err(LutParseError::Unsupported1dLut);
            }
            if let Some(rest) = strip_keyword(line, "LUT_3D_SIZE") {
                if size.is_some() {
                    return Err(LutParseError::DuplicateLut3dSize);
                }
                let parsed = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or(LutParseError::InvalidSize(0))?;
                if !(2..=MAX_LUT_3D_SIZE).contains(&parsed) {
                    return Err(LutParseError::InvalidSize(parsed));
                }
                size = Some(parsed);
                table.reserve(parsed * parsed * parsed);
                continue;
            }
            if let Some(rest) = strip_keyword(line, "DOMAIN_MIN") {
                domain_min = parse_f32_triplet(rest).ok_or(LutParseError::InvalidDomain)?;
                continue;
            }
            if let Some(rest) = strip_keyword(line, "DOMAIN_MAX") {
                domain_max = parse_f32_triplet(rest).ok_or(LutParseError::InvalidDomain)?;
                continue;
            }

            let rgb = parse_f32_triplet(line)
                .ok_or(LutParseError::MalformedEntry { line: line_no })?;
            table.push(rgb);
        }

        let n = size.ok_or(LutParseError::MissingLut3dSize)?;
        for c in 0..3 {
            if !domain_min[c].is_finite()
                || !domain_max[c].is_finite()
                || domain_max[c] <= domain_min[c]
            {
                return Err(LutParseError::InvalidDomain);
            }
        }
        let expected = n * n * n;
        if table.len() != expected {
            return Err(LutParseError::EntryCountMismatch {
                expected,
                actual: table.len(),
            });
        }

        Ok(Self {
            title,
            size: n,
            domain_min,
            domain_max,
            table,
        })
    }

    #[inline]
    fn sample_grid(&self, r: usize, g: usize, b: usize) -> [f32; 3] {
        let n = self.size;
        self.table[r + g * n + b * n * n]
    }

    /// Evaluates the 3D LUT at `rgb` using true 6-tetrahedra barycentric interpolation.
    pub fn evaluate(&self, rgb: [f32; 3]) -> [f32; 3] {
        let n = self.size;
        if n < 2 || self.table.len() != n * n * n {
            return sanitize_rgb(rgb);
        }

        let max_idx = (n - 1) as f32;
        let mut coords = [0.0_f32; 3];
        for c in 0..3 {
            let v = if rgb[c].is_finite() { rgb[c] } else { 0.0 };
            let span = self.domain_max[c] - self.domain_min[c];
            let norm = if span > 1e-12 {
                clamp01((v - self.domain_min[c]) / span)
            } else {
                0.0
            };
            coords[c] = norm * max_idx;
        }

        let r0 = (floor_usize(coords[0])).min(n - 2);
        let g0 = (floor_usize(coords[1])).min(n - 2);
        let b0 = (floor_usize(coords[2])).min(n - 2);
        let r1 = r0 + 1;
        let g1 = g0 + 1;
        let b1 = b0 + 1;

        let dr = clamp01(coords[0] - r0 as f32);
        let dg = clamp01(coords[1] - g0 as f32);
        let db = clamp01(coords[2] - b0 as f32);

        let c000 = self.sample_grid(r0, g0, b0);
        let c111 = self.sample_grid(r1, g1, b1);

        // Partition the unit cube into 6 canonical tetrahedra sharing the (0,0,0)-(1,1,1) diagonal.
        let out = if dr >= dg {
            if dg >= db {
                // T1: dr >= dg >= db
                let c100 = self.sample_grid(r1, g0, b0);
                let c110 = self.sample_grid(r1, g1, b0);
                barycentric4(c000, 1.0 - dr, c100, dr - dg, c110, dg - db, c111, db)
            } else if dr >= db {
                // T2: dr >= db > dg
                let c100 = self.sample_grid(r1, g0, b0);
                let c101 = self.sample_grid(r1, g0, b1);
                barycentric4(c000, 1.0 - dr, c100, dr - db, c101, db - dg, c111, dg)
            } else {
                // T3: db > dr >= dg
                let c001 = self.sample_grid(r0, g0, b1);
                let c101 = self.sample_grid(r1, g0, b1);
                barycentric4(c000, 1.0 - db, c001, db - dr, c101, dr - dg, c111, dg)
            }
        } else if db > dg {
            // T6: db > dg > dr
            let c001 = self.sample_grid(r0, g0, b1);
            let c011 = self.sample_grid(r0, g1, b1);
            barycentric4(c000, 1.0 - db, c001, db - dg, c011, dg - dr, c111, dr)
        } else if db > dr {
            // T5: dg >= db > dr
            let c010 = self.sample_grid(r0, g1, b0);
            let c011 = self.sample_grid(r0, g1, b1);
            barycentric4(c000, 1.0 - dg, c010, dg - db, c011, db - dr, c111, dr)
        } else {
            // T4: dg > dr >= db
            let c010 = self.sample_grid(r0, g1, b0);
            let c110 = self.sample_grid(r1, g1, b0);
            barycentric4(c000, 1.0 - dg, c010, dg - dr, c110, dr - db, c111, db)
        };

        sanitize_rgb(out)
    }
}

/// A single grading node inside a [`ColorGradeGraph`].
#[derive(Clone, Debug, PartialEq)]
pub struct ColorNode {
    /// Unique identifier within the graph.
    pub id: NodeId,
    /// Human-readable label (e.g. `"Balance"`, `"Skin Key"`, `"Vignette"`).
    pub label: String,
    /// When `false`, bypasses this node's grade and forwards its input unchanged.
    pub enabled: bool,
    /// Input wiring topology (`Source`, `Serial`, `Parallel`, or `Layer`).
    pub topology: NodeTopology,
    /// Primary 3-way Lift/Gamma/Gain and balance controls.
    pub primary: PrimaryWheels,
    /// Optional HSL secondary qualifier matte.
    pub qualifier: Option<HslQualifier>,
    /// Optional elliptical power-window matte.
    pub power_window: Option<PowerWindow>,
    /// Optional 3D `.cube` LUT applied after primaries.
    pub lut3d: Option<Lut3d>,
    /// Node mix / key output gain in `[0.0, 1.0]` (default `1.0`).
    pub mix: f32,
}

impl ColorNode {
    /// Creates a new enabled serial node connected to `input` (`None` = source frame).
    pub fn serial(id: NodeId, label: impl Into<String>, input: Option<NodeId>) -> Self {
        Self {
            id,
            label: label.into(),
            enabled: true,
            topology: NodeTopology::Serial { input },
            primary: PrimaryWheels::default(),
            qualifier: None,
            power_window: None,
            lut3d: None,
            mix: 1.0,
        }
    }

    /// Creates a new enabled source node reading directly from the ungraded frame.
    pub fn source(id: NodeId, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            enabled: true,
            topology: NodeTopology::Source,
            primary: PrimaryWheels::default(),
            qualifier: None,
            power_window: None,
            lut3d: None,
            mix: 1.0,
        }
    }

    /// Creates a new enabled parallel mixer blending weighted upstream branches.
    pub fn parallel(id: NodeId, label: impl Into<String>, inputs: Vec<(NodeId, f32)>) -> Self {
        Self {
            id,
            label: label.into(),
            enabled: true,
            topology: NodeTopology::Parallel { inputs },
            primary: PrimaryWheels::default(),
            qualifier: None,
            power_window: None,
            lut3d: None,
            mix: 1.0,
        }
    }

    /// Creates a new enabled layer mixer compositing `top` over `base` via `top`'s matte.
    pub fn layer(id: NodeId, label: impl Into<String>, base: NodeId, top: NodeId, opacity: f32) -> Self {
        Self {
            id,
            label: label.into(),
            enabled: true,
            topology: NodeTopology::Layer { base, top, opacity },
            primary: PrimaryWheels::default(),
            qualifier: None,
            power_window: None,
            lut3d: None,
            mix: 1.0,
        }
    }

    /// Evaluates this node's local grade and selection matte on `input_rgb` at `(x_norm, y_norm)`.
    /// Returns `(output_rgb, selection_matte)`.
    pub fn apply_local(&self, input_rgb: [f32; 3], x_norm: f32, y_norm: f32) -> ([f32; 3], f32) {
        let base = sanitize_rgb(input_rgb);
        if !self.enabled {
            return (base, 0.0);
        }

        let mut matte = 1.0_f32;
        if let Some(ref q) = self.qualifier {
            matte *= q.evaluate(base);
        }
        if let Some(ref pw) = self.power_window {
            matte *= pw.evaluate(x_norm, y_norm);
        }
        matte = clamp01(matte);

        let weight = clamp01(matte * clamp01(self.mix));
        if weight <= 1e-6 {
            return (base, matte);
        }

        let mut graded = self.primary.apply(base);
        if let Some(ref lut) = self.lut3d {
            graded = lut.evaluate(graded);
        }

        (lerp_rgb(base, graded, weight), matte)
    }
}

/// DaVinci-style directed acyclic graph (DAG) of [`ColorNode`]s.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColorGradeGraph {
    nodes: BTreeMap<NodeId, ColorNode>,
    output_node: Option<NodeId>,
}

impl ColorGradeGraph {
    /// Creates an empty pass-through color grading graph.
    pub fn new() -> Self {
        Self {
            nodes: BTreeMap::new(),
            output_node: None,
        }
    }

    /// Adds a node to the graph. Fails with [`GraphError::DuplicateNode`] if its ID already exists.
    pub fn add_node(&mut self, node: ColorNode) -> Result<(), GraphError> {
        if self.nodes.contains_key(&node.id) {
            return Err(GraphError::DuplicateNode(node.id));
        }
        self.nodes.insert(node.id, node);
        Ok(())
    }

    /// Inserts or replaces a node by ID.
    pub fn upsert_node(&mut self, node: ColorNode) {
        self.nodes.insert(node.id, node);
    }

    /// Returns a reference to a node by ID.
    pub fn get_node(&self, id: NodeId) -> Option<&ColorNode> {
        self.nodes.get(&id)
    }

    /// Returns a mutable reference to a node by ID.
    pub fn get_node_mut(&mut self, id: NodeId) -> Option<&mut ColorNode> {
        self.nodes.get_mut(&id)
    }

    /// Sets the terminal output node of the graph.
    pub fn set_output(&mut self, id: NodeId) -> Result<(), GraphError> {
        if !self.nodes.contains_key(&id) {
            return Err(GraphError::MissingNode(id));
        }
        self.output_node = Some(id);
        Ok(())
    }

    /// Returns the configured output node ID, if any.
    pub fn output_node(&self) -> Option<NodeId> {
        self.output_node
    }

    /// Validates all node references and checks for cycles, returning a deterministic
    /// topological evaluation order (dependencies before dependents).
    pub fn validate(&self) -> Result<Vec<NodeId>, GraphError> {
        if let Some(out_id) = self.output_node {
            if !self.nodes.contains_key(&out_id) {
                return Err(GraphError::MissingNode(out_id));
            }
        }

        // Verify all referenced upstream nodes exist and Parallel nodes are non-empty.
        for (&id, node) in &self.nodes {
            match &node.topology {
                NodeTopology::Source => {}
                NodeTopology::Serial { input } => {
                    if let Some(dep) = input {
                        if !self.nodes.contains_key(dep) {
                            return Err(GraphError::MissingNode(*dep));
                        }
                    }
                }
                NodeTopology::Parallel { inputs } => {
                    if inputs.is_empty() {
                        return Err(GraphError::EmptyParallelInputs(id));
                    }
                    for &(dep, _) in inputs {
                        if !self.nodes.contains_key(&dep) {
                            return Err(GraphError::MissingNode(dep));
                        }
                    }
                }
                NodeTopology::Layer { base, top, .. } => {
                    if !self.nodes.contains_key(base) {
                        return Err(GraphError::MissingNode(*base));
                    }
                    if !self.nodes.contains_key(top) {
                        return Err(GraphError::MissingNode(*top));
                    }
                }
            }
        }

        // 3-color DFS (0 = unvisited, 1 = visiting, 2 = visited) for cycle detection & topo sort.
        let mut state: BTreeMap<NodeId, u8> = BTreeMap::new();
        let mut order: Vec<NodeId> = Vec::with_capacity(self.nodes.len());

        fn dfs(
            id: NodeId,
            nodes: &BTreeMap<NodeId, ColorNode>,
            state: &mut BTreeMap<NodeId, u8>,
            order: &mut Vec<NodeId>,
        ) -> Result<(), GraphError> {
            match state.get(&id).copied().unwrap_or(0) {
                1 => return Err(GraphError::CycleDetected(id)),
                2 => return Ok(()),
                _ => {}
            }
            state.insert(id, 1);

            if let Some(node) = nodes.get(&id) {
                match &node.topology {
                    NodeTopology::Source => {}
                    NodeTopology::Serial { input } => {
                        if let Some(dep) = input {
                            dfs(*dep, nodes, state, order)?;
                        }
                    }
                    NodeTopology::Parallel { inputs } => {
                        for &(dep, _) in inputs {
                            dfs(dep, nodes, state, order)?;
                        }
                    }
                    NodeTopology::Layer { base, top, .. } => {
                        dfs(*base, nodes, state, order)?;
                        dfs(*top, nodes, state, order)?;
                    }
                }
            }

            state.insert(id, 2);
            order.push(id);
            Ok(())
        }

        // Visit all nodes so cycles anywhere in the graph are always caught.
        let all_ids: Vec<NodeId> = self.nodes.keys().copied().collect();
        for id in all_ids {
            dfs(id, &self.nodes, &mut state, &mut order)?;
        }

        Ok(order)
    }

    /// Evaluates the full node graph for a single normalized RGB pixel at `(x_norm, y_norm)`.
    pub fn evaluate_pixel(
        &self,
        rgb: [f32; 3],
        x_norm: f32,
        y_norm: f32,
    ) -> Result<[f32; 3], GraphError> {
        let order = self.validate()?;
        let Some(out_id) = self.output_node else {
            return Ok(sanitize_rgb(rgb));
        };
        let mut scratch = vec![([0.0_f32; 3], 1.0_f32); order.len()];
        let index_map: BTreeMap<NodeId, usize> = order
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        let out_idx = index_map[&out_id];
        Ok(self.eval_with_plan(
            &order,
            &index_map,
            &mut scratch,
            out_idx,
            rgb,
            x_norm,
            y_norm,
        ))
    }

    /// Evaluates the full node graph in place on an `RGBA8888` frame buffer.
    /// Alpha bytes are preserved untouched.
    pub fn evaluate_frame_rgba8(
        &self,
        rgba: &mut [u8],
        width: u32,
        height: u32,
    ) -> Result<(), GraphError> {
        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if rgba.len() != expected {
            return Err(GraphError::InvalidFrameBuffer {
                expected,
                actual: rgba.len(),
            });
        }

        let order = self.validate()?;
        let Some(out_id) = self.output_node else {
            return Ok(());
        };
        if width == 0 || height == 0 {
            return Ok(());
        }

        let index_map: BTreeMap<NodeId, usize> = order
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        let out_idx = index_map[&out_id];
        let mut scratch = vec![([0.0_f32; 3], 1.0_f32); order.len()];

        let w = width as usize;
        let h = height as usize;
        let inv_w = if w > 1 { 1.0 / (w - 1) as f32 } else { 0.0 };
        let inv_h = if h > 1 { 1.0 / (h - 1) as f32 } else { 0.0 };

        for y in 0..h {
            let y_norm = if h > 1 { y as f32 * inv_h } else { 0.5 };
            let row_offset = y * w * 4;
            for x in 0..w {
                let x_norm = if w > 1 { x as f32 * inv_w } else { 0.5 };
                let idx = row_offset + x * 4;
                let src = [
                    rgba[idx] as f32 / 255.0,
                    rgba[idx + 1] as f32 / 255.0,
                    rgba[idx + 2] as f32 / 255.0,
                ];
                let graded = self.eval_with_plan(
                    &order,
                    &index_map,
                    &mut scratch,
                    out_idx,
                    src,
                    x_norm,
                    y_norm,
                );
                rgba[idx] = float_to_u8(graded[0]);
                rgba[idx + 1] = float_to_u8(graded[1]);
                rgba[idx + 2] = float_to_u8(graded[2]);
            }
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_with_plan(
        &self,
        order: &[NodeId],
        index_map: &BTreeMap<NodeId, usize>,
        scratch: &mut [([f32; 3], f32)],
        out_idx: usize,
        source_rgb: [f32; 3],
        x_norm: f32,
        y_norm: f32,
    ) -> [f32; 3] {
        let src = sanitize_rgb(source_rgb);

        for (slot, &id) in order.iter().enumerate() {
            let node = &self.nodes[&id];
            let incoming = match &node.topology {
                NodeTopology::Source => src,
                NodeTopology::Serial { input } => match input {
                    Some(dep) => scratch[index_map[dep]].0,
                    None => src,
                },
                NodeTopology::Parallel { inputs } => {
                    let mut sum = [0.0_f32; 3];
                    let mut weight_sum = 0.0_f32;
                    for &(dep, raw_w) in inputs {
                        let w = if raw_w.is_finite() { raw_w.max(0.0) } else { 0.0 };
                        let branch = scratch[index_map[&dep]].0;
                        sum[0] += branch[0] * w;
                        sum[1] += branch[1] * w;
                        sum[2] += branch[2] * w;
                        weight_sum += w;
                    }
                    if weight_sum > 1e-6 {
                        sanitize_rgb([
                            sum[0] / weight_sum,
                            sum[1] / weight_sum,
                            sum[2] / weight_sum,
                        ])
                    } else {
                        let inv = 1.0 / (inputs.len().max(1) as f32);
                        let mut avg = [0.0_f32; 3];
                        for &(dep, _) in inputs {
                            let branch = scratch[index_map[&dep]].0;
                            avg[0] += branch[0] * inv;
                            avg[1] += branch[1] * inv;
                            avg[2] += branch[2] * inv;
                        }
                        sanitize_rgb(avg)
                    }
                }
                NodeTopology::Layer { base, top, opacity } => {
                    let base_rgb = scratch[index_map[base]].0;
                    let (top_rgb, top_matte) = scratch[index_map[top]];
                    let alpha = clamp01(top_matte * clamp01(*opacity));
                    lerp_rgb(base_rgb, top_rgb, alpha)
                }
            };

            scratch[slot] = node.apply_local(incoming, x_norm, y_norm);
        }

        sanitize_rgb(scratch[out_idx].0)
    }
}

// ---------------------------------------------------------------------------
// Pure `no_std` color & math helpers
// ---------------------------------------------------------------------------

/// Converts normalized RGB `[0.0, 1.0]` to HSL `(hue_deg in [0, 360), sat in [0, 1], light in [0, 1])`.
pub fn rgb_to_hsl(rgb: [f32; 3]) -> (f32, f32, f32) {
    let r = clamp01(rgb[0]);
    let g = clamp01(rgb[1]);
    let b = clamp01(rgb[2]);

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let l = 0.5 * (max + min);

    if delta <= 1e-6 {
        return (0.0, 0.0, l);
    }

    let denom = 1.0 - abs_f32(2.0 * l - 1.0);
    let s = if denom > 1e-6 {
        clamp01(delta / denom)
    } else {
        0.0
    };

    let mut h = if abs_f32(max - r) <= 1e-7 {
        60.0 * (((g - b) / delta) % 6.0)
    } else if abs_f32(max - g) <= 1e-7 {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    if h < 0.0 {
        h += 360.0;
    }
    (h, s, l)
}

#[inline]
fn circular_hue_distance_deg(a: f32, b: f32) -> f32 {
    let a = wrap_360(a);
    let b = wrap_360(b);
    let diff = abs_f32(a - b);
    if diff > 180.0 {
        360.0 - diff
    } else {
        diff
    }
}

#[inline]
fn wrap_360(deg: f32) -> f32 {
    if !deg.is_finite() {
        return 0.0;
    }
    let mut d = deg % 360.0;
    if d < 0.0 {
        d += 360.0;
    }
    d
}

#[inline]
fn smoothstep01(t: f32) -> f32 {
    let x = clamp01(t);
    x * x * (3.0 - 2.0 * x)
}

#[inline]
fn band_falloff(dist: f32, half_width: f32, softness: f32) -> f32 {
    if dist <= half_width {
        1.0
    } else if softness <= 1e-6 {
        0.0
    } else {
        1.0 - smoothstep01((dist - half_width) / softness)
    }
}

#[inline]
fn range_feather(v: f32, lo: f32, hi: f32, softness: f32) -> f32 {
    if v >= lo && v <= hi {
        1.0
    } else if softness <= 1e-6 {
        0.0
    } else if v < lo {
        1.0 - smoothstep01((lo - v) / softness)
    } else {
        1.0 - smoothstep01((v - hi) / softness)
    }
}

#[inline]
fn barycentric4(
    p0: [f32; 3],
    w0: f32,
    p1: [f32; 3],
    w1: f32,
    p2: [f32; 3],
    w2: f32,
    p3: [f32; 3],
    w3: f32,
) -> [f32; 3] {
    [
        p0[0] * w0 + p1[0] * w1 + p2[0] * w2 + p3[0] * w3,
        p0[1] * w0 + p1[1] * w1 + p2[1] * w2 + p3[1] * w3,
        p0[2] * w0 + p1[2] * w1 + p2[2] * w2 + p3[2] * w3,
    ]
}

#[inline]
fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let w = clamp01(t);
    let inv = 1.0 - w;
    [
        clamp01(a[0] * inv + b[0] * w),
        clamp01(a[1] * inv + b[1] * w),
        clamp01(a[2] * inv + b[2] * w),
    ]
}

#[inline]
fn sanitize_rgb(rgb: [f32; 3]) -> [f32; 3] {
    [clamp01(rgb[0]), clamp01(rgb[1]), clamp01(rgb[2])]
}

#[inline]
fn clamp01(x: f32) -> f32 {
    if !x.is_finite() || x <= 0.0 {
        0.0
    } else if x >= 1.0 {
        1.0
    } else {
        x
    }
}

#[inline]
fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if !x.is_finite() {
        lo
    } else if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
fn abs_f32(x: f32) -> f32 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

#[inline]
fn floor_usize(x: f32) -> usize {
    if !x.is_finite() || x <= 0.0 {
        0
    } else {
        x as usize
    }
}

#[inline]
fn float_to_u8(x: f32) -> u8 {
    let scaled = clamp01(x) * 255.0 + 0.5;
    if scaled >= 255.0 {
        255
    } else if scaled <= 0.0 {
        0
    } else {
        scaled as u8
    }
}

#[inline]
fn sqrt_f32(x: f32) -> f32 {
    if !x.is_finite() || x <= 0.0 {
        return 0.0;
    }
    let guess_bits = ((x.to_bits() >> 1) + (0x3f80_0000u32 >> 1)) & 0x7fff_ffffu32;
    let mut g = f32::from_bits(guess_bits);
    for _ in 0..5 {
        g = 0.5 * (g + x / g);
    }
    g
}

#[inline]
fn ln_f32(x: f32) -> f32 {
    if !x.is_finite() || x <= 0.0 {
        return f32::NEG_INFINITY;
    }
    let bits = x.to_bits();
    let mut e = ((bits >> 23) & 0xff) as i32 - 127;
    let mut m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    if m > core::f32::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    let y = (m - 1.0) / (m + 1.0);
    let y2 = y * y;
    let mut term = y;
    let mut sum = y;
    for k in 1..=7 {
        term *= y2;
        sum += term / (2 * k + 1) as f32;
    }
    2.0 * sum + (e as f32) * LN_2
}

#[inline]
fn exp_f32(x: f32) -> f32 {
    if !x.is_finite() {
        return if x.is_sign_positive() { f32::INFINITY } else { 0.0 };
    }
    if x < -87.0 {
        return 0.0;
    }
    if x > 88.0 {
        return f32::INFINITY;
    }
    let k = if x >= 0.0 {
        (x / LN_2 + 0.5) as i32
    } else {
        (x / LN_2 - 0.5) as i32
    };
    let r = x - (k as f32) * LN_2;
    let mut term = 1.0_f32;
    let mut sum = 1.0_f32;
    for n in 1..=9 {
        term *= r / (n as f32);
        sum += term;
    }
    let exp_bits = ((k + 127).clamp(0, 255) as u32) << 23;
    sum * f32::from_bits(exp_bits)
}

#[inline]
fn exp2_f32(x: f32) -> f32 {
    exp_f32(x * LN_2)
}

#[inline]
fn pow_f32(base: f32, exp: f32) -> f32 {
    if !base.is_finite() || !exp.is_finite() || base <= 0.0 {
        return 0.0;
    }
    exp_f32(exp * ln_f32(base))
}

#[inline]
fn sin_f32(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    // Range-reduce to [-PI, PI].
    let mut r = x % TAU;
    if r > PI {
        r -= TAU;
    } else if r < -PI {
        r += TAU;
    }
    // Fold into [-PI/2, PI/2] for fast Taylor convergence.
    if r > PI * 0.5 {
        r = PI - r;
    } else if r < -PI * 0.5 {
        r = -PI - r;
    }
    let r2 = r * r;
    r * (1.0 - r2 / 6.0 * (1.0 - r2 / 20.0 * (1.0 - r2 / 42.0 * (1.0 - r2 / 72.0))))
}

#[inline]
fn cos_f32(x: f32) -> f32 {
    sin_f32(x + PI * 0.5)
}

fn strip_keyword<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(keyword)?;
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

fn parse_f32_triplet(s: &str) -> Option<[f32; 3]> {
    let mut iter = s.split_whitespace();
    let r = iter.next()?.parse::<f32>().ok()?;
    let g = iter.next()?.parse::<f32>().ok()?;
    let b = iter.next()?.parse::<f32>().ok()?;
    if iter.next().is_some() {
        return None;
    }
    if !r.is_finite() || !g.is_finite() || !b.is_finite() {
        return None;
    }
    Some([r, g, b])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
        abs_f32(a - b) <= eps
    }

    fn approx_rgb(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
        approx_eq(a[0], b[0], eps) && approx_eq(a[1], b[1], eps) && approx_eq(a[2], b[2], eps)
    }

    #[test]
    fn primary_wheels_neutrality_and_tinting() {
        let neutral = PrimaryWheels::default();
        assert!(neutral.is_identity());
        let sample = [0.25, 0.5, 0.75];
        assert!(approx_rgb(neutral.apply(sample), sample, 1e-6));

        // Lift raises shadows, Gain scales highlights, Gamma lifts midtones.
        let lifted = PrimaryWheels {
            lift: [0.1, 0.0, 0.0],
            ..PrimaryWheels::default()
        };
        let black_out = lifted.apply([0.0, 0.0, 0.0]);
        assert!(approx_rgb(black_out, [0.1, 0.0, 0.0], 1e-5));

        let gained = PrimaryWheels {
            gain: [1.0, 0.5, 1.0],
            ..PrimaryWheels::default()
        };
        let white_out = gained.apply([1.0, 1.0, 1.0]);
        assert!(approx_rgb(white_out, [1.0, 0.5, 1.0], 1e-5));

        let gamma_up = PrimaryWheels {
            gamma: [2.0, 2.0, 2.0],
            ..PrimaryWheels::default()
        };
        let mid = gamma_up.apply([0.25, 0.25, 0.25]);
        assert!(approx_rgb(mid, [0.5, 0.5, 0.5], 1e-4));

        // Warm temperature boosts red and reduces blue; negative tint pushes green.
        let warm = PrimaryWheels {
            temperature: 0.5,
            tint: -0.5,
            ..PrimaryWheels::default()
        };
        let gray = warm.apply([0.5, 0.5, 0.5]);
        assert!(gray[0] > 0.5 && gray[1] > 0.5 && gray[2] < 0.5);

        // NaN/Inf inputs clamp safely to finite [0, 1].
        let bad = lifted.apply([f32::NAN, f32::INFINITY, f32::NEG_INFINITY]);
        for c in bad {
            assert!(c.is_finite() && (0.0..=1.0).contains(&c));
        }
    }

    #[test]
    fn serial_parallel_and_layer_graph_evaluation() {
        // 1. Serial chain: Source(1) -> Exposure +1 EV(2) -> Desaturate(3)
        let mut graph = ColorGradeGraph::new();
        graph.add_node(ColorNode::source(1, "Source")).unwrap();
        let mut n2 = ColorNode::serial(2, "Gain", Some(1));
        n2.primary.gain = [1.0, 0.5, 0.5];
        graph.add_node(n2).unwrap();

        let mut n3 = ColorNode::serial(3, "Mono", Some(2));
        n3.primary.saturation = 0.0;
        graph.add_node(n3).unwrap();
        graph.set_output(3).unwrap();

        let out = graph.evaluate_pixel([0.8, 0.4, 0.2], 0.5, 0.5).unwrap();
        // After n2: [0.8, 0.2, 0.1]. After n3 mono: luma = 0.2126*0.8 + 0.7152*0.2 + 0.0722*0.1 = 0.32034
        assert!(approx_rgb(out, [0.32034, 0.32034, 0.32034], 1e-4));

        // 2. Parallel blend: 75% red branch + 25% blue branch.
        let mut pgraph = ColorGradeGraph::new();
        let mut b1 = ColorNode::serial(10, "RedLift", None);
        b1.primary.lift = [1.0, 0.0, 0.0];
        let mut b2 = ColorNode::serial(11, "BlueLift", None);
        b2.primary.lift = [0.0, 0.0, 1.0];
        let mix = ColorNode::parallel(12, "ParallelMix", vec![(10, 3.0), (11, 1.0)]);
        pgraph.add_node(b1).unwrap();
        pgraph.add_node(b2).unwrap();
        pgraph.add_node(mix).unwrap();
        pgraph.set_output(12).unwrap();

        let p_out = pgraph.evaluate_pixel([0.0, 0.0, 0.0], 0.5, 0.5).unwrap();
        assert!(approx_rgb(p_out, [0.75, 0.0, 0.25], 1e-5));

        // 3. Layer composite: base darkens frame, top lifts red ONLY inside center power window.
        let mut lgraph = ColorGradeGraph::new();
        let mut base = ColorNode::serial(20, "BaseDark", None);
        base.primary.gain = [0.2, 0.2, 0.2];
        let mut top = ColorNode::serial(21, "TopRedKey", None);
        top.primary.lift = [0.8, 0.0, 0.0];
        top.power_window = Some(PowerWindow {
            center_x: 0.5,
            center_y: 0.5,
            rx: 0.2,
            ry: 0.2,
            rotation_deg: 0.0,
            feather: 0.0,
            invert: false,
        });
        let layer = ColorNode::layer(22, "LayerMix", 20, 21, 1.0);
        lgraph.add_node(base).unwrap();
        lgraph.add_node(top).unwrap();
        lgraph.add_node(layer).unwrap();
        lgraph.set_output(22).unwrap();

        // Inside window (0.5, 0.5): top matte = 1.0 -> top overrides base.
        let inside = lgraph.evaluate_pixel([0.5, 0.5, 0.5], 0.5, 0.5).unwrap();
        // Top lifts 0.5 -> 0.5*1 + 0.8*0.5 = 0.9 for R, 0.5 for G/B.
        assert!(approx_rgb(inside, [0.9, 0.5, 0.5], 1e-4));

        // Outside window (0.0, 0.0): top matte = 0.0 -> base shows through ([0.1, 0.1, 0.1]).
        let outside = lgraph.evaluate_pixel([0.5, 0.5, 0.5], 0.0, 0.0).unwrap();
        assert!(approx_rgb(outside, [0.1, 0.1, 0.1], 1e-4));
    }

    #[test]
    fn cycle_detection_rejects_direct_and_indirect_cycles() {
        // Direct self-cycle.
        let mut g1 = ColorGradeGraph::new();
        g1.add_node(ColorNode::serial(1, "SelfLoop", Some(1))).unwrap();
        g1.set_output(1).unwrap();
        assert_eq!(g1.validate(), Err(GraphError::CycleDetected(1)));

        // Indirect 3-node cycle: 1 -> 2 -> 3 -> 1.
        let mut g2 = ColorGradeGraph::new();
        g2.add_node(ColorNode::serial(1, "A", Some(3))).unwrap();
        g2.add_node(ColorNode::serial(2, "B", Some(1))).unwrap();
        g2.add_node(ColorNode::serial(3, "C", Some(2))).unwrap();
        g2.set_output(3).unwrap();
        assert!(matches!(g2.validate(), Err(GraphError::CycleDetected(_))));
        assert!(matches!(
            g2.evaluate_pixel([0.5, 0.5, 0.5], 0.5, 0.5),
            Err(GraphError::CycleDetected(_))
        ));
    }

    #[test]
    fn hsl_qualifier_isolates_target_hue_with_soft_feathering() {
        // Select pure red (~0°/360°), high saturation, mid lightness.
        let qual = HslQualifier {
            hue_center_deg: 0.0,
            hue_width_deg: 30.0,
            hue_softness_deg: 20.0,
            sat_min: 0.5,
            sat_max: 1.0,
            sat_softness: 0.1,
            luma_min: 0.2,
            luma_max: 0.8,
            luma_softness: 0.1,
            invert: false,
        };

        // Pure red: H=0°, S=1.0, L=0.5 -> full matte 1.0.
        assert!(approx_eq(qual.evaluate([1.0, 0.0, 0.0]), 1.0, 1e-5));
        // Wrap-around near 350° (red-magenta): within 15° half-width -> 1.0.
        assert!(approx_eq(qual.evaluate([1.0, 0.0, 0.15]), 1.0, 1e-5));
        // Pure green (120°) and blue (240°): matte = 0.0.
        assert!(approx_eq(qual.evaluate([0.0, 1.0, 0.0]), 0.0, 1e-5));
        assert!(approx_eq(qual.evaluate([0.0, 0.0, 1.0]), 0.0, 1e-5));
        // Neutral gray (S=0): rejected.
        assert!(approx_eq(qual.evaluate([0.5, 0.5, 0.5]), 0.0, 1e-5));
        // Orange at ~25° (inside feather zone 15°..35°): partial matte strictly in (0, 1).
        let feathered = qual.evaluate([1.0, 0.42, 0.0]);
        assert!(feathered > 0.05 && feathered < 0.95);
    }

    #[test]
    fn cube_lut3d_parsing_identity_tetrahedral_accuracy_and_malformed_errors() {
        // 1. Identity 5x5x5 LUT reproduces arbitrary samples accurately.
        let id = Lut3d::identity(5).unwrap();
        for &p in &[
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.13, 0.67, 0.42],
            [0.88, 0.21, 0.95],
            [0.37, 0.71, 0.19],
        ] {
            assert!(approx_rgb(id.evaluate(p), p, 1e-5));
        }

        // 2. Custom affine 3D LUT parsed from `.cube` text:
        //    f(r, g, b) = [0.2 + 0.6*r + 0.1*g, 0.1 + 0.5*g + 0.2*b, 0.05 + 0.3*r + 0.5*b]
        //    Tetrahedral interpolation is exact for any affine transform across all 6 tetrahedra.
        let mut cube_text = String::from(
            "# Custom affine test LUT\nTITLE \"AffineTest\"\nLUT_3D_SIZE 3\nDOMAIN_MIN 0.0 0.0 0.0\nDOMAIN_MAX 1.0 1.0 1.0\n",
        );
        let affine = |r: f32, g: f32, b: f32| -> [f32; 3] {
            [
                0.2 + 0.6 * r + 0.1 * g,
                0.1 + 0.5 * g + 0.2 * b,
                0.05 + 0.3 * r + 0.5 * b,
            ]
        };
        for bi in 0..3 {
            let b = bi as f32 / 2.0;
            for gi in 0..3 {
                let g = gi as f32 / 2.0;
                for ri in 0..3 {
                    let r = ri as f32 / 2.0;
                    let v = affine(r, g, b);
                    cube_text.push_str(&alloc::format!("{:.6} {:.6} {:.6}\n", v[0], v[1], v[2]));
                }
            }
        }
        let lut = Lut3d::parse_cube(&cube_text).unwrap();
        assert_eq!(lut.title.as_deref(), Some("AffineTest"));
        assert_eq!(lut.size, 3);

        // Test one point inside each of the 6 canonical tetrahedra!
        let tetra_samples = [
            [0.40, 0.25, 0.10], // T1: dr > dg > db
            [0.40, 0.10, 0.25], // T2: dr > db > dg
            [0.25, 0.10, 0.40], // T3: db > dr > dg
            [0.25, 0.40, 0.10], // T4: dg > dr > db
            [0.10, 0.40, 0.25], // T5: dg > db > dr
            [0.10, 0.25, 0.40], // T6: db > dg > dr
        ];
        for p in tetra_samples {
            let got = lut.evaluate(p);
            let want = affine(p[0], p[1], p[2]);
            assert!(approx_rgb(got, want, 1e-5), "mismatch for {:?}: got {:?}, want {:?}", p, got, want);
        }

        // 3. Malformed `.cube` error handling.
        assert_eq!(Lut3d::parse_cube("0.0 0.0 0.0\n"), Err(LutParseError::MissingLut3dSize));
        assert_eq!(Lut3d::parse_cube("LUT_1D_SIZE 32\n"), Err(LutParseError::Unsupported1dLut));
        assert_eq!(Lut3d::parse_cube("LUT_3D_SIZE 1\n"), Err(LutParseError::InvalidSize(1)));
        assert_eq!(
            Lut3d::parse_cube("LUT_3D_SIZE 2\nDOMAIN_MIN 1.0 0.0 0.0\nDOMAIN_MAX 0.5 1.0 1.0\n0 0 0\n"),
            Err(LutParseError::InvalidDomain)
        );
        assert_eq!(
            Lut3d::parse_cube("LUT_3D_SIZE 2\n0.0 0.0 0.0\n"),
            Err(LutParseError::EntryCountMismatch { expected: 8, actual: 1 })
        );
        assert_eq!(
            Lut3d::parse_cube("LUT_3D_SIZE 2\n0.0 bad 0.0\n"),
            Err(LutParseError::MalformedEntry { line: 2 })
        );
    }

    #[test]
    fn power_window_masks_frame_rgba8_and_preserves_alpha() {
        let mut graph = ColorGradeGraph::new();
        let mut vig = ColorNode::serial(1, "Vignette", None);
        vig.primary.gain = [0.25, 0.25, 0.25];
        vig.power_window = Some(PowerWindow {
            center_x: 0.5,
            center_y: 0.5,
            rx: 0.3,
            ry: 0.3,
            rotation_deg: 30.0,
            feather: 0.15,
            invert: true, // darken outside the ellipse
        });
        graph.add_node(vig).unwrap();
        graph.set_output(1).unwrap();

        // 5x5 uniform mid-gray frame with distinct alpha=200.
        let mut frame = vec![0u8; 5 * 5 * 4];
        for px in frame.chunks_exact_mut(4) {
            px[0] = 200;
            px[1] = 200;
            px[2] = 200;
            px[3] = 200;
        }
        graph.evaluate_frame_rgba8(&mut frame, 5, 5).unwrap();

        // Center pixel (2,2) -> (0.5, 0.5): inside ellipse -> inverted matte = 0 -> untouched (200).
        let center = (2 * 5 + 2) * 4;
        assert_eq!(frame[center], 200);
        assert_eq!(frame[center + 3], 200);

        // Corner pixel (0,0) -> (0.0, 0.0): well outside ellipse -> inverted matte = 1 -> darkened to ~50.
        assert!(frame[0] <= 52 && frame[0] >= 48);
        assert_eq!(frame[3], 200);
    }
}
