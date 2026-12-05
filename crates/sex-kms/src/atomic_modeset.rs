// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Atomic KMS Modeset Transaction Planner.
//!
//! Validates CRTC-to-connector routing, plane bounds/format/Z-order
//! constraints, per-CRTC and aggregate pixel-clock bandwidth caps, gamma LUT
//! geometry, and VRR compatibility atomically before touching hardware.
//! Supports `test_only` dry-run validation and instant state rollback if a
//! hardware apply hook fails mid-commit.

use alloc::vec::Vec;

use crate::edid_parser::VrrCapabilities;
use crate::mode::Mode;
use crate::model::{Format, PlaneKind, Rect};

/// 1D per-channel hardware gamma lookup table (16-bit precision per entry).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GammaLut {
    pub red: Vec<u16>,
    pub green: Vec<u16>,
    pub blue: Vec<u16>,
}

impl GammaLut {
    /// Creates a linear identity gamma LUT of `size` entries across `[0..=u16::MAX]`.
    pub fn identity(size: usize) -> Self {
        let mut channel = Vec::with_capacity(size);
        if size == 1 {
            channel.push(u16::MAX);
        } else if size > 1 {
            let denom = (size - 1) as u32;
            for i in 0..size {
                let val = ((i as u32 * u16::MAX as u32) + denom / 2) / denom;
                channel.push(val as u16);
            }
        }
        Self {
            red: channel.clone(),
            green: channel.clone(),
            blue: channel,
        }
    }

    /// Number of entries per channel (returns `0` if channel lengths mismatch).
    pub fn len(&self) -> usize {
        if self.red.len() == self.green.len() && self.green.len() == self.blue.len() {
            self.red.len()
        } else {
            0
        }
    }

    /// Returns `true` if the LUT is empty or has mismatched channel lengths.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Proposed or committed state of a single CRTC (scanout pipeline).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrtcState {
    pub id: u32,
    pub active: bool,
    pub mode: Option<Mode>,
    pub vrr_enabled: bool,
    pub gamma_lut: Option<GammaLut>,
    /// Per-CRTC maximum pixel clock in kHz (`0` = unlimited).
    pub max_pixel_clock_khz: u32,
}

impl CrtcState {
    /// Creates an inactive CRTC with the given ID and optional pixel-clock cap.
    pub fn inactive(id: u32, max_pixel_clock_khz: u32) -> Self {
        Self {
            id,
            active: false,
            mode: None,
            vrr_enabled: false,
            gamma_lut: None,
            max_pixel_clock_khz,
        }
    }
}

/// Proposed or committed state of a hardware display plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaneState {
    pub id: u32,
    pub kind: PlaneKind,
    pub crtc_id: Option<u32>,
    pub fb_id: Option<u32>,
    pub format: Format,
    pub fb_width: u32,
    pub fb_height: u32,
    pub src: Rect,
    pub dst: Rect,
    pub zpos: u16,
}

impl PlaneState {
    /// Creates a disabled plane with the given ID and kind.
    pub const fn disabled(id: u32, kind: PlaneKind) -> Self {
        Self {
            id,
            kind,
            crtc_id: None,
            fb_id: None,
            format: Format::Xrgb8888,
            fb_width: 0,
            fb_height: 0,
            src: Rect::new(0, 0, 0, 0),
            dst: Rect::new(0, 0, 0, 0),
            zpos: 0,
        }
    }

    /// Returns `true` if this plane is attached to a CRTC and scanning out a framebuffer.
    pub const fn is_enabled(&self) -> bool {
        self.crtc_id.is_some() && self.fb_id.is_some()
    }
}

/// Connector routing and display capabilities for atomic validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectorBinding {
    pub connector_id: u32,
    pub crtc_id: Option<u32>,
    pub connected: bool,
    /// Bitmask of CRTC IDs that can drive this connector (`1 << crtc_id`).
    pub possible_crtcs: u32,
    /// Maximum link pixel clock in kHz (`0` = unlimited).
    pub max_pixel_clock_khz: u32,
    /// Advertised VRR/FreeSync range, if any.
    pub vrr: Option<VrrCapabilities>,
    /// Supported display modes (ignored when `any_mode` is `true`).
    pub supported_modes: Vec<Mode>,
    /// Virtual/synthetic outputs that accept any valid timing.
    pub any_mode: bool,
}

impl ConnectorBinding {
    /// Returns `true` if this connector accepts `mode`.
    pub fn accepts_mode(&self, mode: &Mode) -> bool {
        mode.valid()
            && (self.any_mode || self.supported_modes.iter().any(|m| m.same_timing(mode)))
    }
}

/// Static hardware capabilities for a single display plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaneCaps {
    pub id: u32,
    pub kind: PlaneKind,
    pub possible_crtcs: u32,
    pub supported_formats: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub supports_scaling: bool,
    pub zpos_min: u16,
    pub zpos_max: u16,
}

/// Static display controller capabilities enforced by [`ModesetPlanner`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct HardwareCaps {
    /// Number of CRTCs (`0..crtc_count`).
    pub crtc_count: u32,
    /// Aggregate pixel clock bandwidth limit across all active CRTCs in kHz (`0` = unlimited).
    pub max_total_pixel_clock_khz: u32,
    /// Required gamma LUT entry count (`0` = any non-empty equal-length LUT).
    pub gamma_lut_size: usize,
    /// Per-plane hardware constraints.
    pub planes: Vec<PlaneCaps>,
}

/// An atomic KMS modeset transaction request.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct AtomicCommit {
    pub crtcs: Vec<CrtcState>,
    pub planes: Vec<PlaneState>,
    pub connectors: Vec<ConnectorBinding>,
    /// Permits changes to CRTC active state, timing modes, VRR, or connector routing.
    pub allow_modeset: bool,
    /// Dry-run only: validates all constraints without mutating committed state or hardware.
    pub test_only: bool,
}

impl AtomicCommit {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_allow_modeset(mut self, allow: bool) -> Self {
        self.allow_modeset = allow;
        self
    }

    pub fn with_test_only(mut self, test_only: bool) -> Self {
        self.test_only = test_only;
        self
    }

    pub fn add_crtc(mut self, crtc: CrtcState) -> Self {
        self.crtcs.push(crtc);
        self
    }

    pub fn add_plane(mut self, plane: PlaneState) -> Self {
        self.planes.push(plane);
        self
    }

    pub fn add_connector(mut self, connector: ConnectorBinding) -> Self {
        self.connectors.push(connector);
        self
    }
}

/// Errors produced when validating or applying an [`AtomicCommit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModesetError {
    UnknownCrtc(u32),
    UnknownPlane(u32),
    DuplicateCrtc(u32),
    DuplicatePlane(u32),
    DuplicateConnector(u32),
    CrtcConnectorIncompatible { connector_id: u32, crtc_id: u32 },
    ConnectorDisconnected(u32),
    CrtcWithoutConnector(u32),
    CrtcWithoutMode(u32),
    InvalidMode { crtc_id: u32 },
    ModeNotSupported { connector_id: u32, crtc_id: u32 },
    PixelClockExceeded { crtc_id: u32, required_khz: u32, max_khz: u32 },
    AggregateBandwidthExceeded { required_khz: u32, max_khz: u32 },
    VrrUnsupported { crtc_id: u32, connector_id: u32 },
    VrrRateOutOfRange { crtc_id: u32, mode_hz: u16, min_hz: u16, max_hz: u16 },
    InvalidGammaLut { crtc_id: u32 },
    MissingPrimaryPlane(u32),
    MultiplePrimaryPlanes { crtc_id: u32 },
    PlaneOnInactiveCrtc { plane_id: u32, crtc_id: u32 },
    PlaneCrtcIncompatible { plane_id: u32, crtc_id: u32 },
    PlaneFormatUnsupported { plane_id: u32, format: Format },
    PlaneSourceOutOfBounds { plane_id: u32 },
    PlaneDestOutOfBounds { plane_id: u32, crtc_id: u32 },
    PlaneScalingUnsupported { plane_id: u32 },
    PlaneZposOutOfRange { plane_id: u32, zpos: u16, min: u16, max: u16 },
    PlaneZOrderConflict { crtc_id: u32, zpos: u16, plane_a: u32, plane_b: u32 },
    PlanePrimaryNotLowestZ { crtc_id: u32, primary_plane_id: u32, other_plane_id: u32 },
    ModesetNotAllowed,
    HardwareApplyFailed,
}

/// Snapshot of a validated atomic configuration ready to commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationPlan {
    pub crtcs: Vec<CrtcState>,
    pub planes: Vec<PlaneState>,
    pub connectors: Vec<ConnectorBinding>,
    /// Bitmask of CRTCs requiring a full modeset.
    pub modeset_crtcs: u32,
    /// Sum of pixel clocks (kHz) across all active CRTCs.
    pub total_pixel_clock_khz: u32,
}

/// Outcome returned by [`ModesetPlanner::commit`] and [`ModesetPlanner::commit_with_apply`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    /// `test_only` dry-run succeeded without modifying state.
    DryRun(ValidationPlan),
    /// State was atomically committed at the returned generation.
    Committed { generation: u64, plan: ValidationPlan },
}

/// Stateful atomic KMS modeset transaction planner with dry-run & rollback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModesetPlanner {
    caps: HardwareCaps,
    crtcs: Vec<CrtcState>,
    planes: Vec<PlaneState>,
    connectors: Vec<ConnectorBinding>,
    generation: u64,
}

impl ModesetPlanner {
    /// Initializes a planner from static hardware caps and initial connector bindings.
    pub fn new(caps: HardwareCaps, connectors: Vec<ConnectorBinding>) -> Self {
        let mut crtcs = Vec::with_capacity(caps.crtc_count as usize);
        for id in 0..caps.crtc_count {
            crtcs.push(CrtcState::inactive(id, 0));
        }
        let planes = caps
            .planes
            .iter()
            .map(|p| PlaneState::disabled(p.id, p.kind))
            .collect();
        Self {
            caps,
            crtcs,
            planes,
            connectors,
            generation: 0,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn crtcs(&self) -> &[CrtcState] {
        &self.crtcs
    }

    pub fn planes(&self) -> &[PlaneState] {
        &self.planes
    }

    pub fn connectors(&self) -> &[ConnectorBinding] {
        &self.connectors
    }

    /// Validates an [`AtomicCommit`] against hardware caps and current state
    /// without mutating `self`.
    pub fn validate(&self, commit: &AtomicCommit) -> Result<ValidationPlan, ModesetError> {
        let mut next_crtcs = self.crtcs.clone();
        let mut next_planes = self.planes.clone();
        let mut next_connectors = self.connectors.clone();

        // 1. Apply proposed CRTC updates (detect duplicates and unknown IDs).
        let mut seen_crtcs: Vec<u32> = Vec::new();
        for c in &commit.crtcs {
            if c.id >= self.caps.crtc_count {
                return Err(ModesetError::UnknownCrtc(c.id));
            }
            if seen_crtcs.contains(&c.id) {
                return Err(ModesetError::DuplicateCrtc(c.id));
            }
            seen_crtcs.push(c.id);
            next_crtcs[c.id as usize] = c.clone();
        }

        // 2. Apply proposed connector updates.
        let mut seen_conns: Vec<u32> = Vec::new();
        for conn in &commit.connectors {
            if seen_conns.contains(&conn.connector_id) {
                return Err(ModesetError::DuplicateConnector(conn.connector_id));
            }
            seen_conns.push(conn.connector_id);
            if let Some(existing) = next_connectors
                .iter_mut()
                .find(|c| c.connector_id == conn.connector_id)
            {
                *existing = conn.clone();
            } else {
                next_connectors.push(conn.clone());
            }
        }

        // 3. Apply proposed plane updates.
        let mut seen_planes: Vec<u32> = Vec::new();
        for p in &commit.planes {
            if seen_planes.contains(&p.id) {
                return Err(ModesetError::DuplicatePlane(p.id));
            }
            seen_planes.push(p.id);
            let Some(slot) = next_planes.iter_mut().find(|ep| ep.id == p.id) else {
                return Err(ModesetError::UnknownPlane(p.id));
            };
            *slot = *p;
        }

        // 4. Determine which CRTCs require a modeset.
        let mut modeset_crtcs = 0u32;
        for c_id in 0..self.caps.crtc_count {
            let old = &self.crtcs[c_id as usize];
            let new = &next_crtcs[c_id as usize];
            let routing_changed =
                crtc_connector_ids(&self.connectors, c_id) != crtc_connector_ids(&next_connectors, c_id);
            let mode_changed = new.active && old.mode != new.mode;
            let vrr_changed = old.vrr_enabled != new.vrr_enabled;
            if old.active != new.active || mode_changed || vrr_changed || routing_changed {
                modeset_crtcs |= 1u32 << c_id;
            }
        }
        if modeset_crtcs != 0 && !commit.allow_modeset {
            return Err(ModesetError::ModesetNotAllowed);
        }

        // 5. Validate connector bindings and CRTC routing.
        for conn in &next_connectors {
            if let Some(c_id) = conn.crtc_id {
                if c_id >= self.caps.crtc_count {
                    return Err(ModesetError::UnknownCrtc(c_id));
                }
                if (conn.possible_crtcs & (1u32 << c_id)) == 0 {
                    return Err(ModesetError::CrtcConnectorIncompatible {
                        connector_id: conn.connector_id,
                        crtc_id: c_id,
                    });
                }
                if next_crtcs[c_id as usize].active && !conn.connected {
                    return Err(ModesetError::ConnectorDisconnected(conn.connector_id));
                }
            }
        }

        // 6. Validate each CRTC's mode, gamma LUT, pixel clock, and VRR compatibility.
        let mut total_pixel_clock_khz = 0u32;
        for crtc in &next_crtcs {
            if let Some(ref lut) = crtc.gamma_lut {
                let len = lut.len();
                if len == 0
                    || (self.caps.gamma_lut_size > 0 && len != self.caps.gamma_lut_size)
                {
                    return Err(ModesetError::InvalidGammaLut { crtc_id: crtc.id });
                }
            }

            if !crtc.active {
                continue;
            }

            let Some(mode) = crtc.mode else {
                return Err(ModesetError::CrtcWithoutMode(crtc.id));
            };
            if !mode.valid() {
                return Err(ModesetError::InvalidMode { crtc_id: crtc.id });
            }

            if crtc.max_pixel_clock_khz > 0 && mode.clock_khz > crtc.max_pixel_clock_khz {
                return Err(ModesetError::PixelClockExceeded {
                    crtc_id: crtc.id,
                    required_khz: mode.clock_khz,
                    max_khz: crtc.max_pixel_clock_khz,
                });
            }

            let mut bound_count = 0usize;
            for conn in next_connectors.iter().filter(|c| c.crtc_id == Some(crtc.id)) {
                bound_count += 1;
                if !conn.accepts_mode(&mode) {
                    return Err(ModesetError::ModeNotSupported {
                        connector_id: conn.connector_id,
                        crtc_id: crtc.id,
                    });
                }
                if conn.max_pixel_clock_khz > 0 && mode.clock_khz > conn.max_pixel_clock_khz {
                    return Err(ModesetError::PixelClockExceeded {
                        crtc_id: crtc.id,
                        required_khz: mode.clock_khz,
                        max_khz: conn.max_pixel_clock_khz,
                    });
                }
                if crtc.vrr_enabled {
                    let Some(vrr) = conn.vrr else {
                        return Err(ModesetError::VrrUnsupported {
                            crtc_id: crtc.id,
                            connector_id: conn.connector_id,
                        });
                    };
                    let hz = mode.refresh_hz() as u16;
                    if !vrr.contains(hz) {
                        return Err(ModesetError::VrrRateOutOfRange {
                            crtc_id: crtc.id,
                            mode_hz: hz,
                            min_hz: vrr.min_hz,
                            max_hz: vrr.max_hz,
                        });
                    }
                }
            }

            if bound_count == 0 {
                return Err(ModesetError::CrtcWithoutConnector(crtc.id));
            }

            total_pixel_clock_khz = total_pixel_clock_khz.saturating_add(mode.clock_khz);
        }

        if self.caps.max_total_pixel_clock_khz > 0
            && total_pixel_clock_khz > self.caps.max_total_pixel_clock_khz
        {
            return Err(ModesetError::AggregateBandwidthExceeded {
                required_khz: total_pixel_clock_khz,
                max_khz: self.caps.max_total_pixel_clock_khz,
            });
        }

        // 7. Validate all enabled planes: CRTC compatibility, format, bounds, scaling, Z-order.
        for plane in &next_planes {
            if !plane.is_enabled() {
                continue;
            }
            let c_id = plane.crtc_id.unwrap();
            if c_id >= self.caps.crtc_count {
                return Err(ModesetError::UnknownCrtc(c_id));
            }
            let crtc = &next_crtcs[c_id as usize];
            if !crtc.active {
                return Err(ModesetError::PlaneOnInactiveCrtc {
                    plane_id: plane.id,
                    crtc_id: c_id,
                });
            }
            let mode = crtc.mode.unwrap();

            let caps = self
                .caps
                .planes
                .iter()
                .find(|pc| pc.id == plane.id)
                .ok_or(ModesetError::UnknownPlane(plane.id))?;

            if (caps.possible_crtcs & (1u32 << c_id)) == 0 {
                return Err(ModesetError::PlaneCrtcIncompatible {
                    plane_id: plane.id,
                    crtc_id: c_id,
                });
            }
            if (caps.supported_formats & plane.format.bit()) == 0 {
                return Err(ModesetError::PlaneFormatUnsupported {
                    plane_id: plane.id,
                    format: plane.format,
                });
            }

            let fb_rect = Rect::new(0, 0, plane.fb_width, plane.fb_height);
            if plane.src.w == 0 || plane.src.h == 0 || !fb_rect.contains(&plane.src) {
                return Err(ModesetError::PlaneSourceOutOfBounds { plane_id: plane.id });
            }

            if plane.dst.w == 0
                || plane.dst.h == 0
                || plane.dst.w > caps.max_width
                || plane.dst.h > caps.max_height
            {
                return Err(ModesetError::PlaneDestOutOfBounds {
                    plane_id: plane.id,
                    crtc_id: c_id,
                });
            }

            if !caps.supports_scaling && (plane.src.w != plane.dst.w || plane.src.h != plane.dst.h) {
                return Err(ModesetError::PlaneScalingUnsupported { plane_id: plane.id });
            }

            let screen = Rect::new(0, 0, mode.hdisplay as u32, mode.vdisplay as u32);
            let dst_ok = match plane.kind {
                PlaneKind::Cursor => screen.intersects(&plane.dst),
                PlaneKind::Primary | PlaneKind::Overlay => screen.contains(&plane.dst),
            };
            if !dst_ok {
                return Err(ModesetError::PlaneDestOutOfBounds {
                    plane_id: plane.id,
                    crtc_id: c_id,
                });
            }

            if plane.zpos < caps.zpos_min || plane.zpos > caps.zpos_max {
                return Err(ModesetError::PlaneZposOutOfRange {
                    plane_id: plane.id,
                    zpos: plane.zpos,
                    min: caps.zpos_min,
                    max: caps.zpos_max,
                });
            }
        }

        // 8. Per-CRTC primary plane uniqueness and Z-order consistency.
        for crtc in next_crtcs.iter().filter(|c| c.active) {
            let active_planes: Vec<&PlaneState> = next_planes
                .iter()
                .filter(|p| p.is_enabled() && p.crtc_id == Some(crtc.id))
                .collect();

            let mut primary: Option<&PlaneState> = None;
            for &p in &active_planes {
                if p.kind == PlaneKind::Primary {
                    if primary.is_some() {
                        return Err(ModesetError::MultiplePrimaryPlanes { crtc_id: crtc.id });
                    }
                    primary = Some(p);
                }
            }
            let Some(primary_plane) = primary else {
                return Err(ModesetError::MissingPrimaryPlane(crtc.id));
            };

            for i in 0..active_planes.len() {
                for j in (i + 1)..active_planes.len() {
                    if active_planes[i].zpos == active_planes[j].zpos {
                        return Err(ModesetError::PlaneZOrderConflict {
                            crtc_id: crtc.id,
                            zpos: active_planes[i].zpos,
                            plane_a: active_planes[i].id,
                            plane_b: active_planes[j].id,
                        });
                    }
                }
            }

            for &p in &active_planes {
                if p.id != primary_plane.id && p.zpos <= primary_plane.zpos {
                    return Err(ModesetError::PlanePrimaryNotLowestZ {
                        crtc_id: crtc.id,
                        primary_plane_id: primary_plane.id,
                        other_plane_id: p.id,
                    });
                }
            }
        }

        Ok(ValidationPlan {
            crtcs: next_crtcs,
            planes: next_planes,
            connectors: next_connectors,
            modeset_crtcs,
            total_pixel_clock_khz,
        })
    }

    /// Validates and (unless `commit.test_only` is set) commits the transaction.
    pub fn commit(&mut self, commit: &AtomicCommit) -> Result<CommitOutcome, ModesetError> {
        self.commit_with_apply(commit, |_| Ok(()))
    }

    /// Validates, executes `apply` on the hardware driver, and commits atomically.
    ///
    /// If `commit.test_only` is `true`, `apply` is not invoked and state is untouched.
    /// If `apply` returns `Err(e)`, the planner instantaneously rolls back to the
    /// exact previous state without advancing `generation`.
    pub fn commit_with_apply<F>(
        &mut self,
        commit: &AtomicCommit,
        apply: F,
    ) -> Result<CommitOutcome, ModesetError>
    where
        F: FnOnce(&ValidationPlan) -> Result<(), ModesetError>,
    {
        let plan = self.validate(commit)?;
        if commit.test_only {
            return Ok(CommitOutcome::DryRun(plan));
        }

        // Snapshot previous state for instant rollback on hardware apply failure.
        let prev_crtcs = self.crtcs.clone();
        let prev_planes = self.planes.clone();
        let prev_connectors = self.connectors.clone();

        self.crtcs = plan.crtcs.clone();
        self.planes = plan.planes.clone();
        self.connectors = plan.connectors.clone();

        if let Err(err) = apply(&plan) {
            self.crtcs = prev_crtcs;
            self.planes = prev_planes;
            self.connectors = prev_connectors;
            return Err(err);
        }

        self.generation = self.generation.wrapping_add(1);
        Ok(CommitOutcome::Committed {
            generation: self.generation,
            plan,
        })
    }
}

/// Sorted IDs of the connectors routed to `crtc_id` (any `u32` ID, no bitmask).
fn crtc_connector_ids(connectors: &[ConnectorBinding], crtc_id: u32) -> Vec<u32> {
    let mut ids: Vec<u32> = connectors
        .iter()
        .filter(|c| c.crtc_id == Some(crtc_id))
        .map(|c| c.connector_id)
        .collect();
    ids.sort_unstable();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edid_parser::VrrSource;
    use crate::mode::{FLAG_HSYNC_POSITIVE, FLAG_VSYNC_POSITIVE};

    fn mode_4k60() -> Mode {
        Mode::new(
            533_280,
            [3840, 3888, 3920, 4000],
            [2160, 2163, 2168, 2222],
            FLAG_HSYNC_POSITIVE,
        )
    }

    fn mode_1080p60() -> Mode {
        Mode::new(
            148_500,
            [1920, 2008, 2052, 2200],
            [1080, 1084, 1089, 1125],
            FLAG_HSYNC_POSITIVE | FLAG_VSYNC_POSITIVE,
        )
    }

    fn mode_1080p30() -> Mode {
        Mode::new(
            74_250,
            [1920, 2008, 2052, 2200],
            [1080, 1084, 1089, 1125],
            FLAG_HSYNC_POSITIVE | FLAG_VSYNC_POSITIVE,
        )
    }

    fn sample_planner() -> ModesetPlanner {
        let caps = HardwareCaps {
            crtc_count: 2,
            max_total_pixel_clock_khz: 700_000,
            gamma_lut_size: 256,
            planes: alloc::vec![
                PlaneCaps {
                    id: 0,
                    kind: PlaneKind::Primary,
                    possible_crtcs: 0b01,
                    supported_formats: Format::Xrgb8888.bit() | Format::Xrgb2101010.bit(),
                    max_width: 4096,
                    max_height: 2160,
                    supports_scaling: false,
                    zpos_min: 0,
                    zpos_max: 0,
                },
                PlaneCaps {
                    id: 1,
                    kind: PlaneKind::Overlay,
                    possible_crtcs: 0b11,
                    supported_formats: Format::Argb8888.bit() | Format::Nv12.bit(),
                    max_width: 3840,
                    max_height: 2160,
                    supports_scaling: true,
                    zpos_min: 1,
                    zpos_max: 3,
                },
                PlaneCaps {
                    id: 2,
                    kind: PlaneKind::Cursor,
                    possible_crtcs: 0b11,
                    supported_formats: Format::Argb8888.bit(),
                    max_width: 256,
                    max_height: 256,
                    supports_scaling: false,
                    zpos_min: 4,
                    zpos_max: 7,
                },
                PlaneCaps {
                    id: 3,
                    kind: PlaneKind::Primary,
                    possible_crtcs: 0b10,
                    supported_formats: Format::Xrgb8888.bit(),
                    max_width: 4096,
                    max_height: 2160,
                    supports_scaling: false,
                    zpos_min: 0,
                    zpos_max: 0,
                },
            ],
        };

        let connectors = alloc::vec![
            ConnectorBinding {
                connector_id: 0,
                crtc_id: None,
                connected: true,
                possible_crtcs: 0b01,
                max_pixel_clock_khz: 600_000,
                vrr: Some(VrrCapabilities {
                    min_hz: 48,
                    max_hz: 144,
                    source: VrrSource::FreeSync,
                    cinema_vrr: false,
                    m_delta: false,
                }),
                supported_modes: alloc::vec![mode_4k60(), mode_1080p60(), mode_1080p30()],
                any_mode: false,
            },
            ConnectorBinding {
                connector_id: 1,
                crtc_id: None,
                connected: true,
                possible_crtcs: 0b10,
                max_pixel_clock_khz: 600_000,
                vrr: None,
                supported_modes: alloc::vec![mode_4k60(), mode_1080p60()],
                any_mode: false,
            },
        ];

        ModesetPlanner::new(caps, connectors)
    }

    fn valid_4k_vrr_commit(test_only: bool) -> AtomicCommit {
        AtomicCommit::new()
            .with_allow_modeset(true)
            .with_test_only(test_only)
            .add_crtc(CrtcState {
                id: 0,
                active: true,
                mode: Some(mode_4k60()),
                vrr_enabled: true,
                gamma_lut: Some(GammaLut::identity(256)),
                max_pixel_clock_khz: 600_000,
            })
            .add_connector(ConnectorBinding {
                connector_id: 0,
                crtc_id: Some(0),
                connected: true,
                possible_crtcs: 0b01,
                max_pixel_clock_khz: 600_000,
                vrr: Some(VrrCapabilities {
                    min_hz: 48,
                    max_hz: 144,
                    source: VrrSource::FreeSync,
                    cinema_vrr: false,
                    m_delta: false,
                }),
                supported_modes: alloc::vec![mode_4k60(), mode_1080p60(), mode_1080p30()],
                any_mode: false,
            })
            .add_plane(PlaneState {
                id: 0,
                kind: PlaneKind::Primary,
                crtc_id: Some(0),
                fb_id: Some(1),
                format: Format::Xrgb2101010,
                fb_width: 3840,
                fb_height: 2160,
                src: Rect::new(0, 0, 3840, 2160),
                dst: Rect::new(0, 0, 3840, 2160),
                zpos: 0,
            })
            .add_plane(PlaneState {
                id: 1,
                kind: PlaneKind::Overlay,
                crtc_id: Some(0),
                fb_id: Some(2),
                format: Format::Nv12,
                fb_width: 1920,
                fb_height: 1080,
                src: Rect::new(0, 0, 1920, 1080),
                dst: Rect::new(100, 100, 2560, 1440), // scaling allowed on overlay
                zpos: 2,
            })
            .add_plane(PlaneState {
                id: 2,
                kind: PlaneKind::Cursor,
                crtc_id: Some(0),
                fb_id: Some(3),
                format: Format::Argb8888,
                fb_width: 64,
                fb_height: 64,
                src: Rect::new(0, 0, 64, 64),
                dst: Rect::new(3820, 2140, 64, 64), // partially overhanging cursor is valid
                zpos: 5,
            })
    }

    #[test]
    fn dry_run_validates_without_mutating_and_commit_applies() {
        let mut planner = sample_planner();

        // 1. Test-only dry run succeeds and leaves state untouched.
        let dry = planner
            .commit(&valid_4k_vrr_commit(true))
            .expect("dry-run must succeed");
        match dry {
            CommitOutcome::DryRun(plan) => {
                assert_eq!(plan.modeset_crtcs, 0b01);
                assert_eq!(plan.total_pixel_clock_khz, 533_280);
            }
            _ => panic!("expected DryRun outcome"),
        }
        assert_eq!(planner.generation(), 0);
        assert!(!planner.crtcs()[0].active);

        // 2. Real commit mutates state and advances generation.
        let live = planner
            .commit(&valid_4k_vrr_commit(false))
            .expect("live commit must succeed");
        match live {
            CommitOutcome::Committed { generation, .. } => assert_eq!(generation, 1),
            _ => panic!("expected Committed outcome"),
        }
        assert_eq!(planner.generation(), 1);
        assert!(planner.crtcs()[0].active);
        assert!(planner.crtcs()[0].vrr_enabled);

        // 3. Page flip without allow_modeset succeeds when routing/mode/vrr unchanged.
        let flip = AtomicCommit::new()
            .with_allow_modeset(false)
            .add_plane(PlaneState {
                id: 0,
                kind: PlaneKind::Primary,
                crtc_id: Some(0),
                fb_id: Some(99),
                format: Format::Xrgb2101010,
                fb_width: 3840,
                fb_height: 2160,
                src: Rect::new(0, 0, 3840, 2160),
                dst: Rect::new(0, 0, 3840, 2160),
                zpos: 0,
            });
        let flip_res = planner.commit(&flip).expect("page flip needs no modeset");
        match flip_res {
            CommitOutcome::Committed { generation, plan } => {
                assert_eq!(generation, 2);
                assert_eq!(plan.modeset_crtcs, 0);
            }
            _ => panic!("expected Committed outcome"),
        }
        assert_eq!(planner.planes()[0].fb_id, Some(99));
    }

    #[test]
    fn rerouting_connectors_with_ids_above_63_needs_a_modeset() {
        let mut planner = sample_planner();
        let mut first = valid_4k_vrr_commit(false);
        first.connectors[0].connector_id = 64;
        planner.commit(&first).expect("initial commit succeeds");

        // Move the CRTC from connector 64 to connector 65 without allowing a
        // modeset: the routing changed, so the commit must be refused.
        let mut off = first.connectors[0].clone();
        off.crtc_id = None;
        let mut on = first.connectors[0].clone();
        on.connector_id = 65;
        let reroute = AtomicCommit::new()
            .with_allow_modeset(false)
            .add_connector(off)
            .add_connector(on);
        assert_eq!(
            planner.validate(&reroute).map(|_| ()),
            Err(ModesetError::ModesetNotAllowed)
        );
    }

    #[test]
    fn rolls_back_instantly_when_hardware_apply_fails() {
        let mut planner = sample_planner();
        planner
            .commit(&valid_4k_vrr_commit(false))
            .expect("initial commit succeeds");
        let snapshot_crtcs = planner.crtcs().to_vec();
        let snapshot_planes = planner.planes().to_vec();

        // Attempt a flip whose hardware apply hook fails.
        let failing_flip = AtomicCommit::new().add_plane(PlaneState {
            id: 0,
            kind: PlaneKind::Primary,
            crtc_id: Some(0),
            fb_id: Some(777),
            format: Format::Xrgb2101010,
            fb_width: 3840,
            fb_height: 2160,
            src: Rect::new(0, 0, 3840, 2160),
            dst: Rect::new(0, 0, 3840, 2160),
            zpos: 0,
        });

        let err = planner
            .commit_with_apply(&failing_flip, |_| Err(ModesetError::HardwareApplyFailed))
            .unwrap_err();
        assert_eq!(err, ModesetError::HardwareApplyFailed);
        assert_eq!(planner.generation(), 1);
        assert_eq!(planner.crtcs(), snapshot_crtcs.as_slice());
        assert_eq!(planner.planes(), snapshot_planes.as_slice());
    }

    #[test]
    fn rejects_conflicting_crtc_routing_bandwidth_vrr_and_plane_constraints() {
        let mut planner = sample_planner();

        // Incompatible CRTC-to-connector routing (connector 0 only allows CRTC 0).
        let bad_route = AtomicCommit::new()
            .with_allow_modeset(true)
            .add_connector(ConnectorBinding {
                connector_id: 0,
                crtc_id: Some(1),
                connected: true,
                possible_crtcs: 0b01,
                max_pixel_clock_khz: 600_000,
                vrr: None,
                supported_modes: alloc::vec![mode_1080p60()],
                any_mode: false,
            });
        assert_eq!(
            planner.validate(&bad_route),
            Err(ModesetError::CrtcConnectorIncompatible {
                connector_id: 0,
                crtc_id: 1,
            })
        );

        // VRR rate out of range (30 Hz mode with [48..=144] FreeSync window).
        let mut bad_vrr = valid_4k_vrr_commit(false);
        bad_vrr.crtcs[0].mode = Some(mode_1080p30());
        bad_vrr.planes[0].fb_width = 1920;
        bad_vrr.planes[0].fb_height = 1080;
        bad_vrr.planes[0].src = Rect::new(0, 0, 1920, 1080);
        bad_vrr.planes[0].dst = Rect::new(0, 0, 1920, 1080);
        bad_vrr.planes.truncate(1);
        assert_eq!(
            planner.validate(&bad_vrr),
            Err(ModesetError::VrrRateOutOfRange {
                crtc_id: 0,
                mode_hz: 30,
                min_hz: 48,
                max_hz: 144,
            })
        );

        // Aggregate pixel-clock bandwidth exceeded (two 4K60 CRTCs = 1,066,560 kHz > 700,000 kHz).
        let dual_4k = valid_4k_vrr_commit(false)
            .add_crtc(CrtcState {
                id: 1,
                active: true,
                mode: Some(mode_4k60()),
                vrr_enabled: false,
                gamma_lut: None,
                max_pixel_clock_khz: 600_000,
            })
            .add_connector(ConnectorBinding {
                connector_id: 1,
                crtc_id: Some(1),
                connected: true,
                possible_crtcs: 0b10,
                max_pixel_clock_khz: 600_000,
                vrr: None,
                supported_modes: alloc::vec![mode_4k60()],
                any_mode: false,
            })
            .add_plane(PlaneState {
                id: 3,
                kind: PlaneKind::Primary,
                crtc_id: Some(1),
                fb_id: Some(4),
                format: Format::Xrgb8888,
                fb_width: 3840,
                fb_height: 2160,
                src: Rect::new(0, 0, 3840, 2160),
                dst: Rect::new(0, 0, 3840, 2160),
                zpos: 0,
            });
        assert_eq!(
            planner.validate(&dual_4k),
            Err(ModesetError::AggregateBandwidthExceeded {
                required_khz: 1_066_560,
                max_khz: 700_000,
            })
        );

        // Plane Z-order conflict (force plane 1 and plane 2 onto same zpos when allowed,
        // or test out-of-range zpos and unsupported format).
        let mut bad_format = valid_4k_vrr_commit(false);
        bad_format.planes[0].format = Format::Nv12; // Primary 0 doesn't support NV12
        assert_eq!(
            planner.validate(&bad_format),
            Err(ModesetError::PlaneFormatUnsupported {
                plane_id: 0,
                format: Format::Nv12,
            })
        );

        // Plane scaling unsupported on primary plane.
        let mut bad_scale = valid_4k_vrr_commit(false);
        bad_scale.planes[0].src = Rect::new(0, 0, 1920, 1080);
        assert_eq!(
            planner.validate(&bad_scale),
            Err(ModesetError::PlaneScalingUnsupported { plane_id: 0 })
        );

        // Plane Z-order collision on a planner where two overlays share zpos range.
        planner.caps.planes[2].zpos_min = 1;
        let mut z_conflict = valid_4k_vrr_commit(false);
        z_conflict.planes[1].zpos = 2;
        z_conflict.planes[2].zpos = 2;
        assert_eq!(
            planner.validate(&z_conflict),
            Err(ModesetError::PlaneZOrderConflict {
                crtc_id: 0,
                zpos: 2,
                plane_a: 1,
                plane_b: 2,
            })
        );

        // Invalid gamma LUT length.
        let mut bad_lut = valid_4k_vrr_commit(false);
        bad_lut.crtcs[0].gamma_lut = Some(GammaLut::identity(128));
        assert_eq!(
            planner.validate(&bad_lut),
            Err(ModesetError::InvalidGammaLut { crtc_id: 0 })
        );

        // Missing primary plane on an active CRTC.
        let mut no_primary = valid_4k_vrr_commit(false);
        no_primary.planes.remove(0);
        assert_eq!(
            planner.validate(&no_primary),
            Err(ModesetError::MissingPrimaryPlane(0))
        );

        // Overlay destination rectangle exceeding CRTC viewport.
        let mut oob_overlay = valid_4k_vrr_commit(false);
        oob_overlay.planes[1].dst = Rect::new(3000, 1500, 1920, 1080);
        assert_eq!(
            planner.validate(&oob_overlay),
            Err(ModesetError::PlaneDestOutOfBounds {
                plane_id: 1,
                crtc_id: 0,
            })
        );

        // Disconnected connector bound to active CRTC.
        let mut disconnected = valid_4k_vrr_commit(false);
        disconnected.connectors[0].connected = false;
        assert_eq!(
            planner.validate(&disconnected),
            Err(ModesetError::ConnectorDisconnected(0))
        );

        // Modeset without allow_modeset flag.
        let mut no_modeset_flag = valid_4k_vrr_commit(false);
        no_modeset_flag.allow_modeset = false;
        assert_eq!(
            planner.validate(&no_modeset_flag),
            Err(ModesetError::ModesetNotAllowed)
        );
    }
}
