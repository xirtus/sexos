// SPDX-License-Identifier: GPL-3.0-only
//! Polyamour `SXMG` v1 3D Motion-Graphics Importer & Z-Depth Overlay Compositor.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` implementation:
//! - **SXMG v1 Header & Slot Parser** ([`encode_sxmg_package`] / [`parse_sxmg_header`]):
//!   decodes Polyamour 3D motion-graphics package headers, camera depth planes, and
//!   live-editable text/color slot definitions with SHA-256 integrity verification.
//! - **Live 3D Lower-Third Overrides** ([`MotionOverlayClip`], [`TextSlotOverride`]):
//!   binds runtime text strings, colors, and scale overrides onto imported 3D lower-third
//!   templates and renders premultiplied-RGBA8 + Z-depth layers.
//! - **Premultiplied-Alpha + Z-Depth Compositor** ([`ZDepthCompositeOp`]):
//!   composites 3D motion-graphics layers onto RGBA video frames using Porter-Duff
//!   `Src Over Dst` for foreground pixels (`overlay_z <= bg_z`) and `Src Under Dst`
//!   for background pixels (`overlay_z > bg_z`), allowing 3D lower-thirds to wrap cleanly
//!   behind rotoscoped or depth-matted subjects.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::brand_style::RgbaColor;
use crate::smart_ingest::sha256;

/// 4-byte magic header for Polyamour 3D motion-graphics packages (`"SXMG"`).
pub const SXMG_MAGIC: [u8; 4] = *b"SXMG";
/// Current `SXMG` package format version.
pub const SXMG_VERSION: u16 = 1;

/// Package header flag: payload includes per-pixel normalized Z-depth buffer.
pub const SXMG_FLAG_HAS_Z_BUFFER: u16 = 1 << 0;
/// Package header flag: color frames are premultiplied alpha.
pub const SXMG_FLAG_PREMULTIPLIED_ALPHA: u16 = 1 << 1;
/// Package header flag: template conforms to the 3D lower-third layout preset.
pub const SXMG_FLAG_LOWER_THIRD_PRESET: u16 = 1 << 2;

/// Errors returned while parsing `SXMG` headers, binding overrides, or compositing overlays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MotionImportError {
    InvalidMagic,
    UnsupportedVersion(u16),
    TruncatedHeader,
    IntegrityCheckFailed,
    InvalidUtf8,
    InvalidDimensions { width: u32, height: u32 },
    InvalidFrameRate { fps_num: u32, fps_den: u32 },
    InvalidDepthPlanes,
    SlotNotFound(String),
    BufferSizeMismatch,
}

/// Parsed `SXMG` v1 header describing a Polyamour 3D motion-graphics asset.
#[derive(Clone, Debug, PartialEq)]
pub struct SxmgHeader {
    pub version: u16,
    pub flags: u16,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub frame_count: u32,
    /// Camera near clip plane in meters (`0.0 < near_plane < far_plane`).
    pub near_plane: f32,
    /// Camera far clip plane in meters.
    pub far_plane: f32,
    pub text_slot_count: u16,
    pub color_slot_count: u16,
    pub template_name: String,
}

impl SxmgHeader {
    #[inline]
    pub const fn has_z_buffer(&self) -> bool {
        (self.flags & SXMG_FLAG_HAS_Z_BUFFER) != 0
    }

    #[inline]
    pub const fn is_premultiplied_alpha(&self) -> bool {
        (self.flags & SXMG_FLAG_PREMULTIPLIED_ALPHA) != 0
    }
}

/// Editable text slot exposed by a Polyamour `SXMG` 3D template.
#[derive(Clone, Debug, PartialEq)]
pub struct SxmgTextSlot {
    pub slot_id: String,
    pub default_text: String,
    pub default_color: RgbaColor,
    pub anchor_x: u32,
    pub anchor_y: u32,
    pub box_width: u32,
    pub box_height: u32,
    /// Normalized depth in `[0.0, 1.0]` (`0.0` = closest to camera, `1.0` = farthest).
    pub z_depth: f32,
}

/// Editable color slot exposed by a Polyamour `SXMG` 3D template (e.g. accent bar, plate).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SxmgColorSlot {
    pub slot_id: String,
    pub default_color: RgbaColor,
}

/// Decoded `SXMG` v1 package header and live-editable slot tables.
#[derive(Clone, Debug, PartialEq)]
pub struct SxmgPackage {
    pub header: SxmgHeader,
    pub text_slots: Vec<SxmgTextSlot>,
    pub color_slots: Vec<SxmgColorSlot>,
}

impl SxmgPackage {
    /// Builds a ready-to-use 3D lower-third `SXMG` v1 template with `title` and `subtitle`
    /// text slots plus `plate_bg` and `accent_bar` color slots.
    pub fn lower_third_preset(
        template_name: &str,
        width: u32,
        height: u32,
        fps_num: u32,
        fps_den: u32,
        frame_count: u32,
    ) -> Self {
        let plate_w = (width * 2 / 3).max(32);
        let plate_h = (height / 3).max(16);
        let anchor_x = (width / 16).min(width.saturating_sub(plate_w));
        let anchor_y = (height * 3 / 5).min(height.saturating_sub(plate_h));

        let text_slots = vec![
            SxmgTextSlot {
                slot_id: "title".to_string(),
                default_text: "SPEAKER NAME".to_string(),
                default_color: RgbaColor::rgba(255, 255, 255, 255),
                anchor_x: anchor_x + 6,
                anchor_y: anchor_y + 3,
                box_width: plate_w.saturating_sub(10),
                box_height: (plate_h / 2).max(6),
                z_depth: 0.25,
            },
            SxmgTextSlot {
                slot_id: "subtitle".to_string(),
                default_text: "ROLE / TITLE".to_string(),
                default_color: RgbaColor::rgba(210, 225, 255, 235),
                anchor_x: anchor_x + 6,
                anchor_y: anchor_y + (plate_h / 2).max(6) + 2,
                box_width: plate_w.saturating_sub(10),
                box_height: (plate_h / 2).saturating_sub(3).max(5),
                z_depth: 0.30,
            },
        ];
        let color_slots = vec![
            SxmgColorSlot {
                slot_id: "plate_bg".to_string(),
                default_color: RgbaColor::rgba(20, 24, 36, 210),
            },
            SxmgColorSlot {
                slot_id: "accent_bar".to_string(),
                default_color: RgbaColor::rgba(255, 64, 128, 255),
            },
        ];

        Self {
            header: SxmgHeader {
                version: SXMG_VERSION,
                flags: SXMG_FLAG_HAS_Z_BUFFER
                    | SXMG_FLAG_PREMULTIPLIED_ALPHA
                    | SXMG_FLAG_LOWER_THIRD_PRESET,
                width: width.max(1),
                height: height.max(1),
                fps_num: fps_num.max(1),
                fps_den: fps_den.max(1),
                frame_count: frame_count.max(1),
                near_plane: 0.1,
                far_plane: 100.0,
                text_slot_count: text_slots.len() as u16,
                color_slot_count: color_slots.len() as u16,
                template_name: template_name.to_string(),
            },
            text_slots,
            color_slots,
        }
    }
}

/// Encodes a [`SxmgPackage`] into the binary `SXMG` v1 format with a trailing SHA-256 digest.
pub fn encode_sxmg_package(pkg: &SxmgPackage) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&SXMG_MAGIC);
    out.extend_from_slice(&pkg.header.version.to_le_bytes());
    out.extend_from_slice(&pkg.header.flags.to_le_bytes());
    out.extend_from_slice(&pkg.header.width.to_le_bytes());
    out.extend_from_slice(&pkg.header.height.to_le_bytes());
    out.extend_from_slice(&pkg.header.fps_num.to_le_bytes());
    out.extend_from_slice(&pkg.header.fps_den.to_le_bytes());
    out.extend_from_slice(&pkg.header.frame_count.to_le_bytes());
    out.extend_from_slice(&pkg.header.near_plane.to_bits().to_le_bytes());
    out.extend_from_slice(&pkg.header.far_plane.to_bits().to_le_bytes());
    out.extend_from_slice(&(pkg.text_slots.len() as u16).to_le_bytes());
    out.extend_from_slice(&(pkg.color_slots.len() as u16).to_le_bytes());
    write_str(&mut out, &pkg.header.template_name);

    for ts in &pkg.text_slots {
        write_str(&mut out, &ts.slot_id);
        write_str(&mut out, &ts.default_text);
        out.extend_from_slice(&[
            ts.default_color.r,
            ts.default_color.g,
            ts.default_color.b,
            ts.default_color.a,
        ]);
        out.extend_from_slice(&ts.anchor_x.to_le_bytes());
        out.extend_from_slice(&ts.anchor_y.to_le_bytes());
        out.extend_from_slice(&ts.box_width.to_le_bytes());
        out.extend_from_slice(&ts.box_height.to_le_bytes());
        out.extend_from_slice(&ts.z_depth.to_bits().to_le_bytes());
    }

    for cs in &pkg.color_slots {
        write_str(&mut out, &cs.slot_id);
        out.extend_from_slice(&[
            cs.default_color.r,
            cs.default_color.g,
            cs.default_color.b,
            cs.default_color.a,
        ]);
    }

    let digest = sha256(&out);
    out.extend_from_slice(&digest);
    out
}

/// Parses and integrity-checks a binary `SXMG` v1 package header and slot tables.
pub fn parse_sxmg_header(bytes: &[u8]) -> Result<SxmgPackage, MotionImportError> {
    if bytes.len() < 4 + 2 + 32 {
        return Err(MotionImportError::TruncatedHeader);
    }
    let payload_len = bytes.len() - 32;
    let expected = &bytes[payload_len..];
    let actual = sha256(&bytes[..payload_len]);
    if actual.as_slice() != expected {
        return Err(MotionImportError::IntegrityCheckFailed);
    }

    let mut rd = ByteReader::new(&bytes[..payload_len]);
    if rd.read_bytes::<4>()? != SXMG_MAGIC {
        return Err(MotionImportError::InvalidMagic);
    }
    let version = rd.read_u16()?;
    if version != SXMG_VERSION {
        return Err(MotionImportError::UnsupportedVersion(version));
    }
    let flags = rd.read_u16()?;
    let width = rd.read_u32()?;
    let height = rd.read_u32()?;
    if width == 0 || height == 0 {
        return Err(MotionImportError::InvalidDimensions { width, height });
    }
    let fps_num = rd.read_u32()?;
    let fps_den = rd.read_u32()?;
    if fps_num == 0 || fps_den == 0 {
        return Err(MotionImportError::InvalidFrameRate { fps_num, fps_den });
    }
    let frame_count = rd.read_u32()?;
    let near_plane = f32::from_bits(rd.read_u32()?);
    let far_plane = f32::from_bits(rd.read_u32()?);
    if !near_plane.is_finite()
        || !far_plane.is_finite()
        || near_plane <= 0.0
        || far_plane <= near_plane
    {
        return Err(MotionImportError::InvalidDepthPlanes);
    }
    let text_slot_count = rd.read_u16()?;
    let color_slot_count = rd.read_u16()?;
    let template_name = rd.read_str()?;

    let mut text_slots = Vec::with_capacity(text_slot_count as usize);
    for _ in 0..text_slot_count {
        let slot_id = rd.read_str()?;
        let default_text = rd.read_str()?;
        let c = rd.read_bytes::<4>()?;
        let anchor_x = rd.read_u32()?;
        let anchor_y = rd.read_u32()?;
        let box_width = rd.read_u32()?;
        let box_height = rd.read_u32()?;
        let z_depth = f32::from_bits(rd.read_u32()?).clamp(0.0, 1.0);
        text_slots.push(SxmgTextSlot {
            slot_id,
            default_text,
            default_color: RgbaColor::rgba(c[0], c[1], c[2], c[3]),
            anchor_x,
            anchor_y,
            box_width,
            box_height,
            z_depth,
        });
    }

    let mut color_slots = Vec::with_capacity(color_slot_count as usize);
    for _ in 0..color_slot_count {
        let slot_id = rd.read_str()?;
        let c = rd.read_bytes::<4>()?;
        color_slots.push(SxmgColorSlot {
            slot_id,
            default_color: RgbaColor::rgba(c[0], c[1], c[2], c[3]),
        });
    }

    Ok(SxmgPackage {
        header: SxmgHeader {
            version,
            flags,
            width,
            height,
            fps_num,
            fps_den,
            frame_count,
            near_plane,
            far_plane,
            text_slot_count,
            color_slot_count,
            template_name,
        },
        text_slots,
        color_slots,
    })
}

/// Live text/color/scale override bound to a named text slot in a [`MotionOverlayClip`].
#[derive(Clone, Debug, PartialEq)]
pub struct TextSlotOverride {
    pub slot_id: String,
    pub text: String,
    pub color: Option<RgbaColor>,
    /// Text scale multiplier (clamped to `[0.25, 4.0]`).
    pub scale: f32,
}

impl TextSlotOverride {
    /// Creates a text override with default `1.0` scale.
    pub fn new(slot_id: &str, text: &str, color: Option<RgbaColor>) -> Self {
        Self {
            slot_id: slot_id.to_string(),
            text: text.to_string(),
            color,
            scale: 1.0,
        }
    }
}

/// Live color override for a named template color slot (e.g. `"plate_bg"`, `"accent_bar"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorSlotOverride {
    pub slot_id: String,
    pub color: RgbaColor,
}

/// Effective text slot state after applying any active [`TextSlotOverride`].
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedTextSlot {
    pub slot_id: String,
    pub text: String,
    pub color: RgbaColor,
    pub scale: f32,
    pub anchor_x: u32,
    pub anchor_y: u32,
    pub box_width: u32,
    pub box_height: u32,
    pub z_depth: f32,
}

/// Imported Polyamour `SXMG` 3D motion-graphics clip placed on a Splicy timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionOverlayClip {
    pub clip_id: u64,
    pub package: SxmgPackage,
    pub timeline_start_frame: u64,
    pub duration_frames: u64,
    pub text_overrides: Vec<TextSlotOverride>,
    pub color_overrides: Vec<ColorSlotOverride>,
    pub opacity: f32,
    pub z_bias: f32,
}

impl MotionOverlayClip {
    /// Imports a binary `SXMG` v1 package and places it on the timeline at `timeline_start_frame`.
    pub fn import_from_sxmg(
        clip_id: u64,
        sxmg_bytes: &[u8],
        timeline_start_frame: u64,
    ) -> Result<Self, MotionImportError> {
        let package = parse_sxmg_header(sxmg_bytes)?;
        let duration_frames = (package.header.frame_count as u64).max(1);
        Ok(Self {
            clip_id,
            package,
            timeline_start_frame,
            duration_frames,
            text_overrides: Vec::new(),
            color_overrides: Vec::new(),
            opacity: 1.0,
            z_bias: 0.0,
        })
    }

    /// Binds or updates a live text/color override for a named text slot.
    pub fn set_text_override(
        &mut self,
        mut override_spec: TextSlotOverride,
    ) -> Result<(), MotionImportError> {
        if !self
            .package
            .text_slots
            .iter()
            .any(|s| s.slot_id == override_spec.slot_id)
        {
            return Err(MotionImportError::SlotNotFound(override_spec.slot_id));
        }
        override_spec.scale = override_spec.scale.clamp(0.25, 4.0);
        if let Some(existing) = self
            .text_overrides
            .iter_mut()
            .find(|o| o.slot_id == override_spec.slot_id)
        {
            *existing = override_spec;
        } else {
            self.text_overrides.push(override_spec);
        }
        Ok(())
    }

    /// Binds or updates a live color override for a named color slot.
    pub fn set_color_override(
        &mut self,
        slot_id: &str,
        color: RgbaColor,
    ) -> Result<(), MotionImportError> {
        if !self.package.color_slots.iter().any(|s| s.slot_id == slot_id) {
            return Err(MotionImportError::SlotNotFound(slot_id.to_string()));
        }
        if let Some(existing) = self
            .color_overrides
            .iter_mut()
            .find(|o| o.slot_id == slot_id)
        {
            existing.color = color;
        } else {
            self.color_overrides.push(ColorSlotOverride {
                slot_id: slot_id.to_string(),
                color,
            });
        }
        Ok(())
    }

    /// Returns all text slots with live overrides merged over package defaults.
    pub fn resolve_text_slots(&self) -> Vec<ResolvedTextSlot> {
        self.package
            .text_slots
            .iter()
            .map(|slot| {
                if let Some(ov) = self
                    .text_overrides
                    .iter()
                    .find(|o| o.slot_id == slot.slot_id)
                {
                    ResolvedTextSlot {
                        slot_id: slot.slot_id.clone(),
                        text: ov.text.clone(),
                        color: ov.color.unwrap_or(slot.default_color),
                        scale: ov.scale,
                        anchor_x: slot.anchor_x,
                        anchor_y: slot.anchor_y,
                        box_width: slot.box_width,
                        box_height: slot.box_height,
                        z_depth: (slot.z_depth + self.z_bias).clamp(0.0, 1.0),
                    }
                } else {
                    ResolvedTextSlot {
                        slot_id: slot.slot_id.clone(),
                        text: slot.default_text.clone(),
                        color: slot.default_color,
                        scale: 1.0,
                        anchor_x: slot.anchor_x,
                        anchor_y: slot.anchor_y,
                        box_width: slot.box_width,
                        box_height: slot.box_height,
                        z_depth: (slot.z_depth + self.z_bias).clamp(0.0, 1.0),
                    }
                }
            })
            .collect()
    }

    /// Resolves a named color slot with any live override applied.
    pub fn resolve_color(&self, slot_id: &str) -> Option<RgbaColor> {
        if let Some(ov) = self.color_overrides.iter().find(|o| o.slot_id == slot_id) {
            return Some(ov.color);
        }
        self.package
            .color_slots
            .iter()
            .find(|s| s.slot_id == slot_id)
            .map(|s| s.default_color)
    }

    /// Returns `true` when `timeline_frame` falls within `[timeline_start_frame, end)`.
    #[inline]
    pub const fn is_active_at(&self, timeline_frame: u64) -> bool {
        timeline_frame >= self.timeline_start_frame
            && timeline_frame < self.timeline_start_frame.saturating_add(self.duration_frames)
    }

    /// Maps `timeline_frame` to the clip-local frame index, or `None` if inactive.
    #[inline]
    pub fn local_frame(&self, timeline_frame: u64) -> Option<u32> {
        if !self.is_active_at(timeline_frame) {
            return None;
        }
        let local = timeline_frame - self.timeline_start_frame;
        Some((local as u32).min(self.package.header.frame_count.saturating_sub(1)))
    }

    /// Renders this lower-third clip (plate, accent bar, and live text slot glyphs) into a
    /// premultiplied-alpha [`MotionRenderLayer`] with per-pixel Z-depth.
    pub fn render_lower_third_layer(&self) -> Result<MotionRenderLayer, MotionImportError> {
        let w = self.package.header.width as usize;
        let h = self.package.header.height as usize;
        let pixel_count = w
            .checked_mul(h)
            .ok_or(MotionImportError::BufferSizeMismatch)?;
        let mut premul_rgba = vec![0u8; pixel_count * 4];
        let mut z_buffer = vec![1.0f32; pixel_count];

        let resolved_slots = self.resolve_text_slots();
        let plate_color = self
            .resolve_color("plate_bg")
            .unwrap_or(RgbaColor::rgba(20, 24, 36, 210));
        let accent_color = self
            .resolve_color("accent_bar")
            .unwrap_or(RgbaColor::rgba(255, 64, 128, 255));

        // Compute bounding plate around all text slots (if any).
        if let Some(first) = resolved_slots.first() {
            let mut min_x = first.anchor_x;
            let mut min_y = first.anchor_y;
            let mut max_x = first.anchor_x.saturating_add(first.box_width);
            let mut max_y = first.anchor_y.saturating_add(first.box_height);
            let mut plate_z = first.z_depth;
            for slot in &resolved_slots[1..] {
                min_x = min_x.min(slot.anchor_x);
                min_y = min_y.min(slot.anchor_y);
                max_x = max_x.max(slot.anchor_x.saturating_add(slot.box_width));
                max_y = max_y.max(slot.anchor_y.saturating_add(slot.box_height));
                plate_z = plate_z.max(slot.z_depth);
            }
            let plate_x0 = min_x.saturating_sub(4) as usize;
            let plate_y0 = min_y.saturating_sub(2) as usize;
            let plate_x1 = (max_x.saturating_add(4) as usize).min(w);
            let plate_y1 = (max_y.saturating_add(2) as usize).min(h);
            let plate_z = (plate_z + 0.05).clamp(0.0, 1.0);

            fill_premul_rect(
                &mut premul_rgba,
                &mut z_buffer,
                w,
                h,
                plate_x0,
                plate_y0,
                plate_x1,
                plate_y1,
                plate_color,
                plate_z,
            );
            // Left accent bar slightly closer to camera than the background plate.
            let bar_x1 = (plate_x0 + 3).min(plate_x1);
            fill_premul_rect(
                &mut premul_rgba,
                &mut z_buffer,
                w,
                h,
                plate_x0,
                plate_y0,
                bar_x1,
                plate_y1,
                accent_color,
                (plate_z - 0.02).clamp(0.0, 1.0),
            );
        }

        // Rasterize deterministic 3x5 glyph stamps for each live text slot.
        for slot in &resolved_slots {
            rasterize_slot_text(
                &mut premul_rgba,
                &mut z_buffer,
                w,
                h,
                slot,
            );
        }

        Ok(MotionRenderLayer {
            width: w,
            height: h,
            premul_rgba,
            z_buffer,
        })
    }
}

/// Target RGBA8 video frame with an optional per-pixel normalized Z-depth buffer.
#[derive(Clone, Debug, PartialEq)]
pub struct RgbaFrame {
    pub width: usize,
    pub height: usize,
    /// Interleaved premultiplied RGBA8 pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
    /// Optional per-pixel depth in `[0.0, 1.0]` (`0.0` = near/foreground, `1.0` = far/background).
    pub z_buffer: Option<Vec<f32>>,
}

impl RgbaFrame {
    /// Creates a solid RGBA8 frame (automatically premultiplied) with optional uniform depth.
    pub fn solid(width: usize, height: usize, color: RgbaColor, depth: Option<f32>) -> Self {
        let count = width.saturating_mul(height);
        let [pr, pg, pb, pa] = straight_to_premultiplied_pixel([color.r, color.g, color.b, color.a]);
        let mut rgba = Vec::with_capacity(count * 4);
        for _ in 0..count {
            rgba.extend_from_slice(&[pr, pg, pb, pa]);
        }
        let z_buffer = depth.map(|d| vec![d.clamp(0.0, 1.0); count]);
        Self {
            width,
            height,
            rgba,
            z_buffer,
        }
    }

    /// Reads the `[r, g, b, a]` pixel at `(x, y)`.
    #[inline]
    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y * self.width + x) * 4;
        Some([
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ])
    }
}

/// Rendered Polyamour 3D motion-graphics overlay layer (premultiplied RGBA8 + Z-buffer).
#[derive(Clone, Debug, PartialEq)]
pub struct MotionRenderLayer {
    pub width: usize,
    pub height: usize,
    /// Premultiplied RGBA8 pixels (`width * height * 4` bytes).
    pub premul_rgba: Vec<u8>,
    /// Per-pixel normalized depth in `[0.0, 1.0]` (`width * height` floats).
    pub z_buffer: Vec<f32>,
}

/// Depth testing policy for [`ZDepthCompositeOp`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZDepthMode {
    /// Overlay composites Over video where `overlay_z <= bg_z`, and Under video where `overlay_z > bg_z`.
    DepthTested,
    /// Always composites overlay Over video (foreground).
    ForceForeground,
    /// Always composites overlay Under video (background).
    ForceBackground,
    /// Smoothly blends between foreground Over and background Under across `bg_z ± feather`.
    SoftDepthRange { feather: f32 },
}

/// Premultiplied-alpha + Z-depth foreground/background compositing operation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZDepthCompositeOp {
    pub offset_x: i32,
    pub offset_y: i32,
    /// Uniform overlay opacity multiplier in `[0.0, 1.0]`.
    pub opacity: f32,
    /// Depth bias added to overlay Z values before comparing against video Z.
    pub z_bias: f32,
    pub mode: ZDepthMode,
    /// Fallback background Z depth when the target [`RgbaFrame`] has no Z-buffer.
    pub default_bg_z: f32,
    /// When `true` and the target frame has a Z-buffer, writes closer overlay Z values back.
    pub write_z_buffer: bool,
}

impl Default for ZDepthCompositeOp {
    fn default() -> Self {
        Self {
            offset_x: 0,
            offset_y: 0,
            opacity: 1.0,
            z_bias: 0.0,
            mode: ZDepthMode::DepthTested,
            default_bg_z: 0.5,
            write_z_buffer: true,
        }
    }
}

/// Telemetry returned by [`ZDepthCompositeOp::composite`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZDepthCompositeStats {
    pub pixels_tested: usize,
    pub foreground_pixels: usize,
    pub background_pixels: usize,
    pub transparent_skipped: usize,
}

impl ZDepthCompositeOp {
    /// Composites `overlay` onto `target` in-place using premultiplied-alpha Porter-Duff math
    /// and per-pixel Z-depth foreground/background ordering.
    pub fn composite(
        &self,
        target: &mut RgbaFrame,
        overlay: &MotionRenderLayer,
    ) -> Result<ZDepthCompositeStats, MotionImportError> {
        let target_px = target
            .width
            .checked_mul(target.height)
            .ok_or(MotionImportError::BufferSizeMismatch)?;
        let overlay_px = overlay
            .width
            .checked_mul(overlay.height)
            .ok_or(MotionImportError::BufferSizeMismatch)?;
        if target.rgba.len() != target_px * 4
            || overlay.premul_rgba.len() != overlay_px * 4
            || overlay.z_buffer.len() != overlay_px
        {
            return Err(MotionImportError::BufferSizeMismatch);
        }
        if let Some(ref zb) = target.z_buffer {
            if zb.len() != target_px {
                return Err(MotionImportError::BufferSizeMismatch);
            }
        }

        let opacity = self.opacity.clamp(0.0, 1.0);
        let mut stats = ZDepthCompositeStats::default();
        if opacity <= 0.0 || overlay.width == 0 || overlay.height == 0 {
            return Ok(stats);
        }

        for oy in 0..overlay.height {
            let ty = oy as i64 + self.offset_y as i64;
            if ty < 0 || ty >= target.height as i64 {
                continue;
            }
            let ty = ty as usize;
            for ox in 0..overlay.width {
                let tx = ox as i64 + self.offset_x as i64;
                if tx < 0 || tx >= target.width as i64 {
                    continue;
                }
                let tx = tx as usize;
                let o_idx = oy * overlay.width + ox;
                let o_off = o_idx * 4;

                let raw_a = overlay.premul_rgba[o_off + 3];
                if raw_a == 0 {
                    stats.transparent_skipped += 1;
                    continue;
                }

                let src_r = (overlay.premul_rgba[o_off] as f32 / 255.0) * opacity;
                let src_g = (overlay.premul_rgba[o_off + 1] as f32 / 255.0) * opacity;
                let src_b = (overlay.premul_rgba[o_off + 2] as f32 / 255.0) * opacity;
                let src_a = (raw_a as f32 / 255.0) * opacity;

                let t_idx = ty * target.width + tx;
                let t_off = t_idx * 4;
                let dst_r = target.rgba[t_off] as f32 / 255.0;
                let dst_g = target.rgba[t_off + 1] as f32 / 255.0;
                let dst_b = target.rgba[t_off + 2] as f32 / 255.0;
                let dst_a = target.rgba[t_off + 3] as f32 / 255.0;

                let overlay_z = (overlay.z_buffer[o_idx] + self.z_bias).clamp(0.0, 1.0);
                let bg_z = target
                    .z_buffer
                    .as_ref()
                    .map_or(self.default_bg_z, |zb| zb[t_idx]);

                stats.pixels_tested += 1;

                // Weight `fg_w == 1.0` => pure Porter-Duff Over (overlay in front).
                // Weight `fg_w == 0.0` => pure Porter-Duff Under (overlay behind).
                let fg_w = match self.mode {
                    ZDepthMode::DepthTested => {
                        if overlay_z <= bg_z {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    ZDepthMode::ForceForeground => 1.0,
                    ZDepthMode::ForceBackground => 0.0,
                    ZDepthMode::SoftDepthRange { feather } => {
                        let f = abs_f32(feather);
                        if f <= 1e-6 {
                            if overlay_z <= bg_z {
                                1.0
                            } else {
                                0.0
                            }
                        } else {
                            // Linear ramp from 1.0 at (bg_z - f) down to 0.0 at (bg_z + f).
                            let t = (overlay_z - (bg_z - f)) / (2.0 * f);
                            1.0 - t.clamp(0.0, 1.0)
                        }
                    }
                };

                if fg_w >= 0.5 {
                    stats.foreground_pixels += 1;
                } else {
                    stats.background_pixels += 1;
                }

                // Porter-Duff Src Over Dst (premultiplied):
                let inv_src_a = 1.0 - src_a;
                let over_r = src_r + dst_r * inv_src_a;
                let over_g = src_g + dst_g * inv_src_a;
                let over_b = src_b + dst_b * inv_src_a;
                let over_a = src_a + dst_a * inv_src_a;

                // Porter-Duff Src Under Dst (premultiplied == Dst Over Src):
                let inv_dst_a = 1.0 - dst_a;
                let under_r = dst_r + src_r * inv_dst_a;
                let under_g = dst_g + src_g * inv_dst_a;
                let under_b = dst_b + src_b * inv_dst_a;
                let under_a = dst_a + src_a * inv_dst_a;

                let out_r = under_r + (over_r - under_r) * fg_w;
                let out_g = under_g + (over_g - under_g) * fg_w;
                let out_b = under_b + (over_b - under_b) * fg_w;
                let out_a = under_a + (over_a - under_a) * fg_w;

                target.rgba[t_off] = float_to_u8(out_r);
                target.rgba[t_off + 1] = float_to_u8(out_g);
                target.rgba[t_off + 2] = float_to_u8(out_b);
                target.rgba[t_off + 3] = float_to_u8(out_a);

                if self.write_z_buffer && fg_w >= 0.5 && src_a > 0.0 {
                    if let Some(ref mut zb) = target.z_buffer {
                        if overlay_z < zb[t_idx] {
                            zb[t_idx] = overlay_z;
                        }
                    }
                }
            }
        }

        Ok(stats)
    }
}

/// Converts a straight-alpha RGBA8 pixel into premultiplied-alpha RGBA8.
#[inline]
pub fn straight_to_premultiplied_pixel(rgba: [u8; 4]) -> [u8; 4] {
    let a = rgba[3] as u32;
    let r = ((rgba[0] as u32 * a) + 127) / 255;
    let g = ((rgba[1] as u32 * a) + 127) / 255;
    let b = ((rgba[2] as u32 * a) + 127) / 255;
    [r as u8, g as u8, b as u8, rgba[3]]
}

/// Converts a premultiplied-alpha RGBA8 pixel back into straight-alpha RGBA8.
#[inline]
pub fn premultiplied_to_straight_pixel(premul: [u8; 4]) -> [u8; 4] {
    let a = premul[3] as u32;
    if a == 0 {
        return [0, 0, 0, 0];
    }
    let r = ((premul[0] as u32 * 255) / a).min(255) as u8;
    let g = ((premul[1] as u32 * 255) / a).min(255) as u8;
    let b = ((premul[2] as u32 * 255) / a).min(255) as u8;
    [r, g, b, premul[3]]
}

#[inline]
const fn abs_f32(v: f32) -> f32 {
    f32::from_bits(v.to_bits() & 0x7fff_ffff)
}

#[inline]
fn float_to_u8(v: f32) -> u8 {
    let clamped = (v.clamp(0.0, 1.0) * 255.0) + 0.5;
    (clamped as i32).clamp(0, 255) as u8
}

#[allow(clippy::too_many_arguments)]
fn fill_premul_rect(
    buf: &mut [u8],
    z_buf: &mut [f32],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    color: RgbaColor,
    z: f32,
) {
    let [pr, pg, pb, pa] = straight_to_premultiplied_pixel([color.r, color.g, color.b, color.a]);
    for y in y0..y1.min(h) {
        for x in x0..x1.min(w) {
            let idx = y * w + x;
            let off = idx * 4;
            buf[off] = pr;
            buf[off + 1] = pg;
            buf[off + 2] = pb;
            buf[off + 3] = pa;
            z_buf[idx] = z;
        }
    }
}

/// Deterministic 3x5 ASCII glyph stamp renderer for live text slots.
fn rasterize_slot_text(
    buf: &mut [u8],
    z_buf: &mut [f32],
    w: usize,
    h: usize,
    slot: &ResolvedTextSlot,
) {
    let [pr, pg, pb, pa] =
        straight_to_premultiplied_pixel([slot.color.r, slot.color.g, slot.color.b, slot.color.a]);
    let max_x = (slot.anchor_x.saturating_add(slot.box_width) as usize).min(w);
    let max_y = (slot.anchor_y.saturating_add(slot.box_height) as usize).min(h);
    let mut cursor_x = slot.anchor_x as usize;
    let base_y = slot.anchor_y as usize;

    for ch in slot.text.chars() {
        if cursor_x + 3 > max_x {
            break;
        }
        let bits = glyph_3x5_bits(ch);
        for row in 0..5usize {
            let py = base_y + row;
            if py >= max_y {
                break;
            }
            for col in 0..3usize {
                let bit_idx = row * 3 + col;
                if ((bits >> (14 - bit_idx)) & 1) != 0 {
                    let px = cursor_x + col;
                    if px < max_x {
                        let idx = py * w + px;
                        let off = idx * 4;
                        buf[off] = pr;
                        buf[off + 1] = pg;
                        buf[off + 2] = pb;
                        buf[off + 3] = pa;
                        z_buf[idx] = slot.z_depth;
                    }
                }
            }
        }
        cursor_x += 4;
    }
}

/// Compact 3x5 bitmap (15 bits, MSB-first) for uppercase ASCII & digits.
fn glyph_3x5_bits(ch: char) -> u16 {
    let c = ch.to_ascii_uppercase();
    match c {
        ' ' => 0b000_000_000_000_000,
        'A' => 0b010_101_111_101_101,
        'B' => 0b110_101_110_101_110,
        'C' => 0b011_100_100_100_011,
        'D' => 0b110_101_101_101_110,
        'E' => 0b111_100_110_100_111,
        'F' => 0b111_100_110_100_100,
        'G' => 0b011_100_101_101_011,
        'H' => 0b101_101_111_101_101,
        'I' => 0b111_010_010_010_111,
        'J' => 0b001_001_001_101_010,
        'K' => 0b101_101_110_101_101,
        'L' => 0b100_100_100_100_111,
        'M' => 0b101_111_111_101_101,
        'N' => 0b111_101_101_101_101,
        'O' | '0' => 0b111_101_101_101_111,
        'P' => 0b111_101_111_100_100,
        'Q' => 0b111_101_101_111_001,
        'R' => 0b110_101_110_101_101,
        'S' | '5' => 0b011_100_010_001_110,
        'T' => 0b111_010_010_010_010,
        'U' => 0b101_101_101_101_111,
        'V' => 0b101_101_101_101_010,
        'W' => 0b101_101_111_111_101,
        'X' => 0b101_101_010_101_101,
        'Y' => 0b101_101_010_010_010,
        'Z' => 0b111_001_010_100_111,
        '1' => 0b010_110_010_010_111,
        '2' => 0b110_001_010_100_111,
        '3' => 0b110_001_010_001_110,
        '4' => 0b101_101_111_001_001,
        '6' => 0b011_100_111_101_111,
        '7' => 0b111_001_010_010_010,
        '8' => 0b111_101_111_101_111,
        '9' => 0b111_101_111_001_110,
        _ => 0b111_101_101_101_111,
    }
}

// ---------------------------------------------------------------------------
// Internal binary codec helpers
// ---------------------------------------------------------------------------

fn write_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

struct ByteReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_bytes<const N: usize>(&mut self) -> Result<[u8; N], MotionImportError> {
        let end = self
            .pos
            .checked_add(N)
            .ok_or(MotionImportError::TruncatedHeader)?;
        if end > self.buf.len() {
            return Err(MotionImportError::TruncatedHeader);
        }
        let mut arr = [0u8; N];
        arr.copy_from_slice(&self.buf[self.pos..end]);
        self.pos = end;
        Ok(arr)
    }

    fn read_u16(&mut self) -> Result<u16, MotionImportError> {
        Ok(u16::from_le_bytes(self.read_bytes::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, MotionImportError> {
        Ok(u32::from_le_bytes(self.read_bytes::<4>()?))
    }

    fn read_str(&mut self) -> Result<String, MotionImportError> {
        let len = self.read_u32()? as usize;
        let end = self
            .pos
            .checked_add(len)
            .ok_or(MotionImportError::TruncatedHeader)?;
        if end > self.buf.len() {
            return Err(MotionImportError::TruncatedHeader);
        }
        let s = core::str::from_utf8(&self.buf[self.pos..end])
            .map_err(|_| MotionImportError::InvalidUtf8)?;
        self.pos = end;
        Ok(s.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sxmg_header_round_trips_and_binds_live_text_and_color_overrides() {
        let pkg = SxmgPackage::lower_third_preset("Polyamour Glass 3D", 64, 36, 30, 1, 90);
        let bytes = encode_sxmg_package(&pkg);
        assert_eq!(&bytes[0..4], b"SXMG");

        // Corrupted payload is caught by SHA-256 integrity check.
        let mut bad = bytes.clone();
        bad[10] ^= 0x55;
        assert_eq!(
            parse_sxmg_header(&bad),
            Err(MotionImportError::IntegrityCheckFailed)
        );

        let mut clip = MotionOverlayClip::import_from_sxmg(42, &bytes, 120).unwrap();
        assert_eq!(clip.package, pkg);
        assert!(clip.package.header.has_z_buffer());
        assert!(clip.package.header.is_premultiplied_alpha());
        assert!(!clip.is_active_at(119));
        assert_eq!(clip.local_frame(120), Some(0));
        assert_eq!(clip.local_frame(209), Some(89));
        assert_eq!(clip.local_frame(210), None);

        let default_layer = clip.render_lower_third_layer().unwrap();

        // Bind live text + color overrides for the 3D lower-third.
        clip.set_text_override(TextSlotOverride::new(
            "title",
            "ADA LOVELACE",
            Some(RgbaColor::rgba(255, 220, 40, 255)),
        ))
        .unwrap();
        clip.set_text_override(TextSlotOverride::new("subtitle", "CHIEF ARCHITECT", None))
            .unwrap();
        clip.set_color_override("accent_bar", RgbaColor::rgba(0, 220, 180, 255))
            .unwrap();
        assert_eq!(
            clip.set_text_override(TextSlotOverride::new("missing", "X", None)),
            Err(MotionImportError::SlotNotFound("missing".to_string()))
        );

        let resolved = clip.resolve_text_slots();
        assert_eq!(resolved[0].text, "ADA LOVELACE");
        assert_eq!(resolved[0].color, RgbaColor::rgba(255, 220, 40, 255));
        assert_eq!(resolved[1].text, "CHIEF ARCHITECT");
        assert_eq!(
            clip.resolve_color("accent_bar"),
            Some(RgbaColor::rgba(0, 220, 180, 255))
        );

        let overridden_layer = clip.render_lower_third_layer().unwrap();
        assert_ne!(default_layer.premul_rgba, overridden_layer.premul_rgba);
    }

    #[test]
    fn z_depth_premultiplied_alpha_compositing_handles_foreground_and_background() {
        // 4x1 video frame:
        //   x=0: opaque blue background at z=0.8 (far) -> overlay (z=0.3) is FOREGROUND (Over)
        //   x=1: opaque green foreground subject at z=0.2 (near) -> overlay (z=0.5) is BACKGROUND (occluded)
        //   x=2: 50%-alpha white foreground matte at z=0.2 (near) -> overlay (z=0.5) composites UNDER matte
        //   x=3: transparent overlay pixel -> skipped
        let mut frame = RgbaFrame {
            width: 4,
            height: 1,
            rgba: vec![
                0, 0, 200, 255, // x=0: opaque blue
                0, 200, 0, 255, // x=1: opaque green
                128, 128, 128, 128, // x=2: 50% premul white (straight 255 @ a=128)
                10, 20, 30, 255, // x=3: untouched
            ],
            z_buffer: Some(vec![0.8, 0.2, 0.2, 0.8]),
        };

        // Overlay: 50% premultiplied red (128, 0, 0, 128) on x=0..3, transparent on x=3.
        let overlay = MotionRenderLayer {
            width: 4,
            height: 1,
            premul_rgba: vec![
                128, 0, 0, 128, // x=0: z=0.3 <= 0.8 -> Over blue
                128, 0, 0, 128, // x=1: z=0.5 > 0.2  -> Under opaque green (occluded)
                255, 0, 0, 255, // x=2: z=0.5 > 0.2  -> Under 50% white matte (shows through!)
                0, 0, 0, 0, // x=3: transparent
            ],
            z_buffer: vec![0.3, 0.5, 0.5, 0.1],
        };

        let op = ZDepthCompositeOp::default();
        let stats = op.composite(&mut frame, &overlay).unwrap();
        assert_eq!(stats.pixels_tested, 3);
        assert_eq!(stats.foreground_pixels, 1);
        assert_eq!(stats.background_pixels, 2);
        assert_eq!(stats.transparent_skipped, 1);

        // x=0: Over -> r = 128 + 0 = 128, b = 0 + 200*(1 - 128/255) ~= 100, a = 255
        let p0 = frame.pixel(0, 0).unwrap();
        assert_eq!(p0[0], 128);
        assert_eq!(p0[1], 0);
        assert!((p0[2] as i32 - 100).abs() <= 1, "expected b~100, got {}", p0[2]);
        assert_eq!(p0[3], 255);
        // Z-buffer updated to closer overlay depth (0.3)
        assert!((frame.z_buffer.as_ref().unwrap()[0] - 0.3).abs() < 1e-6);

        // x=1: Under opaque green -> completely occluded, green preserved, z stays 0.2
        assert_eq!(frame.pixel(1, 0).unwrap(), [0, 200, 0, 255]);
        assert!((frame.z_buffer.as_ref().unwrap()[1] - 0.2).abs() < 1e-6);

        // x=2: Opaque red Under 50% premul white:
        //   out_r = 128 + 255*(1 - 128/255) = 255
        //   out_g = 128 + 0 = 128
        //   out_b = 128 + 0 = 128
        //   out_a = 128 + 255*(1 - 128/255) = 255
        let p2 = frame.pixel(2, 0).unwrap();
        assert_eq!(p2, [255, 128, 128, 255]);

        // x=3: Transparent overlay pixel left target untouched.
        assert_eq!(frame.pixel(3, 0).unwrap(), [10, 20, 30, 255]);
    }

    #[test]
    fn soft_depth_range_and_premul_helpers_behave_smoothly() {
        let straight = [200u8, 100, 50, 128];
        let premul = straight_to_premultiplied_pixel(straight);
        assert_eq!(premul, [100, 50, 25, 128]);
        let back = premultiplied_to_straight_pixel(premul);
        assert!((back[0] as i32 - 200).abs() <= 2);
        assert_eq!(premultiplied_to_straight_pixel([0, 0, 0, 0]), [0, 0, 0, 0]);

        // At exact boundary overlay_z == bg_z with SoftDepthRange, fg_w == 0.5 (halfway blend).
        let mut frame = RgbaFrame::solid(1, 1, RgbaColor::rgba(0, 0, 200, 255), Some(0.5));
        let overlay = MotionRenderLayer {
            width: 1,
            height: 1,
            premul_rgba: vec![200, 0, 0, 255],
            z_buffer: vec![0.5],
        };
        let op = ZDepthCompositeOp {
            mode: ZDepthMode::SoftDepthRange { feather: 0.1 },
            ..ZDepthCompositeOp::default()
        };
        op.composite(&mut frame, &overlay).unwrap();
        let px = frame.pixel(0, 0).unwrap();
        assert!((px[0] as i32 - 100).abs() <= 1);
        assert!((px[2] as i32 - 100).abs() <= 1);
        assert_eq!(px[3], 255);
    }
}
