// SPDX-License-Identifier: GPL-3.0-only
//! W3C Web Audio `PannerNode` and `AudioListener` 3D spatializer for `#![no_std]`
//! zero-allocation 128-sample [`RenderQuantum`] rendering.
//!
//! Supports:
//! - Right-handed listener orthonormal basis (`position`, `forward`, `up`).
//! - Source azimuth (`[-180°, 180°]`) and elevation (`[-90°, 90°]`) computation.
//! - W3C `DistanceModel::{Linear, Inverse, Exponential}` distance rolloff.
//! - Directional sound cone attenuation (`coneInnerAngle`, `coneOuterAngle`, `coneOuterGain`).
//! - `PanningModel::{EqualPower, Hrtf}` stereo rendering with Woodworth-Schlosberg
//!   spherical-head ITD fractional delay lines and ILD head-shadowing.

use core::f32::consts::{FRAC_PI_2, PI};

use crate::quantum_graph::{RenderQuantum, RENDER_QUANTUM_FRAMES};

const RAD_TO_DEG: f32 = 180.0 / PI;
const DEG_TO_RAD: f32 = PI / 180.0;
/// Average human head radius in meters (Woodworth-Schlosberg ITD model).
const HEAD_RADIUS_M: f32 = 0.0875;
/// Speed of sound in air at ~20°C (m/s).
const SPEED_OF_SOUND_MPS: f32 = 343.0;
/// Inline power-of-two delay line capacity for HRTF ITD (supports >1.3 ms at 48 kHz).
const ITD_BUF_LEN: usize = 64;

/// 3D Cartesian vector used for listener and source coordinates and orientations.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    /// Constructs a new `Vec3`.
    #[inline]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    /// Vector subtraction `self - rhs`.
    #[inline]
    pub fn sub(self, rhs: Self) -> Self {
        Self {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
            z: self.z - rhs.z,
        }
    }

    /// Dot product.
    #[inline]
    pub fn dot(self, rhs: Self) -> f32 {
        self.x * rhs.x + self.y * rhs.y + self.z * rhs.z
    }

    /// Right-handed cross product `self x rhs`.
    #[inline]
    pub fn cross(self, rhs: Self) -> Self {
        Self {
            x: self.y * rhs.z - self.z * rhs.y,
            y: self.z * rhs.x - self.x * rhs.z,
            z: self.x * rhs.y - self.y * rhs.x,
        }
    }

    /// Euclidean length.
    #[inline]
    pub fn length(self) -> f32 {
        libm::sqrtf(self.dot(self))
    }

    /// Unit-length vector, or `None` if the vector is near-zero or non-finite.
    #[inline]
    pub fn normalized(self) -> Option<Self> {
        let len = self.length();
        if !len.is_finite() || len < 1e-7 {
            return None;
        }
        let inv = 1.0 / len;
        Some(Self {
            x: self.x * inv,
            y: self.y * inv,
            z: self.z * inv,
        })
    }
}

/// Orthonormal listener coordinate frame in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrthonormalBasis {
    pub right: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
}

/// W3C `AudioListener` representing the listener's 3D position and orientation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioListener {
    pub position: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
}

impl Default for AudioListener {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioListener {
    /// Creates a listener at the origin facing `-Z` with `+Y` up (W3C default).
    #[inline]
    pub const fn new() -> Self {
        Self {
            position: Vec3::new(0.0, 0.0, 0.0),
            forward: Vec3::new(0.0, 0.0, -1.0),
            up: Vec3::new(0.0, 1.0, 0.0),
        }
    }

    /// Sets the listener's 3D position.
    #[inline]
    pub fn set_position(&mut self, x: f32, y: f32, z: f32) {
        self.position = Vec3::new(x, y, z);
    }

    /// Sets the listener's forward and up orientation vectors.
    #[inline]
    pub fn set_orientation(&mut self, forward: Vec3, up: Vec3) {
        self.forward = forward;
        self.up = up;
    }

    /// Computes an orthonormal `(right, up, forward)` basis from `self.forward`
    /// and `self.up`, falling back to the canonical W3C basis if vectors are
    /// degenerate or collinear.
    pub fn basis(&self) -> OrthonormalBasis {
        let forward = match self.forward.normalized() {
            Some(f) => f,
            None => {
                return OrthonormalBasis {
                    right: Vec3::new(1.0, 0.0, 0.0),
                    up: Vec3::new(0.0, 1.0, 0.0),
                    forward: Vec3::new(0.0, 0.0, -1.0),
                };
            }
        };
        let right = match forward.cross(self.up).normalized() {
            Some(r) => r,
            None => {
                // `forward` and `up` are collinear; choose a safe perpendicular fallback.
                let fallback_up = if libm::fabsf(forward.y) < 0.9 {
                    Vec3::new(0.0, 1.0, 0.0)
                } else {
                    Vec3::new(1.0, 0.0, 0.0)
                };
                forward
                    .cross(fallback_up)
                    .normalized()
                    .unwrap_or(Vec3::new(1.0, 0.0, 0.0))
            }
        };
        let up = right
            .cross(forward)
            .normalized()
            .unwrap_or(Vec3::new(0.0, 1.0, 0.0));
        OrthonormalBasis { right, up, forward }
    }
}

/// W3C `DistanceModelType` controlling distance attenuation rolloff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistanceModel {
    Linear,
    Inverse,
    Exponential,
}

/// W3C `PanningModelType` controlling stereo spatialization algorithm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanningModel {
    EqualPower,
    Hrtf,
}

/// Source polar coordinates relative to an [`AudioListener`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpatialAngles {
    /// Horizontal angle in degrees `[-180, 180]`: `0` front, `+90` right, `-90` left.
    pub azimuth_deg: f32,
    /// Vertical angle in degrees `[-90, 90]`: `+90` above, `-90` below.
    pub elevation_deg: f32,
    /// Euclidean distance between source and listener.
    pub distance: f32,
}

/// W3C `PannerNode` performing zero-allocation 3D spatialization on 128-sample
/// [`RenderQuantum`] buffers.
#[derive(Clone, Copy, Debug)]
pub struct PannerNode {
    pub position: Vec3,
    pub orientation: Vec3,
    pub distance_model: DistanceModel,
    pub panning_model: PanningModel,
    pub ref_distance: f32,
    pub max_distance: f32,
    pub rolloff_factor: f32,
    pub cone_inner_angle: f32,
    pub cone_outer_angle: f32,
    pub cone_outer_gain: f32,
    sample_rate: f32,
    // Inline HRTF ITD delay lines & head-shadow one-pole lowpass state (zero alloc).
    delay_l: [f32; ITD_BUF_LEN],
    delay_r: [f32; ITD_BUF_LEN],
    delay_write: usize,
    lp_l: f32,
    lp_r: f32,
}

impl Default for PannerNode {
    fn default() -> Self {
        Self::new(crate::RATE as f32)
    }
}

impl PannerNode {
    /// Creates a `PannerNode` with W3C default parameters at `sample_rate` Hz.
    pub const fn new(sample_rate: f32) -> Self {
        let sr = if sample_rate > 0.0 {
            sample_rate
        } else {
            crate::RATE as f32
        };
        Self {
            position: Vec3::new(0.0, 0.0, 0.0),
            orientation: Vec3::new(1.0, 0.0, 0.0),
            distance_model: DistanceModel::Inverse,
            panning_model: PanningModel::EqualPower,
            ref_distance: 1.0,
            max_distance: 10_000.0,
            rolloff_factor: 1.0,
            cone_inner_angle: 360.0,
            cone_outer_angle: 360.0,
            cone_outer_gain: 0.0,
            sample_rate: sr,
            delay_l: [0.0; ITD_BUF_LEN],
            delay_r: [0.0; ITD_BUF_LEN],
            delay_write: 0,
            lp_l: 0.0,
            lp_r: 0.0,
        }
    }

    /// Sets the 3D position of the audio source.
    #[inline]
    pub fn set_position(&mut self, x: f32, y: f32, z: f32) {
        self.position = Vec3::new(x, y, z);
    }

    /// Sets the directional orientation vector of the audio source.
    #[inline]
    pub fn set_orientation(&mut self, x: f32, y: f32, z: f32) {
        self.orientation = Vec3::new(x, y, z);
    }

    /// Configures the directional sound cone (`inner_deg`, `outer_deg`, `outer_gain`).
    #[inline]
    pub fn set_cone(&mut self, inner_angle_deg: f32, outer_angle_deg: f32, outer_gain: f32) {
        self.cone_inner_angle = inner_angle_deg.clamp(0.0, 360.0);
        self.cone_outer_angle = outer_angle_deg.clamp(self.cone_inner_angle, 360.0);
        self.cone_outer_gain = outer_gain.clamp(0.0, 1.0);
    }

    /// Resets internal HRTF delay lines and lowpass filter state.
    pub fn reset(&mut self) {
        self.delay_l = [0.0; ITD_BUF_LEN];
        self.delay_r = [0.0; ITD_BUF_LEN];
        self.delay_write = 0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
    }

    /// Computes source azimuth, elevation, and distance relative to `listener`.
    pub fn compute_angles(&self, listener: &AudioListener) -> SpatialAngles {
        let rel = self.position.sub(listener.position);
        let distance = rel.length();
        if !distance.is_finite() || distance < 1e-7 {
            return SpatialAngles {
                azimuth_deg: 0.0,
                elevation_deg: 0.0,
                distance: 0.0,
            };
        }

        let basis = listener.basis();
        let x = rel.dot(basis.right);
        let y = rel.dot(basis.up);
        let z = rel.dot(basis.forward);

        let sin_el = (y / distance).clamp(-1.0, 1.0);
        let elevation_deg = libm::asinf(sin_el) * RAD_TO_DEG;

        // Horizontal azimuth: 0° front (+forward), +90° right (+right), -90° left (-right).
        let azimuth_deg = if libm::fabsf(x) < 1e-7 && libm::fabsf(z) < 1e-7 {
            0.0
        } else {
            libm::atan2f(x, z) * RAD_TO_DEG
        };

        SpatialAngles {
            azimuth_deg,
            elevation_deg,
            distance,
        }
    }

    /// Computes distance attenuation gain according to `self.distance_model`.
    pub fn distance_gain(&self, distance: f32) -> f32 {
        let ref_d = self.ref_distance.max(1e-6);
        let max_d = self.max_distance.max(ref_d);
        let rolloff = self.rolloff_factor.max(0.0);
        let d = if distance.is_finite() {
            distance.max(0.0)
        } else {
            max_d
        };

        match self.distance_model {
            DistanceModel::Linear => {
                let d_clamped = d.clamp(ref_d, max_d);
                let span = max_d - ref_d;
                if span <= 1e-7 {
                    1.0
                } else {
                    (1.0 - rolloff * (d_clamped - ref_d) / span).clamp(0.0, 1.0)
                }
            }
            DistanceModel::Inverse => {
                let d_eff = d.max(ref_d);
                let denom = ref_d + rolloff * (d_eff - ref_d);
                if denom <= 1e-7 {
                    1.0
                } else {
                    (ref_d / denom).clamp(0.0, 1.0)
                }
            }
            DistanceModel::Exponential => {
                let d_eff = d.max(ref_d);
                libm::powf(d_eff / ref_d, -rolloff).clamp(0.0, 1.0)
            }
        }
    }

    /// Computes directional sound cone attenuation gain relative to `listener`.
    pub fn cone_gain(&self, listener: &AudioListener) -> f32 {
        let inner = self.cone_inner_angle.clamp(0.0, 360.0);
        let outer = self.cone_outer_angle.clamp(inner, 360.0);
        let outer_gain = self.cone_outer_gain.clamp(0.0, 1.0);

        if inner >= 360.0 {
            return 1.0;
        }
        let Some(orient_dir) = self.orientation.normalized() else {
            return 1.0;
        };
        let Some(to_listener_dir) = listener.position.sub(self.position).normalized() else {
            return 1.0;
        };

        let cos_angle = orient_dir.dot(to_listener_dir).clamp(-1.0, 1.0);
        let abs_angle_deg = libm::acosf(cos_angle) * RAD_TO_DEG;

        let half_inner = inner * 0.5;
        let half_outer = outer * 0.5;
        if abs_angle_deg <= half_inner {
            1.0
        } else if abs_angle_deg >= half_outer {
            outer_gain
        } else {
            let span = (half_outer - half_inner).max(1e-6);
            let t = (abs_angle_deg - half_inner) / span;
            1.0 + (outer_gain - 1.0) * t
        }
    }

    /// Folds azimuth from `[-180, 180]` into `[-90, 90]` per W3C equal-power panning spec.
    #[inline]
    fn fold_azimuth(azimuth_deg: f32) -> f32 {
        let mut az = azimuth_deg.clamp(-180.0, 180.0);
        if az < -90.0 {
            az = -180.0 - az;
        } else if az > 90.0 {
            az = 180.0 - az;
        }
        az
    }

    /// Computes Woodworth-Schlosberg ITD delay in samples `(left_delay, right_delay)`
    /// for the given azimuth in degrees.
    pub fn itd_delay_samples(&self, azimuth_deg: f32) -> (f32, f32) {
        let folded = Self::fold_azimuth(azimuth_deg);
        let theta = libm::fabsf(folded) * DEG_TO_RAD;
        let itd_sec = (HEAD_RADIUS_M / SPEED_OF_SOUND_MPS) * (theta + libm::sinf(theta));
        let delay_samples = (itd_sec * self.sample_rate).clamp(0.0, (ITD_BUF_LEN - 2) as f32);
        if folded >= 0.0 {
            // Source on the right -> left (contralateral) ear is delayed.
            (delay_samples, 0.0)
        } else {
            // Source on the left -> right (contralateral) ear is delayed.
            (0.0, delay_samples)
        }
    }

    /// Linearly interpolated read from a power-of-two delay ring buffer.
    #[inline]
    fn read_delay(buf: &[f32; ITD_BUF_LEN], write_pos: usize, delay_samples: f32) -> f32 {
        let int_delay = delay_samples as usize;
        let frac = delay_samples - (int_delay as f32);
        let mask = ITD_BUF_LEN - 1;
        let idx0 = write_pos.wrapping_sub(int_delay) & mask;
        let idx1 = write_pos.wrapping_sub(int_delay + 1) & mask;
        buf[idx0] + (buf[idx1] - buf[idx0]) * frac
    }

    /// Processes one 128-sample [`RenderQuantum`] through the 3D spatializer into
    /// `output` with **zero heap allocations**.
    pub fn process(
        &mut self,
        listener: &AudioListener,
        input: &RenderQuantum,
        output: &mut RenderQuantum,
    ) {
        if input.silent {
            output.clear();
            return;
        }

        let angles = self.compute_angles(listener);
        let total_atten = self.distance_gain(angles.distance) * self.cone_gain(listener);
        if total_atten <= 1e-7 {
            output.clear();
            return;
        }

        output.silent = false;

        match self.panning_model {
            PanningModel::EqualPower => {
                let az = Self::fold_azimuth(angles.azimuth_deg);
                let x = (az + 90.0) / 180.0; // [0.0, 1.0]
                let gain_l = libm::cosf(x * FRAC_PI_2) * total_atten;
                let gain_r = libm::sinf(x * FRAC_PI_2) * total_atten;

                for i in 0..RENDER_QUANTUM_FRAMES {
                    let mono = 0.5 * (input.left[i] + input.right[i]);
                    output.left[i] = mono * gain_l;
                    output.right[i] = mono * gain_r;
                }
            }
            PanningModel::Hrtf => {
                let az = Self::fold_azimuth(angles.azimuth_deg);
                let (delay_l_samp, delay_r_samp) = self.itd_delay_samples(angles.azimuth_deg);

                // ILD gains: equal-power base blended with head-shadow attenuation on
                // the contralateral ear, plus subtle elevation cue scaling.
                let x = (az + 90.0) / 180.0;
                let el_factor = 1.0 - 0.12 * libm::fabsf(libm::sinf(angles.elevation_deg * DEG_TO_RAD));
                let shadow = libm::fabsf(az) / 90.0; // 0 front, 1 full side

                let (ild_l, ild_r, lp_coeff_l, lp_coeff_r) = if az >= 0.0 {
                    // Right ear near, left ear head-shadowed.
                    let gl = libm::cosf(x * FRAC_PI_2) * (1.0 - 0.35 * shadow);
                    let gr = libm::sinf(x * FRAC_PI_2) * (1.0 + 0.10 * shadow);
                    // Contralateral ear gets stronger lowpass shadowing.
                    let alpha_l = 0.15 + 0.55 * shadow;
                    (gl, gr, alpha_l, 0.05)
                } else {
                    // Left ear near, right ear head-shadowed.
                    let gl = libm::cosf(x * FRAC_PI_2) * (1.0 + 0.10 * shadow);
                    let gr = libm::sinf(x * FRAC_PI_2) * (1.0 - 0.35 * shadow);
                    let alpha_r = 0.15 + 0.55 * shadow;
                    (gl, gr, 0.05, alpha_r)
                };

                let scale_l = ild_l * el_factor * total_atten;
                let scale_r = ild_r * el_factor * total_atten;
                let mask = ITD_BUF_LEN - 1;

                for i in 0..RENDER_QUANTUM_FRAMES {
                    let mono = 0.5 * (input.left[i] + input.right[i]);
                    self.delay_l[self.delay_write] = mono;
                    self.delay_r[self.delay_write] = mono;

                    let dl = Self::read_delay(&self.delay_l, self.delay_write, delay_l_samp);
                    let dr = Self::read_delay(&self.delay_r, self.delay_write, delay_r_samp);

                    // One-pole head-shadow lowpass filter per ear.
                    self.lp_l += (1.0 - lp_coeff_l) * (dl - self.lp_l);
                    self.lp_r += (1.0 - lp_coeff_r) * (dr - self.lp_r);

                    output.left[i] = self.lp_l * scale_l;
                    output.right[i] = self.lp_r * scale_r;

                    self.delay_write = (self.delay_write + 1) & mask;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_orthonormal_basis_and_source_azimuth_elevation() {
        let mut listener = AudioListener::new();
        let basis = listener.basis();
        // Default: forward=(0,0,-1), up=(0,1,0) => right=(1,0,0)
        assert!(libm::fabsf(basis.right.x - 1.0) < 1e-6);
        assert!(libm::fabsf(basis.up.y - 1.0) < 1e-6);
        assert!(libm::fabsf(basis.forward.z + 1.0) < 1e-6);
        // Orthonormality check.
        assert!(libm::fabsf(basis.right.dot(basis.up)) < 1e-6);
        assert!(libm::fabsf(basis.right.dot(basis.forward)) < 1e-6);
        assert!(libm::fabsf(basis.up.dot(basis.forward)) < 1e-6);

        // Rotate listener 90° to face +X (with +Y up => right is +Z).
        listener.set_orientation(Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0));
        let rot = listener.basis();
        assert!(libm::fabsf(rot.right.z - 1.0) < 1e-6);

        // Source directly to listener's right (+Z in world space) => azimuth +90°.
        let mut panner = PannerNode::new(48_000.0);
        panner.set_position(0.0, 0.0, 5.0);
        let angles = panner.compute_angles(&listener);
        assert!(
            libm::fabsf(angles.azimuth_deg - 90.0) < 1e-4,
            "expected +90 deg, got {}",
            angles.azimuth_deg
        );
        assert!(libm::fabsf(angles.elevation_deg) < 1e-4);
        assert!(libm::fabsf(angles.distance - 5.0) < 1e-5);

        // Source directly above listener => elevation +90°.
        panner.set_position(0.0, 3.0, 0.0);
        let above = panner.compute_angles(&listener);
        assert!(libm::fabsf(above.elevation_deg - 90.0) < 1e-4);
    }

    #[test]
    fn panner_3d_azimuth_equal_power_and_hrtf_itd_ild() {
        let listener = AudioListener::new();
        let mut panner = PannerNode::new(48_000.0);
        panner.ref_distance = 1.0;

        // 1) Equal-power panning: source hard right (+X) -> energy in right channel only.
        panner.panning_model = PanningModel::EqualPower;
        panner.set_position(1.0, 0.0, 0.0);
        let input = RenderQuantum::from_mono([1.0; RENDER_QUANTUM_FRAMES]);
        let mut out_right = RenderQuantum::silence();
        panner.process(&listener, &input, &mut out_right);
        let (rms_l, rms_r) = out_right.rms();
        assert!(rms_r > 0.99 && rms_l < 1e-4, "hard right: L={rms_l}, R={rms_r}");

        // Source hard left (-X) -> energy in left channel only.
        panner.set_position(-1.0, 0.0, 0.0);
        let mut out_left = RenderQuantum::silence();
        panner.process(&listener, &input, &mut out_left);
        let (rms_l2, rms_r2) = out_left.rms();
        assert!(rms_l2 > 0.99 && rms_r2 < 1e-4, "hard left: L={rms_l2}, R={rms_r2}");

        // Source directly in front (-Z) -> equal L and R (~0.7071).
        panner.set_position(0.0, 0.0, -1.0);
        let mut out_center = RenderQuantum::silence();
        panner.process(&listener, &input, &mut out_center);
        let (cl, cr) = out_center.rms();
        assert!(
            libm::fabsf(cl - cr) < 1e-5 && libm::fabsf(cl - 0.70710677) < 1e-4,
            "center: L={cl}, R={cr}"
        );

        // 2) HRTF ITD/ILD: source at +60° right -> left ear is delayed (ITD > 0) and quieter (ILD).
        panner.panning_model = PanningModel::Hrtf;
        panner.reset();
        panner.set_position(libm::sinf(60.0 * DEG_TO_RAD), 0.0, -libm::cosf(60.0 * DEG_TO_RAD));
        let (itd_l, itd_r) = panner.itd_delay_samples(60.0);
        assert!(
            itd_l > 15.0 && itd_r == 0.0,
            "expected contralateral left ITD > 15 samples at 48 kHz, got ({itd_l}, {itd_r})"
        );

        // Send an impulse at sample 0 and verify right ear arrives before left ear and louder.
        let mut impulse = [0.0f32; RENDER_QUANTUM_FRAMES];
        impulse[0] = 1.0;
        let q_imp = RenderQuantum::from_mono(impulse);
        let mut hrtf_out = RenderQuantum::silence();
        panner.process(&listener, &q_imp, &mut hrtf_out);

        let peak_idx_l = hrtf_out
            .left
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap();
        let peak_idx_r = hrtf_out
            .right
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap();
        assert!(
            peak_idx_l > peak_idx_r + 10,
            "HRTF ITD should delay contralateral left ear: peak_l={peak_idx_l}, peak_r={peak_idx_r}"
        );
        let (hrtf_rms_l, hrtf_rms_r) = hrtf_out.rms();
        assert!(
            hrtf_rms_r > hrtf_rms_l * 2.0,
            "HRTF ILD should attenuate contralateral left ear: L={hrtf_rms_l}, R={hrtf_rms_r}"
        );
    }

    #[test]
    fn panner_distance_models_and_directional_cone_falloff() {
        let mut panner = PannerNode::new(48_000.0);
        panner.ref_distance = 1.0;
        panner.max_distance = 11.0;
        panner.rolloff_factor = 1.0;

        // Linear: d=1 -> 1.0, d=6 -> 0.5, d=11 -> 0.0
        panner.distance_model = DistanceModel::Linear;
        assert!(libm::fabsf(panner.distance_gain(1.0) - 1.0) < 1e-6);
        assert!(libm::fabsf(panner.distance_gain(6.0) - 0.5) < 1e-6);
        assert!(libm::fabsf(panner.distance_gain(11.0) - 0.0) < 1e-6);

        // Inverse: d=1 -> 1.0, d=4 -> 1/(1 + 3) = 0.25
        panner.distance_model = DistanceModel::Inverse;
        assert!(libm::fabsf(panner.distance_gain(1.0) - 1.0) < 1e-6);
        assert!(libm::fabsf(panner.distance_gain(4.0) - 0.25) < 1e-6);

        // Exponential: rolloff=2, d=2 -> (2/1)^-2 = 0.25
        panner.distance_model = DistanceModel::Exponential;
        panner.rolloff_factor = 2.0;
        assert!(libm::fabsf(panner.distance_gain(2.0) - 0.25) < 1e-6);

        // Directional sound cone: source at (0,0,-2) pointing toward listener (+Z),
        // inner=60° (half=30°), outer=120° (half=60°), outer_gain=0.2.
        let mut listener = AudioListener::new();
        panner.set_position(0.0, 0.0, -2.0);
        panner.set_orientation(0.0, 0.0, 1.0);
        panner.set_cone(60.0, 120.0, 0.2);

        // Listener directly on cone axis (0° off-axis) -> gain 1.0.
        listener.set_position(0.0, 0.0, 0.0);
        assert!(libm::fabsf(panner.cone_gain(&listener) - 1.0) < 1e-5);

        // Listener 45° off-axis (midpoint between half_inner=30° and half_outer=60°) -> gain 0.6.
        listener.set_position(2.0, 0.0, 0.0);
        assert!(
            libm::fabsf(panner.cone_gain(&listener) - 0.6) < 1e-4,
            "45 deg cone gain expected 0.6, got {}",
            panner.cone_gain(&listener)
        );

        // Listener 90° off-axis (outside outer cone) -> outer_gain 0.2.
        listener.set_position(2.0, 0.0, -2.0);
        assert!(
            libm::fabsf(panner.cone_gain(&listener) - 0.2) < 1e-5,
            "90 deg cone gain expected 0.2, got {}",
            panner.cone_gain(&listener)
        );
    }
}
