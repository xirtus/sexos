// SPDX-License-Identifier: GPL-3.0-only
//! Multi-Monitor Virtual Desktop Topology & Fractional HiDPI (`#![no_std]`, zero heap, zero float).
//!
//! Manages up to [`MAX_MONITORS`] (4) simultaneous displays with:
//! - Fractional HiDPI scaling in integer quarter-steps (`100%`, `125%`, `150%`, `175%`, `200%`)
//!   with exact, overflow-safe logical <-> physical coordinate conversion (`to_physical`,
//!   `to_logical`, zero floating-point arithmetic).
//! - Relative monitor arrangements (`LeftOf`, `RightOf`, `Above`, `Below`, `Mirror`) with
//!   automatic gap-free, overlap-free layout normalization and non-negative desktop origin.
//! - Per-monitor refresh rates (`60`, `120`, `165`, `240`, `360` Hz).
//! - Deterministic hit-testing (`monitor_at`) and smooth cross-monitor pointer clamping
//!   (`clamp_pointer`) that projects onto the union of active monitors so the cursor is
//!   never trapped in concave dead corners.
//! - Hotplug `connect` / `disconnect` with deterministic primary-monitor failover and
//!   window-rescue rect clamping (`rescue_window_rect`).

/// Maximum number of simultaneous active displays.
pub const MAX_MONITORS: usize = 4;

/// Stable display identifier (e.g. connector / CRTC ID).
pub type MonitorId = u32;

/// Fractional HiDPI scale factor in exact integer quarter-steps (`q / 4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
#[repr(u16)]
pub enum ScalePct {
    /// 100% (4/4, 1.0x).
    #[default]
    S100 = 100,
    /// 125% (5/4, 1.25x).
    S125 = 125,
    /// 150% (6/4, 1.5x).
    S150 = 150,
    /// 175% (7/4, 1.75x).
    S175 = 175,
    /// 200% (8/4, 2.0x).
    S200 = 200,
}

impl ScalePct {
    /// All supported HiDPI scale presets in ascending order.
    pub const ALL: [ScalePct; 5] = [
        ScalePct::S100,
        ScalePct::S125,
        ScalePct::S150,
        ScalePct::S175,
        ScalePct::S200,
    ];

    /// Returns the scale percentage (`100`, `125`, `150`, `175`, or `200`).
    #[inline]
    pub const fn as_pct(self) -> u16 {
        self as u16
    }

    /// Returns the exact integer numerator in quarter-steps (`4..=8`, denominator `4`).
    #[inline]
    pub const fn quarter_steps(self) -> u32 {
        match self {
            Self::S100 => 4,
            Self::S125 => 5,
            Self::S150 => 6,
            Self::S175 => 7,
            Self::S200 => 8,
        }
    }

    /// Exact conversion from percentage integer.
    #[inline]
    pub const fn from_pct(pct: u16) -> Option<Self> {
        match pct {
            100 => Some(Self::S100),
            125 => Some(Self::S125),
            150 => Some(Self::S150),
            175 => Some(Self::S175),
            200 => Some(Self::S200),
            _ => None,
        }
    }

    /// Snaps an arbitrary percentage to the nearest supported quarter-step scale.
    #[inline]
    pub const fn from_pct_nearest(pct: u16) -> Self {
        if pct < 113 {
            Self::S100
        } else if pct < 138 {
            Self::S125
        } else if pct < 163 {
            Self::S150
        } else if pct < 188 {
            Self::S175
        } else {
            Self::S200
        }
    }

    /// Converts a signed logical coordinate or delta to physical pixels using exact
    /// integer half-away-from-zero rounding (`round(logical * q / 4)`).
    ///
    /// Because `q >= 4`, this mapping is strictly injective and round-trips exactly via
    /// [`ScalePct::to_logical`] for every `i32` that does not saturate.
    #[inline]
    pub const fn to_physical(self, logical: i32) -> i32 {
        let q = self.quarter_steps() as i64;
        let v = logical as i64;
        let res = if v >= 0 {
            (v * q + 2) / 4
        } else {
            -((-v * q + 2) / 4)
        };
        clamp_i64_to_i32(res)
    }

    /// Converts a signed physical coordinate or delta to logical units using exact
    /// integer half-away-from-zero rounding (`round(physical * 4 / q)`).
    #[inline]
    pub const fn to_logical(self, physical: i32) -> i32 {
        let q = self.quarter_steps() as i64;
        let v = physical as i64;
        let half = q / 2;
        let res = if v >= 0 {
            (v * 4 + half) / q
        } else {
            -((-v * 4 + half) / q)
        };
        clamp_i64_to_i32(res)
    }

    /// Converts an unsigned logical dimension to physical pixels.
    #[inline]
    pub const fn to_physical_u32(self, logical: u32) -> u32 {
        let q = self.quarter_steps() as u64;
        let res = (logical as u64 * q + 2) / 4;
        if res > u32::MAX as u64 {
            u32::MAX
        } else {
            res as u32
        }
    }

    /// Converts an unsigned physical dimension to logical units.
    #[inline]
    pub const fn to_logical_u32(self, physical: u32) -> u32 {
        let q = self.quarter_steps() as u64;
        let res = (physical as u64 * 4 + q / 2) / q;
        if res > u32::MAX as u64 {
            u32::MAX
        } else {
            res as u32
        }
    }
}

#[inline]
const fn clamp_i64_to_i32(v: i64) -> i32 {
    if v > i32::MAX as i64 {
        i32::MAX
    } else if v < i32::MIN as i64 {
        i32::MIN
    } else {
        v as i32
    }
}

/// Supported per-monitor display refresh rates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
#[repr(u16)]
pub enum RefreshRate {
    /// 60 Hz (~16.67 ms/frame).
    #[default]
    Hz60 = 60,
    /// 120 Hz (~8.33 ms/frame).
    Hz120 = 120,
    /// 165 Hz (~6.06 ms/frame).
    Hz165 = 165,
    /// 240 Hz (~4.17 ms/frame).
    Hz240 = 240,
    /// 360 Hz (~2.78 ms/frame).
    Hz360 = 360,
}

impl RefreshRate {
    /// All supported refresh rate presets in ascending order.
    pub const ALL: [RefreshRate; 5] = [
        RefreshRate::Hz60,
        RefreshRate::Hz120,
        RefreshRate::Hz165,
        RefreshRate::Hz240,
        RefreshRate::Hz360,
    ];

    /// Refresh rate in Hertz.
    #[inline]
    pub const fn hz(self) -> u16 {
        self as u16
    }

    /// Integer frame interval in microseconds (`1_000_000 / hz`).
    #[inline]
    pub const fn frame_interval_us(self) -> u32 {
        1_000_000 / (self as u32)
    }

    /// Integer frame interval in nanoseconds (`1_000_000_000 / hz`).
    #[inline]
    pub const fn frame_interval_ns(self) -> u64 {
        1_000_000_000 / (self as u64)
    }

    /// Exact conversion from Hertz value.
    #[inline]
    pub const fn from_hz(hz: u16) -> Option<Self> {
        match hz {
            60 => Some(Self::Hz60),
            120 => Some(Self::Hz120),
            165 => Some(Self::Hz165),
            240 => Some(Self::Hz240),
            360 => Some(Self::Hz360),
            _ => None,
        }
    }

    /// Snaps an arbitrary refresh rate in Hz to the nearest supported preset.
    #[inline]
    pub const fn from_hz_nearest(hz: u16) -> Self {
        if hz < 90 {
            Self::Hz60
        } else if hz < 143 {
            Self::Hz120
        } else if hz < 203 {
            Self::Hz165
        } else if hz < 300 {
            Self::Hz240
        } else {
            Self::Hz360
        }
    }
}

/// Relative spatial arrangement of a monitor against an anchor monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Arrangement {
    /// Placed immediately to the left of the anchor (sharing the anchor's left edge).
    LeftOf = 0,
    /// Placed immediately to the right of the anchor (sharing the anchor's right edge).
    RightOf = 1,
    /// Placed immediately above the anchor (sharing the anchor's top edge).
    Above = 2,
    /// Placed immediately below the anchor (sharing the anchor's bottom edge).
    Below = 3,
    /// Mirrored onto the anchor's logical origin.
    Mirror = 4,
}

/// Declarative placement of a monitor relative to another monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelativePlacement {
    /// Directional relation or mirror mode.
    pub arrangement: Arrangement,
    /// Anchor monitor ID.
    pub anchor: MonitorId,
    /// Cross-axis alignment offset in logical pixels (`0` = top-aligned for LeftOf/RightOf,
    /// left-aligned for Above/Below). Clamped during normalization to keep a shared edge.
    pub align_offset: i32,
}

impl RelativePlacement {
    /// Creates a new relative placement with zero cross-axis offset.
    #[inline]
    pub const fn new(arrangement: Arrangement, anchor: MonitorId) -> Self {
        Self {
            arrangement,
            anchor,
            align_offset: 0,
        }
    }

    /// Creates a new relative placement with an explicit cross-axis offset.
    #[inline]
    pub const fn with_offset(
        arrangement: Arrangement,
        anchor: MonitorId,
        align_offset: i32,
    ) -> Self {
        Self {
            arrangement,
            anchor,
            align_offset,
        }
    }
}

/// Axis-aligned rectangle in virtual desktop logical coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LogicalRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl LogicalRect {
    #[inline]
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    #[inline]
    pub const fn right(&self) -> i32 {
        self.x.saturating_add(self.w as i32)
    }

    #[inline]
    pub const fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h as i32)
    }

    #[inline]
    pub const fn contains(&self, px: i32, py: i32) -> bool {
        !self.is_empty()
            && px >= self.x
            && px < self.right()
            && py >= self.y
            && py < self.bottom()
    }

    #[inline]
    pub const fn intersects(&self, other: &Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    /// Computes exact overlap area in logical pixels squared.
    #[inline]
    pub const fn intersection_area(&self, other: &Self) -> u64 {
        if !self.intersects(other) {
            return 0;
        }
        let ix0 = if self.x > other.x { self.x } else { other.x } as i64;
        let iy0 = if self.y > other.y { self.y } else { other.y } as i64;
        let ix1 = if self.right() < other.right() {
            self.right()
        } else {
            other.right()
        } as i64;
        let iy1 = if self.bottom() < other.bottom() {
            self.bottom()
        } else {
            other.bottom()
        } as i64;
        if ix1 <= ix0 || iy1 <= iy0 {
            0
        } else {
            (ix1 - ix0) as u64 * (iy1 - iy0) as u64
        }
    }

    /// Returns the integer center point of the rectangle.
    #[inline]
    pub const fn center(&self) -> (i32, i32) {
        (
            self.x.saturating_add((self.w / 2) as i32),
            self.y.saturating_add((self.h / 2) as i32),
        )
    }

    /// Clamps `(px, py)` to the inclusive interior `[x, right-1] x [y, bottom-1]`.
    #[inline]
    pub const fn clamp_point(&self, px: i32, py: i32) -> (i32, i32) {
        if self.is_empty() {
            return (self.x, self.y);
        }
        let max_x = self.right().saturating_sub(1);
        let max_y = self.bottom().saturating_sub(1);
        let cx = if px < self.x {
            self.x
        } else if px > max_x {
            max_x
        } else {
            px
        };
        let cy = if py < self.y {
            self.y
        } else if py > max_y {
            max_y
        } else {
            py
        };
        (cx, cy)
    }

    /// Squared Euclidean distance from `(px, py)` to the closest interior point of `self`.
    #[inline]
    pub const fn dist_sq_to_point(&self, px: i32, py: i32) -> u64 {
        let (cx, cy) = self.clamp_point(px, py);
        let dx = px as i64 - cx as i64;
        let dy = py as i64 - cy as i64;
        (dx * dx + dy * dy) as u64
    }
}

/// Axis-aligned rectangle in monitor-local physical framebuffer pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl PhysicalRect {
    #[inline]
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }
}

/// Single connected display within [`MonitorTopology`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub id: MonitorId,
    pub physical_w: u32,
    pub physical_h: u32,
    pub scale: ScalePct,
    pub refresh: RefreshRate,
    pub logical_x: i32,
    pub logical_y: i32,
    pub primary: bool,
    pub placement: Option<RelativePlacement>,
}

impl Monitor {
    /// Logical width in virtual desktop units (always `>= 1` for valid monitors).
    #[inline]
    pub const fn logical_w(&self) -> u32 {
        let w = self.scale.to_logical_u32(self.physical_w);
        if w == 0 && self.physical_w > 0 { 1 } else { w }
    }

    /// Logical height in virtual desktop units (always `>= 1` for valid monitors).
    #[inline]
    pub const fn logical_h(&self) -> u32 {
        let h = self.scale.to_logical_u32(self.physical_h);
        if h == 0 && self.physical_h > 0 { 1 } else { h }
    }

    /// Logical bounding rectangle in global virtual desktop coordinates.
    #[inline]
    pub const fn logical_rect(&self) -> LogicalRect {
        LogicalRect {
            x: self.logical_x,
            y: self.logical_y,
            w: self.logical_w(),
            h: self.logical_h(),
        }
    }

    /// Returns `true` if this monitor mirrors another monitor.
    #[inline]
    pub const fn is_mirrored(&self) -> bool {
        matches!(
            self.placement,
            Some(RelativePlacement {
                arrangement: Arrangement::Mirror,
                ..
            })
        )
    }

    /// Converts a global logical desktop coordinate `(gx, gy)` to this monitor's
    /// local physical framebuffer pixel coordinate.
    #[inline]
    pub const fn to_physical_point(&self, gx: i32, gy: i32) -> (i32, i32) {
        let lx = gx.saturating_sub(self.logical_x);
        let ly = gy.saturating_sub(self.logical_y);
        (self.scale.to_physical(lx), self.scale.to_physical(ly))
    }

    /// Converts a monitor-local physical framebuffer pixel coordinate `(px, py)` to
    /// global logical virtual desktop coordinates.
    #[inline]
    pub const fn to_logical_point(&self, px: i32, py: i32) -> (i32, i32) {
        let lx = self.scale.to_logical(px);
        let ly = self.scale.to_logical(py);
        (
            self.logical_x.saturating_add(lx),
            self.logical_y.saturating_add(ly),
        )
    }

    /// Converts a global logical rectangle into monitor-local physical pixel coordinates.
    #[inline]
    pub const fn to_physical_rect(&self, rect: LogicalRect) -> PhysicalRect {
        let (px, py) = self.to_physical_point(rect.x, rect.y);
        let pw = self.scale.to_physical_u32(rect.w);
        let ph = self.scale.to_physical_u32(rect.h);
        PhysicalRect::new(px, py, pw, ph)
    }

    /// Converts a monitor-local physical pixel rectangle into global logical coordinates.
    #[inline]
    pub const fn to_logical_rect(&self, rect: PhysicalRect) -> LogicalRect {
        let (lx, ly) = self.to_logical_point(rect.x, rect.y);
        let lw = self.scale.to_logical_u32(rect.w);
        let lh = self.scale.to_logical_u32(rect.h);
        LogicalRect::new(lx, ly, lw, lh)
    }
}

/// Errors returned by [`MonitorTopology`] mutations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopologyError {
    /// Already at [`MAX_MONITORS`] active displays.
    MaxMonitorsReached,
    /// A monitor with the same [`MonitorId`] is already connected.
    DuplicateMonitorId,
    /// The referenced [`MonitorId`] is not connected.
    MonitorNotFound,
    /// Physical width or height was zero.
    InvalidDimensions,
    /// Anchor monitor ID does not exist or equals the monitor itself.
    InvalidAnchor,
}

/// Summary returned when a monitor is hot-unplugged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisconnectEvent {
    pub removed_id: MonitorId,
    pub primary_changed: bool,
    pub new_primary: Option<MonitorId>,
}

/// Zero-heap multi-monitor virtual desktop topology supporting up to [`MAX_MONITORS`] displays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorTopology {
    slots: [Option<Monitor>; MAX_MONITORS],
    count: usize,
    primary_id: Option<MonitorId>,
}

impl Default for MonitorTopology {
    fn default() -> Self {
        Self::new()
    }
}

impl MonitorTopology {
    /// Creates an empty topology with zero connected displays.
    #[inline]
    pub const fn new() -> Self {
        Self {
            slots: [None; MAX_MONITORS],
            count: 0,
            primary_id: None,
        }
    }

    /// Number of currently connected monitors (`0..=MAX_MONITORS`).
    #[inline]
    pub const fn count(&self) -> usize {
        self.count
    }

    /// Returns `true` if no monitors are connected.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Returns the active primary monitor's ID, if any monitor is connected.
    #[inline]
    pub const fn primary_id(&self) -> Option<MonitorId> {
        self.primary_id
    }

    /// Returns a reference to the primary monitor, if connected.
    pub fn primary(&self) -> Option<&Monitor> {
        let pid = self.primary_id?;
        self.get(pid)
    }

    /// Looks up a connected monitor by its [`MonitorId`].
    pub fn get(&self, id: MonitorId) -> Option<&Monitor> {
        let mut i = 0;
        while i < MAX_MONITORS {
            if let Some(ref m) = self.slots[i] {
                if m.id == id {
                    return Some(m);
                }
            }
            i += 1;
        }
        None
    }

    /// Iterates over all connected monitors in slot order.
    pub fn iter(&self) -> impl Iterator<Item = &Monitor> {
        self.slots.iter().filter_map(|s| s.as_ref())
    }

    fn slot_index(&self, id: MonitorId) -> Option<usize> {
        let mut i = 0;
        while i < MAX_MONITORS {
            if let Some(m) = self.slots[i] {
                if m.id == id {
                    return Some(i);
                }
            }
            i += 1;
        }
        None
    }

    /// Connects a new monitor (hotplug) and automatically normalizes the topology.
    ///
    /// - If this is the first connected monitor, it becomes primary and its placement
    ///   is cleared.
    /// - If `placement` is `None` on a secondary monitor, it defaults to `RightOf` the
    ///   current primary monitor.
    pub fn connect(
        &mut self,
        id: MonitorId,
        physical_w: u32,
        physical_h: u32,
        scale: ScalePct,
        refresh: RefreshRate,
        placement: Option<RelativePlacement>,
    ) -> Result<(), TopologyError> {
        if physical_w == 0 || physical_h == 0 {
            return Err(TopologyError::InvalidDimensions);
        }
        if self.slot_index(id).is_some() {
            return Err(TopologyError::DuplicateMonitorId);
        }
        if self.count >= MAX_MONITORS {
            return Err(TopologyError::MaxMonitorsReached);
        }

        let is_first = self.count == 0;
        let resolved_placement = if is_first {
            None
        } else if let Some(p) = placement {
            if p.anchor == id || self.slot_index(p.anchor).is_none() {
                return Err(TopologyError::InvalidAnchor);
            }
            Some(p)
        } else {
            self.primary_id
                .map(|pid| RelativePlacement::new(Arrangement::RightOf, pid))
        };

        let mut free_slot = None;
        let mut i = 0;
        while i < MAX_MONITORS {
            if self.slots[i].is_none() {
                free_slot = Some(i);
                break;
            }
            i += 1;
        }
        let idx = match free_slot {
            Some(s) => s,
            None => return Err(TopologyError::MaxMonitorsReached),
        };

        self.slots[idx] = Some(Monitor {
            id,
            physical_w,
            physical_h,
            scale,
            refresh,
            logical_x: 0,
            logical_y: 0,
            primary: is_first,
            placement: resolved_placement,
        });
        self.count += 1;
        if is_first {
            self.primary_id = Some(id);
        }

        self.normalize();
        Ok(())
    }

    /// Disconnects a monitor (hot-unplug) with deterministic primary-monitor failover
    /// and automatic gap-free layout normalization.
    ///
    /// If the primary monitor is disconnected, the remaining active monitor with the
    /// lowest [`MonitorId`] is deterministically promoted to primary.
    pub fn disconnect(&mut self, id: MonitorId) -> Result<DisconnectEvent, TopologyError> {
        let idx = self.slot_index(id).ok_or(TopologyError::MonitorNotFound)?;
        let was_primary = self.slots[idx].map(|m| m.primary).unwrap_or(false);

        self.slots[idx] = None;
        self.count -= 1;

        let mut primary_changed = false;
        if was_primary {
            primary_changed = true;
            // Deterministic failover: lowest MonitorId among remaining connected monitors.
            let mut best_slot: Option<usize> = None;
            let mut best_id: MonitorId = u32::MAX;
            let mut i = 0;
            while i < MAX_MONITORS {
                if let Some(m) = self.slots[i] {
                    if best_slot.is_none() || m.id < best_id {
                        best_id = m.id;
                        best_slot = Some(i);
                    }
                }
                i += 1;
            }
            if let Some(bi) = best_slot {
                if let Some(ref mut m) = self.slots[bi] {
                    m.primary = true;
                    m.placement = None;
                }
                self.primary_id = Some(best_id);
            } else {
                self.primary_id = None;
            }
        }

        // Clear any stale anchors referencing the removed monitor so normalize()
        // re-anchors them deterministically.
        let mut i = 0;
        while i < MAX_MONITORS {
            if let Some(ref mut m) = self.slots[i] {
                if let Some(p) = m.placement {
                    if p.anchor == id {
                        m.placement = None;
                    }
                }
            }
            i += 1;
        }

        self.normalize();
        Ok(DisconnectEvent {
            removed_id: id,
            primary_changed,
            new_primary: self.primary_id,
        })
    }

    /// Promotes a connected monitor to primary and re-normalizes the layout.
    pub fn set_primary(&mut self, id: MonitorId) -> Result<(), TopologyError> {
        let target_idx = self.slot_index(id).ok_or(TopologyError::MonitorNotFound)?;
        let old_primary = self.primary_id;
        if old_primary == Some(id) {
            return Ok(());
        }

        let mut i = 0;
        while i < MAX_MONITORS {
            if let Some(ref mut m) = self.slots[i] {
                if i == target_idx {
                    m.primary = true;
                    m.placement = None;
                } else {
                    if m.primary {
                        m.primary = false;
                        // Preserve relative layout by anchoring old primary to new primary.
                        m.placement = Some(RelativePlacement::new(Arrangement::RightOf, id));
                    }
                }
            }
            i += 1;
        }
        self.primary_id = Some(id);
        self.normalize();
        Ok(())
    }

    /// Updates a monitor's fractional HiDPI scale and re-normalizes the layout so
    /// adjacent monitors stay gap-free.
    pub fn set_scale(&mut self, id: MonitorId, scale: ScalePct) -> Result<(), TopologyError> {
        let idx = self.slot_index(id).ok_or(TopologyError::MonitorNotFound)?;
        if let Some(ref mut m) = self.slots[idx] {
            m.scale = scale;
        }
        self.normalize();
        Ok(())
    }

    /// Updates a monitor's refresh rate.
    pub fn set_refresh(
        &mut self,
        id: MonitorId,
        refresh: RefreshRate,
    ) -> Result<(), TopologyError> {
        let idx = self.slot_index(id).ok_or(TopologyError::MonitorNotFound)?;
        if let Some(ref mut m) = self.slots[idx] {
            m.refresh = refresh;
        }
        Ok(())
    }

    /// Sets a monitor's relative arrangement against `anchor` and re-normalizes.
    pub fn set_arrangement(
        &mut self,
        id: MonitorId,
        arrangement: Arrangement,
        anchor: MonitorId,
        align_offset: i32,
    ) -> Result<(), TopologyError> {
        if id == anchor {
            return Err(TopologyError::InvalidAnchor);
        }
        let idx = self.slot_index(id).ok_or(TopologyError::MonitorNotFound)?;
        if self.slot_index(anchor).is_none() {
            return Err(TopologyError::InvalidAnchor);
        }
        if let Some(ref mut m) = self.slots[idx] {
            m.placement = Some(RelativePlacement::with_offset(
                arrangement,
                anchor,
                align_offset,
            ));
        }
        self.normalize();
        Ok(())
    }

    /// Recomputes all monitor logical positions to guarantee:
    /// 1. Every non-mirrored monitor is gap-free (edge-adjacent) and overlap-free.
    /// 2. Mirrored monitors share the exact logical origin of their anchor.
    /// 3. The overall virtual desktop bounding box has origin `(0, 0)` (all logical
    ///    coordinates non-negative).
    pub fn normalize(&mut self) {
        if self.count == 0 {
            self.primary_id = None;
            return;
        }

        // Ensure a valid primary monitor exists.
        let primary_slot = match self.primary_id.and_then(|pid| self.slot_index(pid)) {
            Some(s) => s,
            None => {
                let mut best_slot = 0usize;
                let mut best_id = u32::MAX;
                let mut found = false;
                let mut i = 0;
                while i < MAX_MONITORS {
                    if let Some(m) = self.slots[i] {
                        if !found || m.id < best_id {
                            best_id = m.id;
                            best_slot = i;
                            found = true;
                        }
                    }
                    i += 1;
                }
                if !found {
                    return;
                }
                if let Some(ref mut m) = self.slots[best_slot] {
                    m.primary = true;
                    m.placement = None;
                }
                self.primary_id = Some(best_id);
                best_slot
            }
        };

        let mut placed = [false; MAX_MONITORS];

        // Step 1: Place primary at provisional (0, 0).
        if let Some(ref mut pm) = self.slots[primary_slot] {
            pm.logical_x = 0;
            pm.logical_y = 0;
            pm.primary = true;
            pm.placement = None;
            placed[primary_slot] = true;
        }

        // Step 2: Iteratively place monitors whose anchor is already placed.
        let mut pass = 0;
        while pass < MAX_MONITORS {
            let mut progress = false;
            let mut i = 0;
            while i < MAX_MONITORS {
                if placed[i] {
                    i += 1;
                    continue;
                }
                let mon = match self.slots[i] {
                    Some(m) => m,
                    None => {
                        i += 1;
                        continue;
                    }
                };
                let placement = match mon.placement {
                    Some(p) => p,
                    None => {
                        i += 1;
                        continue;
                    }
                };
                let anchor_slot = match self.slot_index(placement.anchor) {
                    Some(s) if placed[s] => s,
                    _ => {
                        i += 1;
                        continue;
                    }
                };
                let anchor_mon = match self.slots[anchor_slot] {
                    Some(a) => a,
                    None => {
                        i += 1;
                        continue;
                    }
                };

                let (nx, ny) = self.place_relative_without_overlap(
                    mon,
                    anchor_mon,
                    placement,
                    &placed,
                );
                if let Some(ref mut m) = self.slots[i] {
                    m.logical_x = nx;
                    m.logical_y = ny;
                }
                placed[i] = true;
                progress = true;
                i += 1;
            }
            if !progress {
                break;
            }
            pass += 1;
        }

        // Step 3: Deterministically re-anchor any remaining unplaced monitors (e.g. cycle
        // or disconnected anchor) RightOf the rightmost currently-placed non-mirrored monitor.
        loop {
            // Pick unplaced monitor with lowest MonitorId for determinism.
            let mut next_slot: Option<usize> = None;
            let mut next_id = u32::MAX;
            let mut i = 0;
            while i < MAX_MONITORS {
                if !placed[i] {
                    if let Some(m) = self.slots[i] {
                        if next_slot.is_none() || m.id < next_id {
                            next_id = m.id;
                            next_slot = Some(i);
                        }
                    }
                }
                i += 1;
            }
            let slot = match next_slot {
                Some(s) => s,
                None => break,
            };

            // Find rightmost placed non-mirrored monitor.
            let mut anchor_slot = primary_slot;
            let mut max_right = i32::MIN;
            let mut j = 0;
            while j < MAX_MONITORS {
                if placed[j] {
                    if let Some(m) = self.slots[j] {
                        if !m.is_mirrored() {
                            let r = m.logical_rect().right();
                            if r > max_right {
                                max_right = r;
                                anchor_slot = j;
                            }
                        }
                    }
                }
                j += 1;
            }

            let anchor_mon = self.slots[anchor_slot].unwrap();
            let mon = self.slots[slot].unwrap();
            let rel = RelativePlacement::new(Arrangement::RightOf, anchor_mon.id);
            let (nx, ny) =
                self.place_relative_without_overlap(mon, anchor_mon, rel, &placed);
            if let Some(ref mut m) = self.slots[slot] {
                m.logical_x = nx;
                m.logical_y = ny;
                m.placement = Some(rel);
            }
            placed[slot] = true;
        }

        // Step 4: Shift all monitors so global min_x == 0 and min_y == 0.
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut i = 0;
        while i < MAX_MONITORS {
            if let Some(m) = self.slots[i] {
                if m.logical_x < min_x {
                    min_x = m.logical_x;
                }
                if m.logical_y < min_y {
                    min_y = m.logical_y;
                }
            }
            i += 1;
        }
        if min_x != 0 || min_y != 0 {
            let mut i = 0;
            while i < MAX_MONITORS {
                if let Some(ref mut m) = self.slots[i] {
                    m.logical_x = m.logical_x.saturating_sub(min_x);
                    m.logical_y = m.logical_y.saturating_sub(min_y);
                }
                i += 1;
            }
        }
    }

    fn place_relative_without_overlap(
        &self,
        mon: Monitor,
        anchor: Monitor,
        placement: RelativePlacement,
        placed: &[bool; MAX_MONITORS],
    ) -> (i32, i32) {
        let a_rect = anchor.logical_rect();
        let mw = mon.logical_w();
        let mh = mon.logical_h();

        if placement.arrangement == Arrangement::Mirror {
            return (a_rect.x, a_rect.y);
        }

        // Clamp cross-axis offset so the monitor shares at least 1px of edge with its anchor.
        let (mut x, mut y) = match placement.arrangement {
            Arrangement::RightOf => {
                let min_off = -(mh as i32).saturating_sub(1);
                let max_off = (a_rect.h as i32).saturating_sub(1);
                let off = placement.align_offset.clamp(min_off, max_off);
                (a_rect.right(), a_rect.y.saturating_add(off))
            }
            Arrangement::LeftOf => {
                let min_off = -(mh as i32).saturating_sub(1);
                let max_off = (a_rect.h as i32).saturating_sub(1);
                let off = placement.align_offset.clamp(min_off, max_off);
                (a_rect.x.saturating_sub(mw as i32), a_rect.y.saturating_add(off))
            }
            Arrangement::Below => {
                let min_off = -(mw as i32).saturating_sub(1);
                let max_off = (a_rect.w as i32).saturating_sub(1);
                let off = placement.align_offset.clamp(min_off, max_off);
                (a_rect.x.saturating_add(off), a_rect.bottom())
            }
            Arrangement::Above => {
                let min_off = -(mw as i32).saturating_sub(1);
                let max_off = (a_rect.w as i32).saturating_sub(1);
                let off = placement.align_offset.clamp(min_off, max_off);
                (a_rect.x.saturating_add(off), a_rect.y.saturating_sub(mh as i32))
            }
            Arrangement::Mirror => (a_rect.x, a_rect.y),
        };

        // Resolve any overlap against already-placed non-mirrored monitors by pushing
        // along the requested direction (at most MAX_MONITORS iterations).
        let mut iter = 0;
        while iter < MAX_MONITORS {
            let candidate = LogicalRect::new(x, y, mw, mh);
            let mut moved = false;
            let mut j = 0;
            while j < MAX_MONITORS {
                if placed[j] {
                    if let Some(other) = self.slots[j] {
                        if !other.is_mirrored() {
                            let o_rect = other.logical_rect();
                            if candidate.intersects(&o_rect) {
                                match placement.arrangement {
                                    Arrangement::RightOf => x = o_rect.right(),
                                    Arrangement::LeftOf => x = o_rect.x.saturating_sub(mw as i32),
                                    Arrangement::Below => y = o_rect.bottom(),
                                    Arrangement::Above => y = o_rect.y.saturating_sub(mh as i32),
                                    Arrangement::Mirror => {}
                                }
                                moved = true;
                                break;
                            }
                        }
                    }
                }
                j += 1;
            }
            if !moved {
                break;
            }
            iter += 1;
        }

        (x, y)
    }

    /// Bounding rectangle covering the union of all connected monitors in logical units.
    pub fn virtual_bounds(&self) -> LogicalRect {
        if self.count == 0 {
            return LogicalRect::default();
        }
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        let mut i = 0;
        while i < MAX_MONITORS {
            if let Some(m) = self.slots[i] {
                let r = m.logical_rect();
                if r.x < min_x {
                    min_x = r.x;
                }
                if r.y < min_y {
                    min_y = r.y;
                }
                if r.right() > max_x {
                    max_x = r.right();
                }
                if r.bottom() > max_y {
                    max_y = r.bottom();
                }
            }
            i += 1;
        }
        LogicalRect::new(
            min_x,
            min_y,
            max_x.saturating_sub(min_x) as u32,
            max_y.saturating_sub(min_y) as u32,
        )
    }

    /// Hit-tests a global logical coordinate `(x, y)` against active monitors.
    ///
    /// If multiple monitors cover `(x, y)` (e.g. `Mirror` mode), prefers the primary
    /// monitor, then the lowest [`MonitorId`].
    pub fn monitor_at(&self, x: i32, y: i32) -> Option<MonitorId> {
        let mut best: Option<(MonitorId, bool)> = None;
        let mut i = 0;
        while i < MAX_MONITORS {
            if let Some(m) = self.slots[i] {
                if m.logical_rect().contains(x, y) {
                    let take = match best {
                        None => true,
                        Some((best_id, best_pri)) => {
                            (m.primary && !best_pri) || (m.primary == best_pri && m.id < best_id)
                        }
                    };
                    if take {
                        best = Some((m.id, m.primary));
                    }
                }
            }
            i += 1;
        }
        best.map(|(id, _)| id)
    }

    /// Clamps a global logical pointer coordinate `(x, y)` onto the union of active
    /// monitors using exact nearest-point projection.
    ///
    /// - If `(x, y)` is already inside an active monitor, returns `(x, y)` unchanged.
    /// - If `(x, y)` falls outside (e.g. past an outer edge or inside an L-shaped dead
    ///   zone next to a shorter display), projects to the closest interior pixel across
    ///   all active monitors. This allows smooth sliding along edges and seamless
    ///   crossing into adjacent monitors without ever trapping the cursor in dead corners.
    /// - Returns `(0, 0)` if no monitors are connected.
    pub fn clamp_pointer(&self, x: i32, y: i32) -> (i32, i32) {
        if self.count == 0 {
            return (0, 0);
        }
        if self.monitor_at(x, y).is_some() {
            return (x, y);
        }

        let mut best_pt = (0, 0);
        let mut best_d2 = u64::MAX;
        let mut best_pri = false;
        let mut best_id = u32::MAX;
        let mut found = false;

        let mut i = 0;
        while i < MAX_MONITORS {
            if let Some(m) = self.slots[i] {
                let r = m.logical_rect();
                let d2 = r.dist_sq_to_point(x, y);
                let better = !found
                    || d2 < best_d2
                    || (d2 == best_d2 && m.primary && !best_pri)
                    || (d2 == best_d2 && m.primary == best_pri && m.id < best_id);
                if better {
                    best_pt = r.clamp_point(x, y);
                    best_d2 = d2;
                    best_pri = m.primary;
                    best_id = m.id;
                    found = true;
                }
            }
            i += 1;
        }

        best_pt
    }

    /// Rescues a window rectangle so it is guaranteed to be visible and fully reachable
    /// within an active monitor (e.g. after hot-unplugging the monitor it lived on).
    ///
    /// - Selects the active monitor with the largest overlap area with `rect`; if `rect`
    ///   has zero overlap with all active monitors, selects the monitor closest to
    ///   `rect`'s center (tie-breaking on primary, then lowest [`MonitorId`]).
    /// - Shrinks `w`/`h` only if the window is larger than the target monitor's logical
    ///   size, then clamps `(x, y)` into the target monitor's bounds.
    /// - A window already completely inside an active monitor is returned unchanged.
    pub fn rescue_window_rect(&self, rect: LogicalRect) -> LogicalRect {
        if self.count == 0 {
            return rect;
        }

        // First check if any monitor overlaps the window; pick max overlap area.
        let mut target: Option<Monitor> = None;
        let mut best_area = 0u64;
        let mut i = 0;
        while i < MAX_MONITORS {
            if let Some(m) = self.slots[i] {
                let area = rect.intersection_area(&m.logical_rect());
                if area > 0 {
                    let take = match target {
                        None => true,
                        Some(cur) => {
                            area > best_area
                                || (area == best_area && m.primary && !cur.primary)
                                || (area == best_area && m.primary == cur.primary && m.id < cur.id)
                        }
                    };
                    if take {
                        best_area = area;
                        target = Some(m);
                    }
                }
            }
            i += 1;
        }

        // If completely off-screen, pick the monitor closest to the window center.
        let mon = match target {
            Some(m) => m,
            None => {
                let (cx, cy) = rect.center();
                let mut best_m: Option<Monitor> = None;
                let mut best_d2 = u64::MAX;
                let mut j = 0;
                while j < MAX_MONITORS {
                    if let Some(m) = self.slots[j] {
                        let d2 = m.logical_rect().dist_sq_to_point(cx, cy);
                        let take = match best_m {
                            None => true,
                            Some(cur) => {
                                d2 < best_d2
                                    || (d2 == best_d2 && m.primary && !cur.primary)
                                    || (d2 == best_d2 && m.primary == cur.primary && m.id < cur.id)
                            }
                        };
                        if take {
                            best_d2 = d2;
                            best_m = Some(m);
                        }
                    }
                    j += 1;
                }
                match best_m {
                    Some(m) => m,
                    None => return rect,
                }
            }
        };

        let bounds = mon.logical_rect();
        let w = if rect.w > bounds.w { bounds.w } else { rect.w };
        let h = if rect.h > bounds.h { bounds.h } else { rect.h };
        let max_x = bounds.right().saturating_sub(w as i32);
        let max_y = bounds.bottom().saturating_sub(h as i32);
        let x = rect.x.clamp(bounds.x, max_x);
        let y = rect.y.clamp(bounds.y, max_y);
        LogicalRect::new(x, y, w, h)
    }

    /// Converts a global logical point `(gx, gy)` to monitor-local physical pixels on `id`.
    #[inline]
    pub fn to_physical(&self, id: MonitorId, gx: i32, gy: i32) -> Option<(i32, i32)> {
        self.get(id).map(|m| m.to_physical_point(gx, gy))
    }

    /// Converts a monitor-local physical pixel `(px, py)` on `id` to global logical coords.
    #[inline]
    pub fn to_logical(&self, id: MonitorId, px: i32, py: i32) -> Option<(i32, i32)> {
        self.get(id).map(|m| m.to_logical_point(px, py))
    }

    /// Highest refresh rate among currently connected monitors.
    pub fn max_refresh_rate(&self) -> Option<RefreshRate> {
        let mut best: Option<RefreshRate> = None;
        let mut i = 0;
        while i < MAX_MONITORS {
            if let Some(m) = self.slots[i] {
                best = Some(match best {
                    Some(b) if b > m.refresh => b,
                    _ => m.refresh,
                });
            }
            i += 1;
        }
        best
    }

    /// Lowest refresh rate among currently connected monitors.
    pub fn min_refresh_rate(&self) -> Option<RefreshRate> {
        let mut best: Option<RefreshRate> = None;
        let mut i = 0;
        while i < MAX_MONITORS {
            if let Some(m) = self.slots[i] {
                best = Some(match best {
                    Some(b) if b < m.refresh => b,
                    _ => m.refresh,
                });
            }
            i += 1;
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_pct_quarter_steps_exact_roundtrip_and_4k_presets() {
        // Every logical integer in -2048..=4096 must round-trip exactly for all 5 scales.
        for scale in ScalePct::ALL {
            for logical in -512..=4096 {
                let phys = scale.to_physical(logical);
                let back = scale.to_logical(phys);
                assert_eq!(
                    back, logical,
                    "round-trip failed for scale={scale:?}, logical={logical}, phys={phys}"
                );
            }
        }

        // Standard 4K / QHD / FHD panel logical sizes.
        assert_eq!(ScalePct::S150.to_logical_u32(3840), 2560);
        assert_eq!(ScalePct::S150.to_logical_u32(2160), 1440);
        assert_eq!(ScalePct::S150.to_physical_u32(2560), 3840);
        assert_eq!(ScalePct::S150.to_physical_u32(1440), 2160);

        assert_eq!(ScalePct::S200.to_logical_u32(3840), 1920);
        assert_eq!(ScalePct::S200.to_logical_u32(2160), 1080);

        assert_eq!(ScalePct::S125.to_logical_u32(2560), 2048);
        assert_eq!(ScalePct::S125.to_logical_u32(1440), 1152);
        assert_eq!(ScalePct::S125.to_physical_u32(2048), 2560);

        assert_eq!(ScalePct::S175.to_physical(4), 7);
        assert_eq!(ScalePct::S175.to_logical(7), 4);
        assert_eq!(ScalePct::S175.to_physical(-4), -7);
        assert_eq!(ScalePct::S175.to_logical(-7), -4);

        // Nearest snapping.
        assert_eq!(ScalePct::from_pct(150), Some(ScalePct::S150));
        assert_eq!(ScalePct::from_pct(133), None);
        assert_eq!(ScalePct::from_pct_nearest(110), ScalePct::S100);
        assert_eq!(ScalePct::from_pct_nearest(130), ScalePct::S125);
        assert_eq!(ScalePct::from_pct_nearest(155), ScalePct::S150);
        assert_eq!(ScalePct::from_pct_nearest(180), ScalePct::S175);
        assert_eq!(ScalePct::from_pct_nearest(250), ScalePct::S200);
    }

    #[test]
    fn refresh_rate_presets_and_intervals() {
        assert_eq!(RefreshRate::Hz60.frame_interval_us(), 16_666);
        assert_eq!(RefreshRate::Hz120.frame_interval_us(), 8_333);
        assert_eq!(RefreshRate::Hz165.frame_interval_us(), 6_060);
        assert_eq!(RefreshRate::Hz240.frame_interval_us(), 4_166);
        assert_eq!(RefreshRate::Hz360.frame_interval_us(), 2_777);

        for r in RefreshRate::ALL {
            assert_eq!(RefreshRate::from_hz(r.hz()), Some(r));
            assert!(r.frame_interval_ns() >= r.frame_interval_us() as u64 * 1000);
        }
        assert_eq!(RefreshRate::from_hz(75), None);
        assert_eq!(RefreshRate::from_hz_nearest(144), RefreshRate::Hz165);
        assert_eq!(RefreshRate::from_hz_nearest(300), RefreshRate::Hz360);
    }

    #[test]
    fn relative_arrangements_are_gap_free_and_origin_normalized() {
        let mut topo = MonitorTopology::new();
        // Primary: 4K @ 200% -> 1920x1080 logical, 120Hz
        topo.connect(1, 3840, 2160, ScalePct::S200, RefreshRate::Hz120, None)
            .unwrap();
        // LeftOf(1): 1280x720 @ 100%, 60Hz
        topo.connect(
            2,
            1280,
            720,
            ScalePct::S100,
            RefreshRate::Hz60,
            Some(RelativePlacement::new(Arrangement::LeftOf, 1)),
        )
        .unwrap();
        // Above(1): 2560x1440 @ 125% -> 2048x1152 logical, 165Hz
        topo.connect(
            3,
            2560,
            1440,
            ScalePct::S125,
            RefreshRate::Hz165,
            Some(RelativePlacement::new(Arrangement::Above, 1)),
        )
        .unwrap();
        // RightOf(1): 1920x1080 @ 100%, 240Hz
        topo.connect(
            4,
            1920,
            1080,
            ScalePct::S100,
            RefreshRate::Hz240,
            Some(RelativePlacement::new(Arrangement::RightOf, 1)),
        )
        .unwrap();

        // 5th monitor must fail cleanly with MaxMonitorsReached.
        assert_eq!(
            topo.connect(5, 1920, 1080, ScalePct::S100, RefreshRate::Hz60, None),
            Err(TopologyError::MaxMonitorsReached)
        );

        let r1 = topo.get(1).unwrap().logical_rect();
        let r2 = topo.get(2).unwrap().logical_rect();
        let r3 = topo.get(3).unwrap().logical_rect();
        let r4 = topo.get(4).unwrap().logical_rect();

        // Origin normalized: min_x == 0 (monitor 2), min_y == 0 (monitor 3).
        let bounds = topo.virtual_bounds();
        assert_eq!(bounds.x, 0);
        assert_eq!(bounds.y, 0);

        // Exact gap-free adjacency:
        assert_eq!(r2.x, 0);
        assert_eq!(r2.right(), r1.x);
        assert_eq!(r3.y, 0);
        assert_eq!(r3.bottom(), r1.y);
        assert_eq!(r4.x, r1.right());
        assert_eq!(r4.y, r1.y);

        // Zero pairwise overlap among all 4 non-mirrored monitors.
        let rects = [r1, r2, r3, r4];
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                assert!(
                    !rects[i].intersects(&rects[j]),
                    "monitors {} and {} overlapped: {:?} vs {:?}",
                    i + 1,
                    j + 1,
                    rects[i],
                    rects[j]
                );
            }
        }

        // Refresh rate summary.
        assert_eq!(topo.min_refresh_rate(), Some(RefreshRate::Hz60));
        assert_eq!(topo.max_refresh_rate(), Some(RefreshRate::Hz240));
    }

    #[test]
    fn mirror_arrangement_and_monitor_at_prefers_primary() {
        let mut topo = MonitorTopology::new();
        topo.connect(10, 1920, 1080, ScalePct::S100, RefreshRate::Hz120, None)
            .unwrap();
        topo.connect(
            20,
            3840,
            2160,
            ScalePct::S200,
            RefreshRate::Hz60,
            Some(RelativePlacement::new(Arrangement::Mirror, 10)),
        )
        .unwrap();
        topo.connect(
            30,
            1920,
            1080,
            ScalePct::S100,
            RefreshRate::Hz360,
            Some(RelativePlacement::new(Arrangement::Below, 10)),
        )
        .unwrap();

        let r10 = topo.get(10).unwrap().logical_rect();
        let r20 = topo.get(20).unwrap().logical_rect();
        let r30 = topo.get(30).unwrap().logical_rect();
        assert_eq!(r10, r20);
        assert_eq!(r30.x, 0);
        assert_eq!(r30.y, 1080);

        // Shared region returns primary (10), below region returns 30.
        assert_eq!(topo.monitor_at(500, 500), Some(10));
        assert_eq!(topo.monitor_at(500, 1200), Some(30));
        assert_eq!(topo.monitor_at(2000, 500), None);

        // Coordinate conversion on mirrored 4K@200% monitor.
        assert_eq!(topo.to_physical(20, 960, 540), Some((1920, 1080)));
        assert_eq!(topo.to_logical(20, 1920, 1080), Some((960, 540)));
    }

    #[test]
    fn clamp_pointer_avoids_dead_corner_traps_in_l_shaped_layout() {
        let mut topo = MonitorTopology::new();
        // Monitor 1: 1920x1080 at (0, 0)
        topo.connect(1, 1920, 1080, ScalePct::S100, RefreshRate::Hz165, None)
            .unwrap();
        // Monitor 2: 1280x720 RightOf(1) -> (1920, 0)..(3200, 720)
        topo.connect(
            2,
            1280,
            720,
            ScalePct::S100,
            RefreshRate::Hz60,
            Some(RelativePlacement::new(Arrangement::RightOf, 1)),
        )
        .unwrap();

        // Inside either monitor stays untouched.
        assert_eq!(topo.clamp_pointer(100, 900), (100, 900));
        assert_eq!(topo.clamp_pointer(2500, 400), (2500, 400));

        // Outer bounds clamp cleanly.
        assert_eq!(topo.clamp_pointer(-50, -20), (0, 0));
        assert_eq!(topo.clamp_pointer(5000, 300), (3199, 300));

        // Dead zone below Monitor 2 (x >= 1920, y >= 720):
        // Near Monitor 1's right edge -> slides cleanly along Monitor 1's right edge.
        let p_left = topo.clamp_pointer(1925, 900);
        assert_eq!(p_left, (1919, 900));
        assert_eq!(topo.monitor_at(p_left.0, p_left.1), Some(1));

        // Moving diagonally up-right past the concave corner -> crosses smoothly into Monitor 2!
        let p_cross = topo.clamp_pointer(1940, 725);
        assert_eq!(p_cross, (1940, 719));
        assert_eq!(topo.monitor_at(p_cross.0, p_cross.1), Some(2));

        // Every sampled point in an extended grid around the desktop must clamp inside a monitor.
        let mut y = -100;
        while y <= 1300 {
            let mut x = -100;
            while x <= 3400 {
                let (cx, cy) = topo.clamp_pointer(x, y);
                assert!(
                    topo.monitor_at(cx, cy).is_some(),
                    "clamped point ({cx}, {cy}) from ({x}, {y}) fell outside all monitors"
                );
                x += 137;
            }
            y += 113;
        }
    }

    #[test]
    fn hotplug_disconnect_primary_failover_and_window_rescue() {
        let mut topo = MonitorTopology::new();
        topo.connect(10, 1920, 1080, ScalePct::S100, RefreshRate::Hz120, None)
            .unwrap();
        topo.connect(
            5,
            2560,
            1440,
            ScalePct::S125, // 2048x1152 logical
            RefreshRate::Hz165,
            Some(RelativePlacement::new(Arrangement::RightOf, 10)),
        )
        .unwrap();
        topo.connect(
            8,
            1280,
            720,
            ScalePct::S100,
            RefreshRate::Hz60,
            Some(RelativePlacement::new(Arrangement::RightOf, 5)),
        )
        .unwrap();

        // A window living on monitor 8 (x = 1920 + 2048 = 3968).
        let win_on_8 = LogicalRect::new(4100, 100, 800, 600);
        assert_eq!(topo.rescue_window_rect(win_on_8), win_on_8);

        // Disconnect primary (10) -> deterministic failover to lowest remaining ID (5).
        let ev = topo.disconnect(10).unwrap();
        assert_eq!(ev.removed_id, 10);
        assert!(ev.primary_changed);
        assert_eq!(ev.new_primary, Some(5));
        assert_eq!(topo.primary_id(), Some(5));

        // Monitor 5 is now at (0, 0), Monitor 8 is still RightOf(5) at (2048, 0) with zero gap.
        assert_eq!(topo.get(5).unwrap().logical_rect(), LogicalRect::new(0, 0, 2048, 1152));
        assert_eq!(topo.get(8).unwrap().logical_rect(), LogicalRect::new(2048, 0, 1280, 720));

        // Now disconnect monitor 8 -> window that was on 8 (and oversized window) must be rescued onto 5.
        let ev2 = topo.disconnect(8).unwrap();
        assert!(!ev2.primary_changed);
        assert_eq!(ev2.new_primary, Some(5));

        let rescued = topo.rescue_window_rect(win_on_8);
        let mon5 = topo.get(5).unwrap().logical_rect();
        assert!(rescued.x >= mon5.x && rescued.right() <= mon5.right());
        assert!(rescued.y >= mon5.y && rescued.bottom() <= mon5.bottom());
        assert_eq!(rescued.w, 800);
        assert_eq!(rescued.h, 600);

        // Oversized window gets shrunk to fit target monitor.
        let huge = LogicalRect::new(-500, -500, 5000, 3000);
        let rescued_huge = topo.rescue_window_rect(huge);
        assert_eq!(rescued_huge, mon5);

        // Disconnect last monitor -> empty topology.
        let ev3 = topo.disconnect(5).unwrap();
        assert!(ev3.primary_changed);
        assert_eq!(ev3.new_primary, None);
        assert!(topo.is_empty());
        assert_eq!(topo.clamp_pointer(100, 100), (0, 0));
    }

    #[test]
    fn duplicate_rightof_conflict_and_scale_change_stay_gap_free() {
        let mut topo = MonitorTopology::new();
        topo.connect(1, 1920, 1080, ScalePct::S100, RefreshRate::Hz60, None)
            .unwrap();
        topo.connect(
            2,
            1920,
            1080,
            ScalePct::S100,
            RefreshRate::Hz120,
            Some(RelativePlacement::new(Arrangement::RightOf, 1)),
        )
        .unwrap();
        // Also requests RightOf(1): conflict resolver pushes it cleanly RightOf(2).
        topo.connect(
            3,
            1920,
            1080,
            ScalePct::S100,
            RefreshRate::Hz240,
            Some(RelativePlacement::new(Arrangement::RightOf, 1)),
        )
        .unwrap();

        assert_eq!(topo.get(1).unwrap().logical_rect().x, 0);
        assert_eq!(topo.get(2).unwrap().logical_rect().x, 1920);
        assert_eq!(topo.get(3).unwrap().logical_rect().x, 3840);

        // Change monitor 1 to 150% scale (1920 -> 1280 logical width): neighbors shift seamlessly.
        topo.set_scale(1, ScalePct::S150).unwrap();
        assert_eq!(topo.get(1).unwrap().logical_w(), 1280);
        assert_eq!(topo.get(2).unwrap().logical_rect().x, 1280);
        assert_eq!(topo.get(3).unwrap().logical_rect().x, 3200);
    }

    #[test]
    fn orphan_chain_reanchors_cleanly_on_middle_disconnect() {
        let mut topo = MonitorTopology::new();
        topo.connect(1, 1920, 1080, ScalePct::S100, RefreshRate::Hz60, None)
            .unwrap();
        topo.connect(
            2,
            1280,
            720,
            ScalePct::S100,
            RefreshRate::Hz60,
            Some(RelativePlacement::new(Arrangement::RightOf, 1)),
        )
        .unwrap();
        topo.connect(
            3,
            1280,
            720,
            ScalePct::S100,
            RefreshRate::Hz60,
            Some(RelativePlacement::new(Arrangement::RightOf, 2)),
        )
        .unwrap();

        // Remove middle monitor 2: monitor 3 must re-anchor RightOf(1) with zero gap.
        topo.disconnect(2).unwrap();
        let r1 = topo.get(1).unwrap().logical_rect();
        let r3 = topo.get(3).unwrap().logical_rect();
        assert_eq!(r1, LogicalRect::new(0, 0, 1920, 1080));
        assert_eq!(r3, LogicalRect::new(1920, 0, 1280, 720));
    }

    #[test]
    fn error_handling_rejects_invalid_inputs() {
        let mut topo = MonitorTopology::new();
        assert_eq!(
            topo.connect(1, 0, 1080, ScalePct::S100, RefreshRate::Hz60, None),
            Err(TopologyError::InvalidDimensions)
        );
        topo.connect(1, 1920, 1080, ScalePct::S100, RefreshRate::Hz60, None)
            .unwrap();
        assert_eq!(
            topo.connect(1, 1920, 1080, ScalePct::S100, RefreshRate::Hz60, None),
            Err(TopologyError::DuplicateMonitorId)
        );
        assert_eq!(
            topo.connect(
                2,
                1920,
                1080,
                ScalePct::S100,
                RefreshRate::Hz60,
                Some(RelativePlacement::new(Arrangement::RightOf, 99)),
            ),
            Err(TopologyError::InvalidAnchor)
        );
        assert_eq!(topo.disconnect(99), Err(TopologyError::MonitorNotFound));
        assert_eq!(
            topo.set_arrangement(1, Arrangement::LeftOf, 1, 0),
            Err(TopologyError::InvalidAnchor)
        );
    }
}
