// SPDX-License-Identifier: GPL-3.0-only
//! `SXMG` v1 Motion-Graphics Bundle exporter and parser for Polyamour ↔ Splicy.
//!
//! Encodes 3D animated lower-thirds, camera frustum & 6-DoF keyframe tracks,
//! frame rate, resolution, premultiplied alpha metadata, and parameterized
//! text/accent slots into a compact little-endian binary bundle (`SXMG` v1)
//! so Splicy can drop Polyamour 3D graphics directly onto a timeline and
//! customize text/colors live without re-rendering from scratch.

use std::fmt;

/// 4-byte file/stream magic for SexOS Motion-Graphics Bundles.
pub const SXMG_MAGIC: [u8; 4] = *b"SXMG";

/// Wire-format version 1.
pub const SXMG_VERSION_V1: u16 = 1;

const FLAG_PREMULTIPLIED_ALPHA: u16 = 1 << 0;

/// Errors returned by [`MotionGraphicsBundle`] serialization and parsing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SxmgError {
    /// Header magic bytes did not equal `b"SXMG"`.
    InvalidMagic([u8; 4]),
    /// Wire-format version is unsupported by this parser.
    UnsupportedVersion(u16),
    /// Input buffer ended before a required field could be read.
    UnexpectedEof { needed: usize, remaining: usize },
    /// A length-prefixed string contained invalid UTF-8.
    InvalidUtf8,
    /// An encoded enum discriminant was out of range.
    InvalidEnumTag { kind: &'static str, tag: u8 },
    /// Structural validation failed (e.g., zero resolution or frame rate).
    InvalidBundle(&'static str),
    /// Payload FNV-1a checksum did not match the trailing 32-bit digest.
    ChecksumMismatch { expected: u32, actual: u32 },
    /// Unexpected extra bytes remained after the trailing checksum.
    TrailingBytes(usize),
}

impl fmt::Display for SxmgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic(m) => write!(f, "invalid SXMG magic: {:?}", m),
            Self::UnsupportedVersion(v) => write!(f, "unsupported SXMG version: {}", v),
            Self::UnexpectedEof { needed, remaining } => write!(
                f,
                "truncated SXMG buffer: needed {} bytes, only {} remaining",
                needed, remaining
            ),
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 string in SXMG bundle"),
            Self::InvalidEnumTag { kind, tag } => {
                write!(f, "invalid {} tag in SXMG bundle: {}", kind, tag)
            }
            Self::InvalidBundle(msg) => write!(f, "invalid SXMG bundle: {}", msg),
            Self::ChecksumMismatch { expected, actual } => write!(
                f,
                "SXMG checksum mismatch: expected 0x{:08x}, got 0x{:08x}",
                expected, actual
            ),
            Self::TrailingBytes(n) => write!(f, "unexpected {} trailing bytes in SXMG bundle", n),
        }
    }
}

impl std::error::Error for SxmgError {}

/// Compositor blend-mode hint for Splicy timeline layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LayerBlendHint {
    Normal = 0,
    Add = 1,
    Screen = 2,
    Multiply = 3,
    Overlay = 4,
    PremultipliedOver = 5,
}

impl LayerBlendHint {
    pub fn to_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(tag: u8) -> Result<Self, SxmgError> {
        match tag {
            0 => Ok(Self::Normal),
            1 => Ok(Self::Add),
            2 => Ok(Self::Screen),
            3 => Ok(Self::Multiply),
            4 => Ok(Self::Overlay),
            5 => Ok(Self::PremultipliedOver),
            _ => Err(SxmgError::InvalidEnumTag {
                kind: "LayerBlendHint",
                tag,
            }),
        }
    }
}

/// Interpolation curve between adjacent camera keyframes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CameraInterp {
    /// Hold the left keyframe until the next keyframe.
    Step = 0,
    /// Linearly interpolate position/frustum and SLERP orientation.
    Linear = 1,
    /// Hermite smoothstep easing (`3t^2 - 2t^3`) with SLERP orientation.
    Smoothstep = 2,
}

impl CameraInterp {
    pub fn to_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(tag: u8) -> Result<Self, SxmgError> {
        match tag {
            0 => Ok(Self::Step),
            1 => Ok(Self::Linear),
            2 => Ok(Self::Smoothstep),
            _ => Err(SxmgError::InvalidEnumTag {
                kind: "CameraInterp",
                tag,
            }),
        }
    }
}

/// Single 6-DoF + frustum camera keyframe.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraKeyframe {
    /// Frame timestamp (in timeline frames).
    pub frame: f32,
    /// World-space camera position `[x, y, z]`.
    pub position: [f32; 3],
    /// World-space orientation unit quaternion `[x, y, z, w]`.
    pub rotation_quat: [f32; 4],
    /// Vertical field of view in degrees.
    pub fov_y_deg: f32,
    /// Near clipping plane distance (positive).
    pub near_clip: f32,
    /// Far clipping plane distance (`> near_clip`).
    pub far_clip: f32,
    /// Interpolation mode toward the following keyframe.
    pub interp: CameraInterp,
}

impl CameraKeyframe {
    /// Construct a camera keyframe with normalized orientation quaternion.
    pub fn new(
        frame: f32,
        position: [f32; 3],
        rotation_quat: [f32; 4],
        fov_y_deg: f32,
        near_clip: f32,
        far_clip: f32,
        interp: CameraInterp,
    ) -> Self {
        Self {
            frame,
            position,
            rotation_quat: normalize_quat(rotation_quat),
            fov_y_deg,
            near_clip,
            far_clip,
            interp,
        }
    }
}

/// Evaluated 6-DoF + frustum camera state at an arbitrary timeline frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraSample {
    pub position: [f32; 3],
    pub rotation_quat: [f32; 4],
    pub fov_y_deg: f32,
    pub near_clip: f32,
    pub far_clip: f32,
}

impl CameraSample {
    /// Half-width and half-height of the perspective frustum at the near plane.
    pub fn near_plane_half_extents(&self, aspect_ratio: f32) -> (f32, f32) {
        let half_fov_rad = (self.fov_y_deg * 0.5).to_radians();
        let half_h = self.near_clip * half_fov_rad.tan();
        let half_w = half_h * aspect_ratio.max(1e-6);
        (half_w, half_h)
    }
}

/// Time-ordered 6-DoF camera and frustum keyframe track.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraKeyframeTrack {
    pub keyframes: Vec<CameraKeyframe>,
}

impl CameraKeyframeTrack {
    pub fn new() -> Self {
        Self {
            keyframes: Vec::new(),
        }
    }

    /// Insert a keyframe, maintaining ascending `frame` order.
    pub fn push_keyframe(&mut self, kf: CameraKeyframe) {
        let pos = self
            .keyframes
            .partition_point(|existing| existing.frame <= kf.frame);
        self.keyframes.insert(pos, kf);
    }

    /// Duration in frames spanned by the track (`0.0` if fewer than 2 keyframes).
    pub fn duration_frames(&self) -> f32 {
        match (self.keyframes.first(), self.keyframes.last()) {
            (Some(a), Some(b)) => (b.frame - a.frame).max(0.0),
            _ => 0.0,
        }
    }

    /// Evaluate the camera pose and frustum at `frame`.
    ///
    /// Clamps to the first/last keyframe outside the track span. Uses SLERP
    /// with shortest-arc hemisphere alignment for orientation.
    pub fn evaluate(&self, frame: f32) -> Option<CameraSample> {
        let first = self.keyframes.first()?;
        if self.keyframes.len() == 1 || frame <= first.frame {
            return Some(CameraSample {
                position: first.position,
                rotation_quat: normalize_quat(first.rotation_quat),
                fov_y_deg: first.fov_y_deg,
                near_clip: first.near_clip,
                far_clip: first.far_clip,
            });
        }
        let last = self.keyframes.last()?;
        if frame >= last.frame {
            return Some(CameraSample {
                position: last.position,
                rotation_quat: normalize_quat(last.rotation_quat),
                fov_y_deg: last.fov_y_deg,
                near_clip: last.near_clip,
                far_clip: last.far_clip,
            });
        }

        // Find index `i` such that keyframes[i].frame <= frame < keyframes[i + 1].frame.
        let right_idx = self.keyframes.partition_point(|kf| kf.frame <= frame);
        let left = &self.keyframes[right_idx - 1];
        let right = &self.keyframes[right_idx];

        let dt = right.frame - left.frame;
        let raw_t = if dt.abs() <= 1e-6 {
            0.0
        } else {
            ((frame - left.frame) / dt).clamp(0.0, 1.0)
        };

        let t = match left.interp {
            CameraInterp::Step => 0.0,
            CameraInterp::Linear => raw_t,
            CameraInterp::Smoothstep => raw_t * raw_t * (3.0 - 2.0 * raw_t),
        };

        Some(CameraSample {
            position: [
                lerp(left.position[0], right.position[0], t),
                lerp(left.position[1], right.position[1], t),
                lerp(left.position[2], right.position[2], t),
            ],
            rotation_quat: slerp_quat(left.rotation_quat, right.rotation_quat, t),
            fov_y_deg: lerp(left.fov_y_deg, right.fov_y_deg, t),
            near_clip: lerp(left.near_clip, right.near_clip, t),
            far_clip: lerp(left.far_clip, right.far_clip, t),
        })
    }
}

/// Parameterized text slot exposed to Splicy for live timeline editing.
#[derive(Clone, Debug, PartialEq)]
pub struct TextSlot {
    /// Stable slot identifier (e.g., `"headline"`, `"subtitle"`).
    pub slot_id: String,
    /// Default UTF-8 copy rendered if Splicy has no override.
    pub default_text: String,
    /// Font family hint (e.g., `"Inter Bold"`).
    pub font_family: String,
    /// Nominal font size in pixels at bundle resolution.
    pub font_size_px: f32,
    /// Linear RGBA text color.
    pub color_rgba: [f32; 4],
    /// Maximum recommended character count (`0` = unbounded).
    pub max_chars: u16,
}

/// Parameterized material/accent color slot exposed to Splicy.
#[derive(Clone, Debug, PartialEq)]
pub struct AccentSlot {
    /// Stable slot identifier (e.g., `"accent_bar"`, `"plate_bg"`).
    pub slot_id: String,
    /// Linear RGBA base color.
    pub color_rgba: [f32; 4],
    /// PBR metallic factor `[0.0, 1.0]`.
    pub metallic: f32,
    /// PBR roughness factor `[0.0, 1.0]`.
    pub roughness: f32,
}

/// Reusable 3D animated lower-third template packaged inside an `SXMG` bundle.
#[derive(Clone, Debug, PartialEq)]
pub struct LowerThirdTemplate {
    pub template_id: String,
    pub display_name: String,
    /// Intro animation length in frames.
    pub in_frames: u32,
    /// Default hold duration in frames (stretchable in Splicy).
    pub hold_frames: u32,
    /// Outro animation length in frames.
    pub out_frames: u32,
    /// Normalized title-safe margin `[x, y]` in `[0.0, 0.5]`.
    pub safe_margin_norm: [f32; 2],
    /// Normalized screen anchor `[x, y]` in `[0.0, 1.0]`.
    pub anchor_norm: [f32; 2],
    /// Recommended compositor blend mode.
    pub blend_hint: LayerBlendHint,
    /// Editable text slots (headline, subhead, chyron, etc.).
    pub text_slots: Vec<TextSlot>,
    /// Editable color/material accent slots.
    pub accent_slots: Vec<AccentSlot>,
}

impl LowerThirdTemplate {
    /// Total default duration of the template in frames.
    pub fn total_frames(&self) -> u32 {
        self.in_frames
            .saturating_add(self.hold_frames)
            .saturating_add(self.out_frames)
    }

    /// Override a text slot's copy in-place, respecting `max_chars` when non-zero.
    /// Returns `true` if a matching `slot_id` was found and updated.
    pub fn apply_text_override(&mut self, slot_id: &str, new_text: &str) -> bool {
        if let Some(slot) = self.text_slots.iter_mut().find(|s| s.slot_id == slot_id) {
            if slot.max_chars > 0 {
                slot.default_text = new_text.chars().take(slot.max_chars as usize).collect();
            } else {
                slot.default_text = new_text.to_string();
            }
            true
        } else {
            false
        }
    }

    /// Override an accent slot's RGBA color in-place.
    /// Returns `true` if a matching `slot_id` was found and updated.
    pub fn apply_accent_override(&mut self, slot_id: &str, color_rgba: [f32; 4]) -> bool {
        if let Some(slot) = self.accent_slots.iter_mut().find(|s| s.slot_id == slot_id) {
            slot.color_rgba = color_rgba;
            true
        } else {
            false
        }
    }
}

/// Top-level `SXMG` v1 Motion-Graphics Bundle exported by Polyamour for Splicy.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionGraphicsBundle {
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// Rational frame-rate numerator (e.g., `60` or `30000`).
    pub fps_num: u32,
    /// Rational frame-rate denominator (e.g., `1` or `1001`).
    pub fps_den: u32,
    pub frame_count: u32,
    /// Whether rendered beauty pixels use premultiplied alpha.
    pub premultiplied_alpha: bool,
    pub default_blend: LayerBlendHint,
    pub camera_track: CameraKeyframeTrack,
    pub lower_thirds: Vec<LowerThirdTemplate>,
}

impl MotionGraphicsBundle {
    /// Floating-point frame rate in frames per second.
    pub fn fps(&self) -> f64 {
        self.fps_num as f64 / self.fps_den.max(1) as f64
    }

    /// Pixel aspect ratio `width / height`.
    pub fn aspect_ratio(&self) -> f32 {
        self.width as f32 / self.height.max(1) as f32
    }

    /// Validate structural invariants before serialization.
    pub fn validate(&self) -> Result<(), SxmgError> {
        if self.width == 0 || self.height == 0 {
            return Err(SxmgError::InvalidBundle("resolution must be non-zero"));
        }
        if self.fps_num == 0 || self.fps_den == 0 {
            return Err(SxmgError::InvalidBundle(
                "frame rate numerator and denominator must be non-zero",
            ));
        }
        if self.name.len() > u16::MAX as usize {
            return Err(SxmgError::InvalidBundle("bundle name exceeds 65535 bytes"));
        }
        for kf in &self.camera_track.keyframes {
            if kf.near_clip <= 0.0 || kf.far_clip <= kf.near_clip {
                return Err(SxmgError::InvalidBundle(
                    "camera clip planes must satisfy 0 < near_clip < far_clip",
                ));
            }
            if kf.fov_y_deg <= 0.0 || kf.fov_y_deg >= 180.0 {
                return Err(SxmgError::InvalidBundle(
                    "camera fov_y_deg must be in (0, 180)",
                ));
            }
        }
        Ok(())
    }

    /// Serialize this bundle into the `SXMG` v1 little-endian binary format.
    pub fn to_bytes(&self) -> Result<Vec<u8>, SxmgError> {
        self.validate()?;

        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(&SXMG_MAGIC);
        write_u16(&mut out, SXMG_VERSION_V1);

        let flags: u16 = if self.premultiplied_alpha {
            FLAG_PREMULTIPLIED_ALPHA
        } else {
            0
        };
        write_u16(&mut out, flags);
        write_u32(&mut out, self.width);
        write_u32(&mut out, self.height);
        write_u32(&mut out, self.fps_num);
        write_u32(&mut out, self.fps_den);
        write_u32(&mut out, self.frame_count);
        out.push(self.default_blend.to_u8());
        out.extend_from_slice(&[0u8; 3]); // reserved header alignment
        write_str(&mut out, &self.name)?;

        // Camera keyframe track
        write_u32(&mut out, self.camera_track.keyframes.len() as u32);
        for kf in &self.camera_track.keyframes {
            write_f32(&mut out, kf.frame);
            write_f32_arr(&mut out, &kf.position);
            write_f32_arr(&mut out, &kf.rotation_quat);
            write_f32(&mut out, kf.fov_y_deg);
            write_f32(&mut out, kf.near_clip);
            write_f32(&mut out, kf.far_clip);
            out.push(kf.interp.to_u8());
        }

        // Lower-third templates
        write_u32(&mut out, self.lower_thirds.len() as u32);
        for tpl in &self.lower_thirds {
            write_str(&mut out, &tpl.template_id)?;
            write_str(&mut out, &tpl.display_name)?;
            write_u32(&mut out, tpl.in_frames);
            write_u32(&mut out, tpl.hold_frames);
            write_u32(&mut out, tpl.out_frames);
            write_f32_arr(&mut out, &tpl.safe_margin_norm);
            write_f32_arr(&mut out, &tpl.anchor_norm);
            out.push(tpl.blend_hint.to_u8());

            if tpl.text_slots.len() > u16::MAX as usize {
                return Err(SxmgError::InvalidBundle("too many text slots"));
            }
            write_u16(&mut out, tpl.text_slots.len() as u16);
            for ts in &tpl.text_slots {
                write_str(&mut out, &ts.slot_id)?;
                write_str(&mut out, &ts.default_text)?;
                write_str(&mut out, &ts.font_family)?;
                write_f32(&mut out, ts.font_size_px);
                write_f32_arr(&mut out, &ts.color_rgba);
                write_u16(&mut out, ts.max_chars);
            }

            if tpl.accent_slots.len() > u16::MAX as usize {
                return Err(SxmgError::InvalidBundle("too many accent slots"));
            }
            write_u16(&mut out, tpl.accent_slots.len() as u16);
            for ac in &tpl.accent_slots {
                write_str(&mut out, &ac.slot_id)?;
                write_f32_arr(&mut out, &ac.color_rgba);
                write_f32(&mut out, ac.metallic);
                write_f32(&mut out, ac.roughness);
            }
        }

        // Trailing FNV-1a 32-bit checksum of everything preceding it.
        let checksum = fnv1a_32(&out);
        write_u32(&mut out, checksum);
        Ok(out)
    }

    /// Parse an `SXMG` v1 binary buffer into a [`MotionGraphicsBundle`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SxmgError> {
        let mut r = Reader::new(bytes);

        let magic = r.read_fixed::<4>()?;
        if magic != SXMG_MAGIC {
            return Err(SxmgError::InvalidMagic(magic));
        }

        let version = r.read_u16()?;
        if version != SXMG_VERSION_V1 {
            return Err(SxmgError::UnsupportedVersion(version));
        }

        let flags = r.read_u16()?;
        let premultiplied_alpha = (flags & FLAG_PREMULTIPLIED_ALPHA) != 0;
        let width = r.read_u32()?;
        let height = r.read_u32()?;
        let fps_num = r.read_u32()?;
        let fps_den = r.read_u32()?;
        let frame_count = r.read_u32()?;
        let default_blend = LayerBlendHint::from_u8(r.read_u8()?)?;
        let _reserved = r.read_fixed::<3>()?;
        let name = r.read_str()?;

        // Camera keyframe track
        let kf_count = r.read_u32()? as usize;
        // Guard against absurd allocations on malformed counts (each keyframe is 45 bytes).
        if kf_count.saturating_mul(45) > r.remaining() {
            return Err(SxmgError::UnexpectedEof {
                needed: kf_count.saturating_mul(45),
                remaining: r.remaining(),
            });
        }
        let mut keyframes = Vec::with_capacity(kf_count);
        for _ in 0..kf_count {
            let frame = r.read_f32()?;
            let position = [r.read_f32()?, r.read_f32()?, r.read_f32()?];
            let rotation_quat = [r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?];
            let fov_y_deg = r.read_f32()?;
            let near_clip = r.read_f32()?;
            let far_clip = r.read_f32()?;
            let interp = CameraInterp::from_u8(r.read_u8()?)?;
            keyframes.push(CameraKeyframe {
                frame,
                position,
                rotation_quat,
                fov_y_deg,
                near_clip,
                far_clip,
                interp,
            });
        }

        // Lower-third templates
        let tpl_count = r.read_u32()? as usize;
        // Minimum template footprint is 37 bytes.
        if tpl_count.saturating_mul(37) > r.remaining() {
            return Err(SxmgError::UnexpectedEof {
                needed: tpl_count.saturating_mul(37),
                remaining: r.remaining(),
            });
        }
        let mut lower_thirds = Vec::with_capacity(tpl_count);
        for _ in 0..tpl_count {
            let template_id = r.read_str()?;
            let display_name = r.read_str()?;
            let in_frames = r.read_u32()?;
            let hold_frames = r.read_u32()?;
            let out_frames = r.read_u32()?;
            let safe_margin_norm = [r.read_f32()?, r.read_f32()?];
            let anchor_norm = [r.read_f32()?, r.read_f32()?];
            let blend_hint = LayerBlendHint::from_u8(r.read_u8()?)?;

            let text_count = r.read_u16()? as usize;
            if text_count.saturating_mul(28) > r.remaining() {
                return Err(SxmgError::UnexpectedEof {
                    needed: text_count.saturating_mul(28),
                    remaining: r.remaining(),
                });
            }
            let mut text_slots = Vec::with_capacity(text_count);
            for _ in 0..text_count {
                let slot_id = r.read_str()?;
                let default_text = r.read_str()?;
                let font_family = r.read_str()?;
                let font_size_px = r.read_f32()?;
                let color_rgba = [r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?];
                let max_chars = r.read_u16()?;
                text_slots.push(TextSlot {
                    slot_id,
                    default_text,
                    font_family,
                    font_size_px,
                    color_rgba,
                    max_chars,
                });
            }

            let accent_count = r.read_u16()? as usize;
            if accent_count.saturating_mul(26) > r.remaining() {
                return Err(SxmgError::UnexpectedEof {
                    needed: accent_count.saturating_mul(26),
                    remaining: r.remaining(),
                });
            }
            let mut accent_slots = Vec::with_capacity(accent_count);
            for _ in 0..accent_count {
                let slot_id = r.read_str()?;
                let color_rgba = [r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?];
                let metallic = r.read_f32()?;
                let roughness = r.read_f32()?;
                accent_slots.push(AccentSlot {
                    slot_id,
                    color_rgba,
                    metallic,
                    roughness,
                });
            }

            lower_thirds.push(LowerThirdTemplate {
                template_id,
                display_name,
                in_frames,
                hold_frames,
                out_frames,
                safe_margin_norm,
                anchor_norm,
                blend_hint,
                text_slots,
                accent_slots,
            });
        }

        let payload_end = r.pos;
        let expected_checksum = r.read_u32()?;
        if r.remaining() != 0 {
            return Err(SxmgError::TrailingBytes(r.remaining()));
        }
        let actual_checksum = fnv1a_32(&bytes[..payload_end]);
        if expected_checksum != actual_checksum {
            return Err(SxmgError::ChecksumMismatch {
                expected: expected_checksum,
                actual: actual_checksum,
            });
        }

        let bundle = Self {
            name,
            width,
            height,
            fps_num,
            fps_den,
            frame_count,
            premultiplied_alpha,
            default_blend,
            camera_track: CameraKeyframeTrack { keyframes },
            lower_thirds,
        };
        bundle.validate()?;
        Ok(bundle)
    }
}

// ---------------------------------------------------------------------------
// Math & encoding helpers
// ---------------------------------------------------------------------------

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if len_sq <= 1e-12 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let inv = len_sq.sqrt().recip();
    [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
}

/// Shortest-arc spherical linear interpolation (SLERP) between two quaternions.
fn slerp_quat(q0: [f32; 4], q1: [f32; 4], t: f32) -> [f32; 4] {
    let a = normalize_quat(q0);
    let mut b = normalize_quat(q1);
    let mut dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];

    if dot < 0.0 {
        dot = -dot;
        b = [-b[0], -b[1], -b[2], -b[3]];
    }

    if dot > 0.9995 {
        return normalize_quat([
            lerp(a[0], b[0], t),
            lerp(a[1], b[1], t),
            lerp(a[2], b[2], t),
            lerp(a[3], b[3], t),
        ]);
    }

    let theta = dot.clamp(-1.0, 1.0).acos();
    let sin_theta = theta.sin();
    let w0 = ((1.0 - t) * theta).sin() / sin_theta;
    let w1 = (t * theta).sin() / sin_theta;

    normalize_quat([
        a[0] * w0 + b[0] * w1,
        a[1] * w0 + b[1] * w1,
        a[2] * w0 + b[2] * w1,
        a[3] * w0 + b[3] * w1,
    ])
}

fn fnv1a_32(data: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in data {
        hash ^= b as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn write_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_f32_arr(out: &mut Vec<u8>, vals: &[f32]) {
    for &v in vals {
        write_f32(out, v);
    }
}

fn write_str(out: &mut Vec<u8>, s: &str) -> Result<(), SxmgError> {
    if s.len() > u16::MAX as usize {
        return Err(SxmgError::InvalidBundle("string exceeds 65535 bytes"));
    }
    write_u16(out, s.len() as u16);
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_slice(&mut self, n: usize) -> Result<&'a [u8], SxmgError> {
        let rem = self.remaining();
        if rem < n {
            return Err(SxmgError::UnexpectedEof {
                needed: n,
                remaining: rem,
            });
        }
        let slice = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn read_fixed<const N: usize>(&mut self) -> Result<[u8; N], SxmgError> {
        let s = self.read_slice(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(s);
        Ok(arr)
    }

    fn read_u8(&mut self) -> Result<u8, SxmgError> {
        Ok(self.read_fixed::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, SxmgError> {
        Ok(u16::from_le_bytes(self.read_fixed::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, SxmgError> {
        Ok(u32::from_le_bytes(self.read_fixed::<4>()?))
    }

    fn read_f32(&mut self) -> Result<f32, SxmgError> {
        Ok(f32::from_le_bytes(self.read_fixed::<4>()?))
    }

    fn read_str(&mut self) -> Result<String, SxmgError> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_slice(len)?;
        std::str::from_utf8(bytes)
            .map(|s| s.to_string())
            .map_err(|_| SxmgError::InvalidUtf8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bundle() -> MotionGraphicsBundle {
        let mut cam = CameraKeyframeTrack::new();
        cam.push_keyframe(CameraKeyframe::new(
            0.0,
            [0.0, 1.5, 5.0],
            [0.0, 0.0, 0.0, 1.0],
            45.0,
            0.1,
            500.0,
            CameraInterp::Linear,
        ));
        // Rotate 90 deg around Y: quat = [0, sin(45°), 0, cos(45°)]
        let s = std::f32::consts::FRAC_1_SQRT_2;
        cam.push_keyframe(CameraKeyframe::new(
            60.0,
            [3.0, 2.0, 2.0],
            [0.0, s, 0.0, s],
            35.0,
            0.2,
            1000.0,
            CameraInterp::Smoothstep,
        ));
        cam.push_keyframe(CameraKeyframe::new(
            120.0,
            [6.0, 2.5, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            50.0,
            0.2,
            1000.0,
            CameraInterp::Step,
        ));

        let lt = LowerThirdTemplate {
            template_id: "lt_broadcast_01".to_string(),
            display_name: "Broadcast News Chyron".to_string(),
            in_frames: 18,
            hold_frames: 120,
            out_frames: 15,
            safe_margin_norm: [0.05, 0.05],
            anchor_norm: [0.08, 0.85],
            blend_hint: LayerBlendHint::PremultipliedOver,
            text_slots: vec![
                TextSlot {
                    slot_id: "headline".to_string(),
                    default_text: "BREAKING NEWS".to_string(),
                    font_family: "Inter Bold".to_string(),
                    font_size_px: 48.0,
                    color_rgba: [1.0, 1.0, 1.0, 1.0],
                    max_chars: 40,
                },
                TextSlot {
                    slot_id: "subhead".to_string(),
                    default_text: "Live from SexOS Studio".to_string(),
                    font_family: "Inter Regular".to_string(),
                    font_size_px: 28.0,
                    color_rgba: [0.85, 0.9, 1.0, 0.95],
                    max_chars: 64,
                },
            ],
            accent_slots: vec![AccentSlot {
                slot_id: "accent_bar".to_string(),
                color_rgba: [0.95, 0.2, 0.35, 1.0],
                metallic: 0.2,
                roughness: 0.35,
            }],
        };

        MotionGraphicsBundle {
            name: "NewsPackage_LowerThird".to_string(),
            width: 1920,
            height: 1080,
            fps_num: 60,
            fps_den: 1,
            frame_count: 153,
            premultiplied_alpha: true,
            default_blend: LayerBlendHint::PremultipliedOver,
            camera_track: cam,
            lower_thirds: vec![lt],
        }
    }

    #[test]
    fn sxmg_v1_binary_round_trip() {
        let bundle = sample_bundle();
        let bytes = bundle.to_bytes().expect("encode SXMG v1");
        assert_eq!(&bytes[0..4], &SXMG_MAGIC);

        let decoded = MotionGraphicsBundle::from_bytes(&bytes).expect("decode SXMG v1");
        assert_eq!(decoded, bundle);
        assert!((decoded.fps() - 60.0).abs() < 1e-9);
        assert!((decoded.aspect_ratio() - (16.0 / 9.0)).abs() < 1e-5);
        assert_eq!(decoded.lower_thirds[0].total_frames(), 153);
    }

    #[test]
    fn camera_track_interpolation_linear_slerp_smoothstep_and_clamp() {
        let bundle = sample_bundle();
        let track = &bundle.camera_track;

        assert!((track.duration_frames() - 120.0).abs() < 1e-6);

        // Before start clamps to first keyframe
        let pre = track.evaluate(-10.0).unwrap();
        assert_eq!(pre.position, [0.0, 1.5, 5.0]);
        assert!((pre.fov_y_deg - 45.0).abs() < 1e-5);

        // Midpoint of [0, 60] (Linear): position = [1.5, 1.75, 3.5], fov = 40.0, rot = 45° around Y
        let mid = track.evaluate(30.0).unwrap();
        assert!((mid.position[0] - 1.5).abs() < 1e-5);
        assert!((mid.position[1] - 1.75).abs() < 1e-5);
        assert!((mid.position[2] - 3.5).abs() < 1e-5);
        assert!((mid.fov_y_deg - 40.0).abs() < 1e-5);
        let half_angle = (22.5f32).to_radians();
        assert!((mid.rotation_quat[1] - half_angle.sin()).abs() < 1e-4);
        assert!((mid.rotation_quat[3] - half_angle.cos()).abs() < 1e-4);

        // Quarter-point of [60, 120] (Smoothstep): t_raw = 0.25 -> t = 0.25^2 * (3 - 0.5) = 0.15625
        let qtr = track.evaluate(75.0).unwrap();
        let expected_x = 3.0 + (6.0 - 3.0) * 0.15625;
        assert!((qtr.position[0] - expected_x).abs() < 1e-5);

        // After end clamps to last keyframe
        let post = track.evaluate(999.0).unwrap();
        assert_eq!(post.position, [6.0, 2.5, 0.0]);
        assert!((post.fov_y_deg - 50.0).abs() < 1e-5);

        // Frustum half-extents sanity check
        let (hw, hh) = pre.near_plane_half_extents(16.0 / 9.0);
        assert!(hw > hh && hh > 0.0);
    }

    #[test]
    fn camera_track_step_interp_and_shortest_arc_slerp() {
        let mut track = CameraKeyframeTrack::new();
        track.push_keyframe(CameraKeyframe::new(
            10.0,
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
            50.0,
            0.1,
            100.0,
            CameraInterp::Step,
        ));
        // Opposite-hemisphere representation of identity quaternion [-0, -0, -0, -1]
        track.push_keyframe(CameraKeyframe::new(
            20.0,
            [5.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, -1.0],
            60.0,
            0.1,
            100.0,
            CameraInterp::Linear,
        ));
        track.push_keyframe(CameraKeyframe::new(
            30.0,
            [9.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
            60.0,
            0.1,
            100.0,
            CameraInterp::Linear,
        ));

        // Step holds keyframe 0 until frame 20
        let s1 = track.evaluate(19.9).unwrap();
        assert_eq!(s1.position, [1.0, 0.0, 0.0]);
        assert!((s1.fov_y_deg - 50.0).abs() < 1e-5);

        // Shortest-arc SLERP between -q and +q stays at identity (|w| == 1)
        let s2 = track.evaluate(25.0).unwrap();
        assert!((s2.rotation_quat[3].abs() - 1.0).abs() < 1e-5);
    }

    #[test]
    fn live_text_and_accent_slot_overrides() {
        let mut bundle = sample_bundle();
        let lt = &mut bundle.lower_thirds[0];
        assert!(lt.apply_text_override("headline", "A".repeat(100).as_str()));
        assert_eq!(lt.text_slots[0].default_text.len(), 40); // clamped to max_chars
        assert!(!lt.apply_text_override("nonexistent", "hello"));

        assert!(lt.apply_accent_override("accent_bar", [0.1, 0.8, 0.4, 1.0]));
        assert_eq!(lt.accent_slots[0].color_rgba, [0.1, 0.8, 0.4, 1.0]);
        assert!(!lt.apply_accent_override("missing", [0.0; 4]));
    }

    #[test]
    fn rejects_truncated_buffers_at_every_prefix() {
        let bytes = sample_bundle().to_bytes().unwrap();
        for cut in 0..bytes.len() {
            let err = MotionGraphicsBundle::from_bytes(&bytes[..cut])
                .expect_err("truncated SXMG buffer must fail");
            assert!(
                matches!(err, SxmgError::UnexpectedEof { .. }),
                "expected UnexpectedEof at cut={}, got {:?}",
                cut,
                err
            );
        }
    }

    #[test]
    fn rejects_bad_magic_version_checksum_and_trailing_bytes() {
        let mut bytes = sample_bundle().to_bytes().unwrap();

        // Bad magic
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert!(matches!(
            MotionGraphicsBundle::from_bytes(&bad_magic),
            Err(SxmgError::InvalidMagic(_))
        ));

        // Bad version
        let mut bad_ver = bytes.clone();
        bad_ver[4] = 99;
        assert!(matches!(
            MotionGraphicsBundle::from_bytes(&bad_ver),
            Err(SxmgError::UnsupportedVersion(99))
        ));

        // Corrupted checksum -> checksum mismatch
        let mut bad_crc = bytes.clone();
        let last = bad_crc.len() - 1;
        bad_crc[last] ^= 0xFF;
        assert!(matches!(
            MotionGraphicsBundle::from_bytes(&bad_crc),
            Err(SxmgError::ChecksumMismatch { .. })
        ));

        // Trailing bytes
        bytes.push(0x42);
        assert!(matches!(
            MotionGraphicsBundle::from_bytes(&bytes),
            Err(SxmgError::TrailingBytes(1))
        ));
    }
}
