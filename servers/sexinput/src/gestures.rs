// SPDX-License-Identifier: GPL-3.0-only
//! macOS-caliber trackpad gesture, inertial scroll, palm rejection, and pointer
//! acceleration engine (`#![no_std]`, zero heap, fixed-point integer math).
//!
//! Designed to run both inside `servers/sexinput` on `x86_64-sex.json` and
//! standalone under `rustc --edition=2021 --test` on the host.

/// Maximum simultaneous contacts tracked per touchpad frame.
pub const MAX_CONTACTS: usize = 5;

/// Fixed-point 1.0 in Q8 (256).
pub const Q8_ONE: i32 = 256;
/// Fixed-point 1.0 in Q12 (4096 = one full screen-width swipe).
pub const Q12_ONE: i32 = 4096;

/// Single normalized contact from a precision touchpad frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TouchContact {
    pub id: u8,
    pub x: i32,
    pub y: i32,
    /// Optional contact area (width * height in pad units); 0 when unreported.
    pub area: u16,
    pub down: bool,
}

/// Tuning parameters for the macOS-feel trackpad engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GestureConfig {
    /// Logical pad width and height in device units.
    pub extent_x: i32,
    pub extent_y: i32,
    /// Left/right edge margin percentage (0..=25) treated as palm rest zone.
    pub palm_edge_margin_pct: u8,
    /// Maximum contact area before a touch is rejected as a palm (0 = disabled).
    pub palm_max_area: u16,
    /// Milliseconds after a key press during which new touches are suppressed.
    pub typing_debounce_ms: u64,
    /// Exponential friction decay factor per tick in Q8 (e.g. 236/256 ≈ 0.922).
    pub inertia_friction_q8: u16,
    /// Minimum velocity magnitude (Q8 wheel-steps per tick) before coasting stops.
    pub inertia_min_vel_q8: i32,
    /// Coasting simulation step interval in milliseconds (8 ms ≈ 125 Hz).
    pub inertia_tick_ms: u64,
    /// Maximum ms between last scroll delta and finger-lift to trigger coasting.
    pub inertia_stale_ms: u64,
    /// 3-finger axis-lock hysteresis threshold in Q12 pad-width units.
    pub swipe_hysteresis_q12: i32,
    /// 3-finger distance threshold (Q12) to commit a Space / Overview swipe.
    pub swipe_commit_q12: i32,
    /// 3-finger release velocity (Q12/s) that commits a quick flick.
    pub swipe_commit_vel_q12_s: i32,
    /// 3-finger reverse velocity (Q12/s) that cancels an otherwise-committed swipe.
    pub swipe_cancel_vel_q12_s: i32,
    /// Pointer acceleration: speed (pixels/tick*16) below which precision gain applies.
    pub accel_low_speed: i32,
    /// Pointer acceleration: speed (pixels/tick*16) where maximum gain is reached.
    pub accel_high_speed: i32,
    /// Precision low-speed gain in Q8 (e.g. 160 ≈ 0.625x).
    pub accel_min_gain_q8: i32,
    /// Fast-travel high-speed gain in Q8 (e.g. 640 = 2.5x).
    pub accel_max_gain_q8: i32,
}

impl GestureConfig {
    /// Balanced macOS-like defaults scaled to the touchpad's `(extent_x, extent_y)`.
    pub const fn for_extent(extent_x: i32, extent_y: i32) -> Self {
        let ex = if extent_x > 64 { extent_x } else { 4096 };
        let ey = if extent_y > 64 { extent_y } else { 4096 };
        Self {
            extent_x: ex,
            extent_y: ey,
            palm_edge_margin_pct: 8,
            palm_max_area: 1200,
            typing_debounce_ms: 180,
            inertia_friction_q8: 236,
            inertia_min_vel_q8: 24,
            inertia_tick_ms: 8,
            inertia_stale_ms: 60,
            swipe_hysteresis_q12: 128,
            swipe_commit_q12: 1024,
            swipe_commit_vel_q12_s: 1600,
            swipe_cancel_vel_q12_s: 900,
            accel_low_speed: 24,
            accel_high_speed: 240,
            accel_min_gain_q8: 160,
            accel_max_gain_q8: 640,
        }
    }

    #[inline]
    pub const fn palm_edge_px(&self) -> i32 {
        (self.extent_x as i64 * self.palm_edge_margin_pct as i64 / 100) as i32
    }
}

/// Integer square root (`floor(sqrt(v))`), `no_std`-friendly.
#[inline]
pub fn isqrt(v: u64) -> u64 {
    if v < 2 {
        return v;
    }
    let mut x = v;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + v / x) / 2;
    }
    x
}

// ── Palm Rejection ────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default)]
struct TrackedContact {
    id: u8,
    active: bool,
    suppressed: bool,
}

/// Rejects palm contacts using contact area, left/right edge-zone landing,
/// and typing-debounce suppression.
#[derive(Clone, Copy, Debug)]
pub struct PalmFilter {
    last_key_ms: Option<u64>,
    tracked: [TrackedContact; MAX_CONTACTS],
}

impl PalmFilter {
    pub const fn new() -> Self {
        Self {
            last_key_ms: None,
            tracked: [TrackedContact {
                id: 0,
                active: false,
                suppressed: false,
            }; MAX_CONTACTS],
        }
    }

    /// Record a keyboard key press timestamp for typing-debounce suppression.
    pub fn note_key_press(&mut self, now_ms: u64) {
        self.last_key_ms = Some(now_ms);
    }

    /// True if `now_ms` falls within the typing-debounce suppression window.
    #[inline]
    pub fn in_typing_debounce(&self, now_ms: u64, cfg: &GestureConfig) -> bool {
        self.last_key_ms
            .is_some_and(|t| now_ms.saturating_sub(t) < cfg.typing_debounce_ms)
    }

    fn slot_mut(&mut self, id: u8) -> Option<&mut TrackedContact> {
        if let Some(idx) = self.tracked.iter().position(|t| t.active && t.id == id) {
            return Some(&mut self.tracked[idx]);
        }
        if let Some(idx) = self.tracked.iter().position(|t| !t.active) {
            self.tracked[idx] = TrackedContact {
                id,
                active: true,
                suppressed: false,
            };
            return Some(&mut self.tracked[idx]);
        }
        None
    }

    /// Filter `contacts` into `out`, returning the number of genuine finger contacts.
    ///
    /// Rules:
    /// 1. Any contact with `area > cfg.palm_max_area` (when `palm_max_area > 0`) is rejected.
    /// 2. A *new* contact that lands during `typing_debounce_ms` after a key press is suppressed
    ///    until lifted.
    /// 3. A *new* contact that lands in the left/right edge zone (`x < edge` or `x > extent_x - edge`)
    ///    is suppressed until lifted (unless it travels past `2 * edge` into the pad interior).
    /// 4. Contacts already active before typing started remain tracked so deliberate drags aren't broken.
    pub fn filter_frame(
        &mut self,
        contacts: &[TouchContact],
        now_ms: u64,
        cfg: &GestureConfig,
        out: &mut [TouchContact; MAX_CONTACTS],
    ) -> usize {
        // Retire tracked slots whose contact id is no longer down.
        for slot in &mut self.tracked {
            if slot.active && !contacts.iter().any(|c| c.down && c.id == slot.id) {
                slot.active = false;
                slot.suppressed = false;
            }
        }

        let edge = cfg.palm_edge_px();
        let interior_min = edge * 2;
        let interior_max = cfg.extent_x.saturating_sub(edge * 2);
        let typing = self.in_typing_debounce(now_ms, cfg);

        let mut kept = 0usize;
        for &c in contacts.iter().take(MAX_CONTACTS) {
            if !c.down {
                continue;
            }
            let area_palm = cfg.palm_max_area > 0 && c.area > cfg.palm_max_area;
            let in_edge = edge > 0 && (c.x < edge || c.x > cfg.extent_x.saturating_sub(edge));
            let in_deep_interior = c.x >= interior_min && c.x <= interior_max;

            let was_active = self.tracked.iter().any(|t| t.active && t.id == c.id);
            let suppressed = if let Some(slot) = self.slot_mut(c.id) {
                if !was_active {
                    // New contact landing.
                    slot.suppressed = area_palm || in_edge || typing;
                } else if area_palm {
                    // Contact bloomed into a palm.
                    slot.suppressed = true;
                } else if slot.suppressed && in_deep_interior && !typing {
                    // Edge contact deliberately moved well into the active area.
                    slot.suppressed = false;
                }
                slot.suppressed
            } else {
                area_palm || in_edge || typing
            };

            if !suppressed && kept < MAX_CONTACTS {
                out[kept] = c;
                kept += 1;
            }
        }
        kept
    }
}

// ── Pointer Acceleration Curve ────────────────────────────────────────

/// Smooth piecewise-quadratic pointer acceleration curve with sub-pixel remainder.
///
/// - Slow movement (`speed <= accel_low_speed`): precision gain (`accel_min_gain_q8`, < 1.0x).
/// - Medium movement: smooth quadratic ramp up to `accel_max_gain_q8`.
/// - Fast flick (`speed >= accel_high_speed`): high-speed travel (`accel_max_gain_q8`).
#[derive(Clone, Copy, Debug)]
pub struct PointerAccel {
    last_ms: Option<u64>,
    rem_x_q8: i32,
    rem_y_q8: i32,
}

impl PointerAccel {
    pub const fn new() -> Self {
        Self {
            last_ms: None,
            rem_x_q8: 0,
            rem_y_q8: 0,
        }
    }

    pub fn reset(&mut self) {
        self.last_ms = None;
        self.rem_x_q8 = 0;
        self.rem_y_q8 = 0;
    }

    /// Compute the Q8 gain multiplier for a given raw delta `(dx, dy)` over `dt_ms`.
    pub fn gain_q8(dx: i32, dy: i32, dt_ms: u64, cfg: &GestureConfig) -> i32 {
        let dt = dt_ms.clamp(1, 64) as i64;
        let dist2 = (dx as i64) * (dx as i64) + (dy as i64) * (dy as i64);
        let dist = isqrt(dist2 as u64) as i64;
        // Normalized speed in units of (pixels * 16) / ms, scaled by 8 ms nominal frame.
        // At 8 ms: speed == dist * 16.
        let speed = (dist * 128 / dt) as i32;

        let lo = cfg.accel_low_speed.max(1);
        let hi = cfg.accel_high_speed.max(lo + 1);
        let min_g = cfg.accel_min_gain_q8.max(32);
        let max_g = cfg.accel_max_gain_q8.max(min_g);

        if speed <= lo {
            min_g
        } else if speed >= hi {
            max_g
        } else {
            // Smooth quadratic interpolation t^2 in Q12 for gentle low-speed transition
            // and brisk high-speed lift.
            let span = (hi - lo) as i64;
            let num = (speed - lo) as i64;
            let t_q12 = (num * Q12_ONE as i64) / span;
            // Blend 35% linear + 65% quadratic for macOS-like curve responsiveness.
            let quad_q12 = (t_q12 * t_q12) / Q12_ONE as i64;
            let blend_q12 = (t_q12 * 35 + quad_q12 * 65) / 100;
            min_g + (((max_g - min_g) as i64 * blend_q12) / Q12_ONE as i64) as i32
        }
    }

    /// Apply the acceleration curve to `(dx, dy)` at `now_ms`, preserving sub-pixel remainders.
    pub fn apply(&mut self, dx: i32, dy: i32, now_ms: u64, cfg: &GestureConfig) -> (i32, i32) {
        let dt_ms = self
            .last_ms
            .map(|t| now_ms.saturating_sub(t).clamp(1, 64))
            .unwrap_or(8);
        self.last_ms = Some(now_ms);
        if dx == 0 && dy == 0 {
            return (0, 0);
        }
        let gain = Self::gain_q8(dx, dy, dt_ms, cfg);
        let sx = dx as i64 * gain as i64 + self.rem_x_q8 as i64;
        let sy = dy as i64 * gain as i64 + self.rem_y_q8 as i64;
        let ox = (sx / Q8_ONE as i64) as i32;
        let oy = (sy / Q8_ONE as i64) as i32;
        self.rem_x_q8 = (sx - ox as i64 * Q8_ONE as i64) as i32;
        self.rem_y_q8 = (sy - oy as i64 * Q8_ONE as i64) as i32;
        (ox, oy)
    }
}

// ── 2-Finger Inertial Scroll ──────────────────────────────────────────

/// 2-finger inertial scrolling with EWMA velocity estimation and exponential
/// friction decay. Stops immediately on finger-down or tap.
#[derive(Clone, Copy, Debug)]
pub struct InertialScroll {
    /// Estimated scroll velocity in Q8 wheel-steps per `inertia_tick_ms`.
    vel_q8: i32,
    /// Sub-step accumulator in Q8 wheel-steps while coasting.
    accum_q8: i32,
    /// Last timestamp a scroll delta arrived.
    last_scroll_ms: Option<u64>,
    /// Last timestamp a coasting tick was simulated.
    last_tick_ms: u64,
    /// True while fingers are lifted and inertial coasting is active.
    coasting: bool,
}

impl InertialScroll {
    pub const fn new() -> Self {
        Self {
            vel_q8: 0,
            accum_q8: 0,
            last_scroll_ms: None,
            last_tick_ms: 0,
            coasting: false,
        }
    }

    #[inline]
    pub const fn is_coasting(&self) -> bool {
        self.coasting
    }

    #[inline]
    pub const fn velocity_q8(&self) -> i32 {
        self.vel_q8
    }

    /// Immediately stop inertial coasting (called on finger-down or tap).
    pub fn cancel(&mut self) {
        self.vel_q8 = 0;
        self.accum_q8 = 0;
        self.last_scroll_ms = None;
        self.coasting = false;
    }

    /// Feed a live 2-finger scroll delta (in wheel steps) to update velocity estimate.
    pub fn on_scroll_delta(&mut self, steps: i32, now_ms: u64, cfg: &GestureConfig) {
        if steps == 0 {
            return;
        }
        self.coasting = false;
        self.accum_q8 = 0;
        let tick = cfg.inertia_tick_ms.max(1);
        let dt = self
            .last_scroll_ms
            .map(|t| now_ms.saturating_sub(t).clamp(1, 100))
            .unwrap_or(tick);
        // Instantaneous velocity in Q8 steps per `tick`.
        let inst_q8 = ((steps as i64 * Q8_ONE as i64 * tick as i64) / dt as i64)
            .clamp(-(32 * Q8_ONE) as i64, (32 * Q8_ONE) as i64) as i32;
        if self.last_scroll_ms.is_none() || (self.vel_q8 != 0 && (self.vel_q8 ^ inst_q8) < 0) {
            // First sample or direction reversal: snap directly to new direction.
            self.vel_q8 = inst_q8;
        } else {
            // EWMA smoothing: 3/8 previous + 5/8 instantaneous.
            self.vel_q8 = ((self.vel_q8 as i64 * 3 + inst_q8 as i64 * 5) / 8) as i32;
        }
        self.last_scroll_ms = Some(now_ms);
    }

    /// Called when fingers lift off the pad; begins coasting if recent velocity is high enough.
    pub fn on_fingers_lifted(&mut self, now_ms: u64, cfg: &GestureConfig) {
        let Some(last) = self.last_scroll_ms else {
            self.cancel();
            return;
        };
        if now_ms.saturating_sub(last) > cfg.inertia_stale_ms {
            self.cancel();
            return;
        }
        if self.vel_q8.abs() >= cfg.inertia_min_vel_q8 {
            self.coasting = true;
            self.last_tick_ms = now_ms;
            self.accum_q8 = 0;
        } else {
            self.cancel();
        }
    }

    /// Advance inertial coasting up to `now_ms`, emitting decayed wheel steps (`i8`).
    /// Returns `true` if still coasting.
    pub fn tick(&mut self, now_ms: u64, cfg: &GestureConfig, mut emit: impl FnMut(i8)) -> bool {
        if !self.coasting {
            return false;
        }
        let tick = cfg.inertia_tick_ms.max(1);
        let elapsed = now_ms.saturating_sub(self.last_tick_ms);
        if elapsed < tick {
            return true;
        }
        // Cap catch-up steps to avoid burst jumps after a long scheduling pause.
        let steps_to_run = (elapsed / tick).min(16);
        let friction = (cfg.inertia_friction_q8 as i64).clamp(128, 254);

        for _ in 0..steps_to_run {
            self.last_tick_ms = self.last_tick_ms.saturating_add(tick);
            self.vel_q8 = ((self.vel_q8 as i64 * friction) / Q8_ONE as i64) as i32;
            if self.vel_q8.abs() < cfg.inertia_min_vel_q8 {
                self.cancel();
                return false;
            }
            self.accum_q8 = self.accum_q8.saturating_add(self.vel_q8);
            let whole = self.accum_q8 / Q8_ONE;
            if whole != 0 {
                self.accum_q8 -= whole * Q8_ONE;
                emit(whole.clamp(-127, 127) as i8);
            }
        }
        self.coasting
    }

    /// Milliseconds until the next coasting tick is due, or `None` if not coasting.
    pub fn next_wait_ms(&self, now_ms: u64, cfg: &GestureConfig) -> Option<u64> {
        if !self.coasting {
            return None;
        }
        let due = self.last_tick_ms.saturating_add(cfg.inertia_tick_ms.max(1));
        Some(due.saturating_sub(now_ms).max(1))
    }
}

// ── 3-Finger Space & Overview Swipe ───────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwipeAxis {
    Undecided,
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwipeDir {
    Left,
    Right,
    Up,
    Down,
}

/// Output events from the 3-finger horizontal (Space) & vertical (Overview/Mission-Control)
/// swipe recognizer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwipeEvent {
    /// Continuous horizontal Space slide delta (`dx_q12`, `dt_ms`).
    HorizontalDelta { dx_q12: i32, dt_ms: u16 },
    /// Horizontal Space swipe committed on release.
    HorizontalCommit { dir: SwipeDir, vel_q12_s: i32 },
    /// Horizontal Space swipe cancelled (snaps back).
    HorizontalCancel { vel_q12_s: i32 },
    /// Continuous vertical Overview/Mission-Control slide delta (`dy_q12`, `dt_ms`).
    VerticalDelta { dy_q12: i32, dt_ms: u16 },
    /// Vertical Overview/Mission-Control swipe committed on release.
    VerticalCommit { dir: SwipeDir, vel_q12_s: i32 },
    /// Vertical Overview/Mission-Control swipe cancelled.
    VerticalCancel,
}

/// 3-finger swipe state machine with axis-lock hysteresis and distance + velocity
/// commit/cancel thresholds.
#[derive(Clone, Copy, Debug)]
pub struct ThreeFingerSwipe {
    active: bool,
    axis: SwipeAxis,
    last_centroid: Option<(i32, i32)>,
    last_ms: Option<u64>,
    total_x_q12: i32,
    total_y_q12: i32,
    vel_x_q12_s: i32,
    vel_y_q12_s: i32,
}

impl ThreeFingerSwipe {
    pub const fn new() -> Self {
        Self {
            active: false,
            axis: SwipeAxis::Undecided,
            last_centroid: None,
            last_ms: None,
            total_x_q12: 0,
            total_y_q12: 0,
            vel_x_q12_s: 0,
            vel_y_q12_s: 0,
        }
    }

    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    pub const fn axis(&self) -> SwipeAxis {
        self.axis
    }

    fn reset(&mut self) {
        self.active = false;
        self.axis = SwipeAxis::Undecided;
        self.last_centroid = None;
        self.last_ms = None;
        self.total_x_q12 = 0;
        self.total_y_q12 = 0;
        self.vel_x_q12_s = 0;
        self.vel_y_q12_s = 0;
    }

    /// Feed a frame of already palm-filtered contacts.
    ///
    /// When `contacts.len() >= 3`, tracks 3-finger horizontal/vertical swipes.
    /// When finger count drops below 3 while active, finalizes with commit or cancel.
    pub fn feed(
        &mut self,
        contacts: &[TouchContact],
        now_ms: u64,
        cfg: &GestureConfig,
        mut emit: impl FnMut(SwipeEvent),
    ) {
        if contacts.len() < 3 {
            if self.active {
                self.finish(now_ms, cfg, &mut emit);
            }
            return;
        }

        let n = contacts.len() as i32;
        let cx = contacts.iter().map(|c| c.x).sum::<i32>() / n;
        let cy = contacts.iter().map(|c| c.y).sum::<i32>() / n;

        if !self.active {
            self.active = true;
            self.axis = SwipeAxis::Undecided;
            self.last_centroid = Some((cx, cy));
            self.last_ms = Some(now_ms);
            self.total_x_q12 = 0;
            self.total_y_q12 = 0;
            self.vel_x_q12_s = 0;
            self.vel_y_q12_s = 0;
            return;
        }

        let Some((lx, ly)) = self.last_centroid else {
            self.last_centroid = Some((cx, cy));
            self.last_ms = Some(now_ms);
            return;
        };
        let dt_ms = self
            .last_ms
            .map(|t| now_ms.saturating_sub(t).clamp(1, 250))
            .unwrap_or(8);

        let dx_raw = cx - lx;
        let dy_raw = cy - ly;
        self.last_centroid = Some((cx, cy));
        self.last_ms = Some(now_ms);

        let dx_q12 = ((dx_raw as i64 * Q12_ONE as i64) / cfg.extent_x.max(64) as i64) as i32;
        let dy_q12 = ((dy_raw as i64 * Q12_ONE as i64) / cfg.extent_y.max(64) as i64) as i32;

        self.total_x_q12 = self.total_x_q12.saturating_add(dx_q12);
        self.total_y_q12 = self.total_y_q12.saturating_add(dy_q12);

        let inst_vx = ((dx_q12 as i64 * 1000) / dt_ms as i64)
            .clamp(-65_536, 65_536) as i32;
        let inst_vy = ((dy_q12 as i64 * 1000) / dt_ms as i64)
            .clamp(-65_536, 65_536) as i32;
        self.vel_x_q12_s = ((self.vel_x_q12_s as i64 * 3 + inst_vx as i64 * 5) / 8) as i32;
        self.vel_y_q12_s = ((self.vel_y_q12_s as i64 * 3 + inst_vy as i64 * 5) / 8) as i32;

        // Axis lock with hysteresis: require exceeding threshold AND 1.5x dominance.
        if self.axis == SwipeAxis::Undecided {
            let ax = self.total_x_q12.abs();
            let ay = self.total_y_q12.abs();
            let h = cfg.swipe_hysteresis_q12.max(1);
            if ax >= h && ax * 2 >= ay * 3 {
                self.axis = SwipeAxis::Horizontal;
                emit(SwipeEvent::HorizontalDelta {
                    dx_q12: self.total_x_q12,
                    dt_ms: dt_ms as u16,
                });
                return;
            } else if ay >= h && ay * 2 >= ax * 3 {
                self.axis = SwipeAxis::Vertical;
                emit(SwipeEvent::VerticalDelta {
                    dy_q12: self.total_y_q12,
                    dt_ms: dt_ms as u16,
                });
                return;
            }
            return;
        }

        match self.axis {
            SwipeAxis::Horizontal => {
                if dx_q12 != 0 {
                    emit(SwipeEvent::HorizontalDelta {
                        dx_q12,
                        dt_ms: dt_ms as u16,
                    });
                }
            }
            SwipeAxis::Vertical => {
                if dy_q12 != 0 {
                    emit(SwipeEvent::VerticalDelta {
                        dy_q12,
                        dt_ms: dt_ms as u16,
                    });
                }
            }
            SwipeAxis::Undecided => {}
        }
    }

    fn finish(&mut self, now_ms: u64, cfg: &GestureConfig, emit: &mut impl FnMut(SwipeEvent)) {
        let stale = self
            .last_ms
            .is_some_and(|t| now_ms.saturating_sub(t) >= cfg.inertia_stale_ms);

        match self.axis {
            SwipeAxis::Horizontal => {
                let vel = if stale { 0 } else { self.vel_x_q12_s };
                let total = self.total_x_q12;
                let reversed = total != 0
                    && (vel ^ total) < 0
                    && vel.abs() >= cfg.swipe_cancel_vel_q12_s;
                let distance_ok = total.abs() >= cfg.swipe_commit_q12;
                let flick_ok = vel.abs() >= cfg.swipe_commit_vel_q12_s
                    && (total == 0 || (vel ^ total) >= 0);

                if !reversed && (distance_ok || flick_ok) {
                    let sign = if total != 0 { total } else { vel };
                    let dir = if sign < 0 {
                        SwipeDir::Left
                    } else {
                        SwipeDir::Right
                    };
                    emit(SwipeEvent::HorizontalCommit {
                        dir,
                        vel_q12_s: vel,
                    });
                } else {
                    emit(SwipeEvent::HorizontalCancel { vel_q12_s: vel });
                }
            }
            SwipeAxis::Vertical => {
                let vel = if stale { 0 } else { self.vel_y_q12_s };
                let total = self.total_y_q12;
                let reversed = total != 0
                    && (vel ^ total) < 0
                    && vel.abs() >= cfg.swipe_cancel_vel_q12_s;
                let distance_ok = total.abs() >= cfg.swipe_commit_q12;
                let flick_ok = vel.abs() >= cfg.swipe_commit_vel_q12_s
                    && (total == 0 || (vel ^ total) >= 0);

                if !reversed && (distance_ok || flick_ok) {
                    let sign = if total != 0 { total } else { vel };
                    // Touchpad Y increases downward: negative Y = swipe up (Overview).
                    let dir = if sign < 0 {
                        SwipeDir::Up
                    } else {
                        SwipeDir::Down
                    };
                    emit(SwipeEvent::VerticalCommit {
                        dir,
                        vel_q12_s: vel,
                    });
                } else {
                    emit(SwipeEvent::VerticalCancel);
                }
            }
            SwipeAxis::Undecided => {}
        }

        self.reset();
    }
}

// ── Composed Engine ───────────────────────────────────────────────────

/// Combined macOS-feel trackpad engine wired into `servers/sexinput/src/touchpad.rs`.
#[derive(Clone, Copy, Debug)]
pub struct TrackpadEngine {
    pub config: GestureConfig,
    pub palm: PalmFilter,
    pub accel: PointerAccel,
    pub inertia: InertialScroll,
    pub swipe: ThreeFingerSwipe,
    prev_fingers: usize,
}

impl TrackpadEngine {
    pub const fn new(extent_x: i32, extent_y: i32) -> Self {
        Self {
            config: GestureConfig::for_extent(extent_x, extent_y),
            palm: PalmFilter::new(),
            accel: PointerAccel::new(),
            inertia: InertialScroll::new(),
            swipe: ThreeFingerSwipe::new(),
            prev_fingers: 0,
        }
    }

    pub fn note_key_press(&mut self, now_ms: u64) {
        self.palm.note_key_press(now_ms);
    }

    pub fn filter_palm(
        &mut self,
        contacts: &[TouchContact],
        now_ms: u64,
        out: &mut [TouchContact; MAX_CONTACTS],
    ) -> usize {
        let kept = self.palm.filter_frame(contacts, now_ms, &self.config, out);
        // Any finger touching down cancels inertial scrolling cleanly.
        if self.prev_fingers == 0 && kept > 0 {
            self.inertia.cancel();
            self.accel.reset();
        } else if self.prev_fingers > 0 && kept == 0 {
            self.inertia.on_fingers_lifted(now_ms, &self.config);
        }
        self.prev_fingers = kept;
        kept
    }

    pub fn on_scroll(&mut self, steps: i32, now_ms: u64) {
        self.inertia.on_scroll_delta(steps, now_ms, &self.config);
    }

    pub fn tick_inertia(&mut self, now_ms: u64, emit: impl FnMut(i8)) -> bool {
        self.inertia.tick(now_ms, &self.config, emit)
    }

    pub fn accel_pointer(&mut self, dx: i32, dy: i32, now_ms: u64) -> (i32, i32) {
        self.accel.apply(dx, dy, now_ms, &self.config)
    }

    pub fn feed_three_finger(
        &mut self,
        filtered: &[TouchContact],
        now_ms: u64,
        emit: impl FnMut(SwipeEvent),
    ) {
        self.swipe.feed(filtered, now_ms, &self.config, emit);
    }

    #[inline]
    pub fn next_inertia_wait(&self, now_ms: u64) -> Option<u64> {
        self.inertia.next_wait_ms(now_ms, &self.config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> GestureConfig {
        GestureConfig::for_extent(4000, 3000)
    }

    fn contact(id: u8, x: i32, y: i32) -> TouchContact {
        TouchContact {
            id,
            x,
            y,
            area: 100,
            down: true,
        }
    }

    #[test]
    fn inertial_scroll_coasts_with_exponential_decay_and_stops_cleanly() {
        let c = cfg();
        let mut scroll = InertialScroll::new();
        // Rapid 2-finger flick: 4 steps every 8 ms.
        for i in 0..5u64 {
            scroll.on_scroll_delta(4, 100 + i * 8, &c);
        }
        assert!(!scroll.is_coasting());
        let peak_vel = scroll.velocity_q8();
        assert!(peak_vel >= 3 * Q8_ONE, "expected high vel, got {peak_vel}");

        scroll.on_fingers_lifted(140, &c);
        assert!(scroll.is_coasting());

        let mut emitted = [0i8; 256];
        let mut count = 0usize;
        let mut prev_vel = scroll.velocity_q8();
        let mut t = 140u64;
        for _ in 0..200 {
            t += 8;
            let active = scroll.tick(t, &c, |s| {
                if count < emitted.len() {
                    emitted[count] = s;
                    count += 1;
                }
            });
            let cur_vel = scroll.velocity_q8();
            assert!(cur_vel <= prev_vel, "velocity must decay monotonically");
            prev_vel = cur_vel;
            if !active {
                break;
            }
        }
        assert!(!scroll.is_coasting(), "inertia must eventually stop cleanly");
        assert!(count > 5, "expected multiple coasting steps, got {count}");
        assert!(emitted[..count].iter().all(|&s| s > 0));
    }

    #[test]
    fn inertial_scroll_stops_immediately_on_finger_down() {
        let mut eng = TrackpadEngine::new(4000, 3000);
        let mut out = [TouchContact::default(); MAX_CONTACTS];
        // Two fingers down and scrolling.
        let two = [contact(0, 1800, 1500), contact(1, 2200, 1500)];
        assert_eq!(eng.filter_palm(&two, 100, &mut out), 2);
        eng.on_scroll(-5, 108);
        eng.on_scroll(-5, 116);
        // Lift fingers -> starts coasting.
        assert_eq!(eng.filter_palm(&[], 124, &mut out), 0);
        assert!(eng.inertia.is_coasting());

        // One tick emits coasting scroll.
        let mut got = 0i32;
        assert!(eng.tick_inertia(132, |s| got += s as i32));
        assert!(got < 0);

        // Touch down one finger -> stops coasting immediately.
        let tap = [contact(2, 2000, 1500)];
        assert_eq!(eng.filter_palm(&tap, 136, &mut out), 1);
        assert!(!eng.inertia.is_coasting());
        let mut after_tap = 0i32;
        assert!(!eng.tick_inertia(144, |s| after_tap += s as i32));
        assert_eq!(after_tap, 0);
    }

    #[test]
    fn inertial_scroll_does_not_coast_when_fingers_paused_before_lift() {
        let c = cfg();
        let mut scroll = InertialScroll::new();
        scroll.on_scroll_delta(4, 100, &c);
        // Hold fingers still for 100 ms (> inertia_stale_ms) before lifting.
        scroll.on_fingers_lifted(200, &c);
        assert!(!scroll.is_coasting());
    }

    #[test]
    fn three_finger_horizontal_swipe_locks_axis_and_commits() {
        let c = cfg();
        let mut swipe = ThreeFingerSwipe::new();
        let mut events = [None; 32];
        let mut n = 0usize;
        let mut push = |e: SwipeEvent| {
            if n < events.len() {
                events[n] = Some(e);
                n += 1;
            }
        };

        // Start 3 fingers at x=2000, slide left by 1200 units (> 25% of 4000).
        for step in 0..=6 {
            let x = 2000 - step * 200;
            let cs = [
                contact(0, x - 100, 1500),
                contact(1, x, 1500),
                contact(2, x + 100, 1500),
            ];
            swipe.feed(&cs, 1000 + step as u64 * 10, &c, &mut push);
        }
        assert_eq!(swipe.axis(), SwipeAxis::Horizontal);
        // Lift fingers -> commits Left.
        swipe.feed(&[], 1070, &c, &mut push);
        assert!(!swipe.is_active());
        assert!(events[..n]
            .iter()
            .any(|e| matches!(e, Some(SwipeEvent::HorizontalDelta { dx_q12, .. }) if *dx_q12 < 0)));
        assert!(matches!(
            events[n - 1],
            Some(SwipeEvent::HorizontalCommit {
                dir: SwipeDir::Left,
                ..
            })
        ));
    }

    #[test]
    fn three_finger_horizontal_swipe_cancels_when_below_threshold_or_reversed() {
        let c = cfg();
        let mut swipe = ThreeFingerSwipe::new();
        let mut last = None;

        // Small horizontal drag (300/4000 = 307 Q12 < 1024) then pause & lift -> cancel.
        for step in 0..=3 {
            let x = 2000 + step * 100;
            let cs = [
                contact(0, x - 100, 1500),
                contact(1, x, 1500),
                contact(2, x + 100, 1500),
            ];
            swipe.feed(&cs, 100 + step as u64 * 20, &c, |e| last = Some(e));
        }
        swipe.feed(&[], 300, &c, |e| last = Some(e));
        assert!(matches!(last, Some(SwipeEvent::HorizontalCancel { .. })));

        // Drag past commit distance, then flick back sharply -> cancel.
        last = None;
        for step in 0..=6 {
            let x = 2000 + step * 200;
            let cs = [
                contact(0, x - 100, 1500),
                contact(1, x, 1500),
                contact(2, x + 100, 1500),
            ];
            swipe.feed(&cs, 500 + step as u64 * 10, &c, |e| last = Some(e));
        }
        // Sharp reverse flick right before lift.
        let rev = [
            contact(0, 2900, 1500),
            contact(1, 3000, 1500),
            contact(2, 3100, 1500),
        ];
        swipe.feed(&rev, 570, &c, |e| last = Some(e));
        swipe.feed(&[], 575, &c, |e| last = Some(e));
        assert!(matches!(last, Some(SwipeEvent::HorizontalCancel { .. })));
    }

    #[test]
    fn three_finger_vertical_swipe_triggers_overview_up_and_down() {
        let c = cfg();
        let mut swipe = ThreeFingerSwipe::new();
        let mut last = None;

        // Swipe up (decreasing Y) for Overview/Mission Control.
        for step in 0..=5 {
            let y = 2000 - step * 200;
            let cs = [
                contact(0, 1800, y),
                contact(1, 2000, y),
                contact(2, 2200, y),
            ];
            swipe.feed(&cs, 100 + step as u64 * 10, &c, |e| last = Some(e));
        }
        assert_eq!(swipe.axis(), SwipeAxis::Vertical);
        swipe.feed(&[], 160, &c, |e| last = Some(e));
        assert!(matches!(
            last,
            Some(SwipeEvent::VerticalCommit {
                dir: SwipeDir::Up,
                ..
            })
        ));
    }

    #[test]
    fn palm_rejection_filters_area_edge_zone_and_typing_debounce() {
        let c = cfg();
        let mut palm = PalmFilter::new();
        let mut out = [TouchContact::default(); MAX_CONTACTS];

        // 1. Large contact area rejected.
        let big_palm = [TouchContact {
            id: 1,
            x: 2000,
            y: 1500,
            area: 2000,
            down: true,
        }];
        assert_eq!(palm.filter_frame(&big_palm, 100, &c, &mut out), 0);

        // 2. Contact landing in left edge zone (< 8% of 4000 = 320) rejected,
        //    while genuine center finger passes through.
        let mixed = [contact(2, 100, 1500), contact(3, 2000, 1500)];
        assert_eq!(palm.filter_frame(&mixed, 200, &c, &mut out), 1);
        assert_eq!(out[0].id, 3);

        // 3. Typing debounce rejects new touches within 180 ms of key press,
        //    but allows touches after debounce expires.
        palm.note_key_press(500);
        let new_touch = [contact(4, 2000, 1500)];
        assert_eq!(palm.filter_frame(&new_touch, 550, &c, &mut out), 0);
        // Lift and touch down again after debounce window.
        assert_eq!(palm.filter_frame(&[], 700, &c, &mut out), 0);
        assert_eq!(palm.filter_frame(&new_touch, 720, &c, &mut out), 1);
        assert_eq!(out[0].id, 4);
    }

    #[test]
    fn pointer_acceleration_curve_gives_precision_low_and_fast_high() {
        let c = cfg();
        let low_gain = PointerAccel::gain_q8(1, 0, 8, &c);
        let mid_gain = PointerAccel::gain_q8(8, 0, 8, &c);
        let high_gain = PointerAccel::gain_q8(24, 0, 8, &c);
        assert_eq!(low_gain, c.accel_min_gain_q8);
        assert!(mid_gain > low_gain && mid_gain < high_gain);
        assert_eq!(high_gain, c.accel_max_gain_q8);

        // Sub-pixel remainder accumulation: repeated 1px slow moves don't vanish.
        let mut acc = PointerAccel::new();
        let mut total_x = 0;
        for i in 0..8u64 {
            let (ox, _) = acc.apply(1, 0, 100 + i * 8, &c);
            total_x += ox;
        }
        // 8 * (160/256) = 5 pixels total.
        assert_eq!(total_x, 5);
    }
}
