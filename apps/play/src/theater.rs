// SPDX-License-Identifier: GPL-3.0-only
//! Qupid Theater Mode controller.
//!
//! Pure `#![no_std]` state machine (zero heap allocations) managing:
//! - OSD auto-hide timer (`OSD_HIDE_MS = 2_500`, stays visible while paused or hovered)
//! - `SkipSegment` (`Intro | Recap | Credits`) automatic prompt & 1-key skip action
//! - Subtitle sync fine-tuning (`sub_delay_ms`, ±50 ms steps clamped to ±10_000 ms)
//! - Playback speed step table (`0.50x`..`2.00x` in both permille and Q8 fixed-point)
//! - Picture-in-Picture (`PipCorner`, 16:9 rect clamped within screen bounds)
//!
//! Compiles into Qupid (`x86_64-sex-app.json`) and is directly host-testable
//! via `rustc --test --edition 2021 apps/play/src/theater.rs`.

#![allow(dead_code)]

/// Idle timeout (2.5 seconds) before the theater OSD hides during active playback.
pub const OSD_HIDE_MS: u64 = 2_500;

/// Maximum number of skip segments tracked per media item.
pub const MAX_SKIP_SEGMENTS: usize = 16;

/// Subtitle sync nudge increment (±50 ms per key press).
pub const SUB_DELAY_STEP_MS: i32 = 50;

/// Minimum allowed subtitle sync offset (-10 seconds).
pub const SUB_DELAY_MIN_MS: i32 = -10_000;

/// Maximum allowed subtitle sync offset (+10 seconds).
pub const SUB_DELAY_MAX_MS: i32 = 10_000;

/// Default index into [`SPEED_STEPS`] (`1.00x`).
pub const DEFAULT_SPEED_INDEX: usize = 2;

/// Default Picture-in-Picture margin from screen edges in pixels.
pub const PIP_DEFAULT_MARGIN: u32 = 24;

/// Minimum Picture-in-Picture width in pixels when screen space permits.
pub const PIP_MIN_WIDTH: u32 = 160;

/// Default Picture-in-Picture width in pixels (480x270 = exact 16:9).
pub const PIP_DEFAULT_WIDTH: u32 = 480;

/// Classification of a skippable timeline segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipKind {
    Intro,
    Recap,
    Credits,
}

impl SkipKind {
    /// Human-readable 1-key prompt label shown on the theater OSD.
    pub const fn label(self) -> &'static str {
        match self {
            SkipKind::Intro => "Skip intro",
            SkipKind::Recap => "Skip recap",
            SkipKind::Credits => "Skip credits",
        }
    }
}

/// A half-open timeline interval `[start_ms, end_ms)` eligible for 1-key skip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkipSegment {
    pub kind: SkipKind,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl SkipSegment {
    pub const fn new(kind: SkipKind, start_ms: u64, end_ms: u64) -> Self {
        Self {
            kind,
            start_ms,
            end_ms,
        }
    }

    pub const fn is_valid(&self) -> bool {
        self.end_ms > self.start_ms
    }

    pub const fn contains(&self, pos_ms: u64) -> bool {
        self.is_valid() && pos_ms >= self.start_ms && pos_ms < self.end_ms
    }

    pub const fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// A discrete playback speed entry represented in both permille (`1000 = 1.00x`)
/// and Q8 fixed-point (`256 = 1.00x`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeedStep {
    pub permille: u16,
    pub q8: u16,
    pub label: &'static str,
}

/// Canonical Qupid playback speed step table (`0.50x` through `2.00x`).
pub const SPEED_STEPS: [SpeedStep; 7] = [
    SpeedStep {
        permille: 500,
        q8: 128,
        label: "0.50x",
    },
    SpeedStep {
        permille: 750,
        q8: 192,
        label: "0.75x",
    },
    SpeedStep {
        permille: 1_000,
        q8: 256,
        label: "1.00x",
    },
    SpeedStep {
        permille: 1_250,
        q8: 320,
        label: "1.25x",
    },
    SpeedStep {
        permille: 1_500,
        q8: 384,
        label: "1.50x",
    },
    SpeedStep {
        permille: 1_750,
        q8: 448,
        label: "1.75x",
    },
    SpeedStep {
        permille: 2_000,
        q8: 512,
        label: "2.00x",
    },
];

/// Anchor corner for Qupid Picture-in-Picture mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl PipCorner {
    /// Cycles clockwise: TopLeft -> TopRight -> BottomRight -> BottomLeft -> TopLeft.
    pub const fn next_clockwise(self) -> Self {
        match self {
            PipCorner::TopLeft => PipCorner::TopRight,
            PipCorner::TopRight => PipCorner::BottomRight,
            PipCorner::BottomRight => PipCorner::BottomLeft,
            PipCorner::BottomLeft => PipCorner::TopLeft,
        }
    }
}

/// Clamped 16:9 Picture-in-Picture window rectangle in screen coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Pure `#![no_std]` Theater Mode state controller for Qupid.
#[derive(Clone, Copy, Debug)]
pub struct TheaterController {
    osd_visible: bool,
    osd_last_activity_ms: u64,
    paused: bool,
    osd_hovered: bool,
    segments: [Option<SkipSegment>; MAX_SKIP_SEGMENTS],
    segment_count: usize,
    dismissed_mask: u16,
    sub_delay_ms: i32,
    speed_index: usize,
    pip_active: bool,
    pip_corner: PipCorner,
    pip_width: u32,
    pip_margin: u32,
}

impl Default for TheaterController {
    fn default() -> Self {
        Self::new()
    }
}

impl TheaterController {
    /// Creates a new Theater Mode controller with default settings (`1.00x`,
    /// `0 ms` subtitle delay, OSD visible, BottomRight PiP).
    pub const fn new() -> Self {
        Self {
            osd_visible: true,
            osd_last_activity_ms: 0,
            paused: false,
            osd_hovered: false,
            segments: [None; MAX_SKIP_SEGMENTS],
            segment_count: 0,
            dismissed_mask: 0,
            sub_delay_ms: 0,
            speed_index: DEFAULT_SPEED_INDEX,
            pip_active: false,
            pip_corner: PipCorner::BottomRight,
            pip_width: PIP_DEFAULT_WIDTH,
            pip_margin: PIP_DEFAULT_MARGIN,
        }
    }

    // -------------------------------------------------------------------------
    // OSD auto-hide timer
    // -------------------------------------------------------------------------

    /// Records pointer or keyboard interaction, revealing the OSD and resetting
    /// the auto-hide countdown.
    pub fn note_activity(&mut self, now_ms: u64) {
        self.osd_visible = true;
        self.osd_last_activity_ms = now_ms;
    }

    /// Updates pause state. While paused, the OSD stays visible indefinitely;
    /// resuming playback restarts the `OSD_HIDE_MS` countdown from `now_ms`.
    pub fn set_paused(&mut self, paused: bool, now_ms: u64) {
        self.paused = paused;
        if paused {
            self.osd_visible = true;
        } else {
            self.osd_last_activity_ms = now_ms;
        }
    }

    /// Updates whether the pointer is hovering over the OSD controls. While
    /// hovered, the OSD never hides; leaving hover restarts the countdown.
    pub fn set_osd_hovered(&mut self, hovered: bool, now_ms: u64) {
        self.osd_hovered = hovered;
        if hovered {
            self.osd_visible = true;
        } else {
            self.osd_last_activity_ms = now_ms;
        }
    }

    /// Advances the OSD timer to `now_ms` and returns whether the OSD should
    /// currently be rendered.
    pub fn tick_osd(&mut self, now_ms: u64) -> bool {
        if self.paused || self.osd_hovered {
            self.osd_visible = true;
            return true;
        }
        if self.osd_visible && now_ms.saturating_sub(self.osd_last_activity_ms) >= OSD_HIDE_MS {
            self.osd_visible = false;
        }
        self.osd_visible
    }

    pub const fn is_osd_visible(&self) -> bool {
        self.osd_visible
    }

    pub const fn is_paused(&self) -> bool {
        self.paused
    }

    pub const fn is_osd_hovered(&self) -> bool {
        self.osd_hovered
    }

    // -------------------------------------------------------------------------
    // SkipSegment prompt & 1-key skip action
    // -------------------------------------------------------------------------

    /// Clears all skip segments and dismissal flags (e.g. when switching titles).
    pub fn clear_segments(&mut self) {
        self.segments = [None; MAX_SKIP_SEGMENTS];
        self.segment_count = 0;
        self.dismissed_mask = 0;
    }

    /// Adds a validated skip segment (`end_ms > start_ms`), keeping the list
    /// sorted by `start_ms`. Returns `false` if invalid or capacity is full.
    pub fn add_skip_segment(&mut self, seg: SkipSegment) -> bool {
        if !seg.is_valid() || self.segment_count >= MAX_SKIP_SEGMENTS {
            return false;
        }
        let mut insert_at = self.segment_count;
        let mut i = 0;
        while i < self.segment_count {
            if let Some(existing) = self.segments[i] {
                if seg.start_ms < existing.start_ms {
                    insert_at = i;
                    break;
                }
            }
            i += 1;
        }
        let mut j = self.segment_count;
        while j > insert_at {
            self.segments[j] = self.segments[j - 1];
            j -= 1;
        }
        self.segments[insert_at] = Some(seg);
        self.segment_count += 1;
        // Shift dismissed bits above insert_at so existing dismissals stay aligned.
        let low_mask = if insert_at == 0 {
            0
        } else {
            (1u16 << insert_at) - 1
        };
        let high_bits = (self.dismissed_mask & !low_mask) << 1;
        self.dismissed_mask = (self.dismissed_mask & low_mask) | high_bits;
        true
    }

    /// Replaces the skip segment table from a slice.
    pub fn set_skip_segments(&mut self, segs: &[SkipSegment]) {
        self.clear_segments();
        for &seg in segs {
            if !self.add_skip_segment(seg) {
                if self.segment_count >= MAX_SKIP_SEGMENTS {
                    break;
                }
            }
        }
    }

    pub const fn segment_count(&self) -> usize {
        self.segment_count
    }

    /// Returns the currently active, non-dismissed skip segment prompt at `pos_ms`.
    pub fn active_skip_prompt(&self, pos_ms: u64) -> Option<SkipSegment> {
        let mut i = 0;
        while i < self.segment_count {
            let dismissed = (self.dismissed_mask & (1u16 << i)) != 0;
            if !dismissed {
                if let Some(seg) = self.segments[i] {
                    if seg.contains(pos_ms) {
                        return Some(seg);
                    }
                }
            }
            i += 1;
        }
        None
    }

    /// Dismisses the currently active skip prompt at `pos_ms` without seeking.
    pub fn dismiss_active_skip(&mut self, pos_ms: u64) -> bool {
        let mut i = 0;
        while i < self.segment_count {
            let dismissed = (self.dismissed_mask & (1u16 << i)) != 0;
            if !dismissed {
                if let Some(seg) = self.segments[i] {
                    if seg.contains(pos_ms) {
                        self.dismissed_mask |= 1u16 << i;
                        return true;
                    }
                }
            }
            i += 1;
        }
        false
    }

    /// Executes the 1-key skip action at `pos_ms`, returning the target seek
    /// timestamp (`seg.end_ms`) if an active skip prompt is visible.
    pub fn trigger_skip(&mut self, pos_ms: u64) -> Option<u64> {
        let mut i = 0;
        while i < self.segment_count {
            let dismissed = (self.dismissed_mask & (1u16 << i)) != 0;
            if !dismissed {
                if let Some(seg) = self.segments[i] {
                    if seg.contains(pos_ms) {
                        self.dismissed_mask |= 1u16 << i;
                        return Some(seg.end_ms);
                    }
                }
            }
            i += 1;
        }
        None
    }

    /// Resets dismissed prompt flags (for example after a manual rewind).
    pub fn reset_skip_dismissals(&mut self) {
        self.dismissed_mask = 0;
    }

    // -------------------------------------------------------------------------
    // Subtitle sync fine-tuning (±50 ms steps, clamped to ±10_000 ms)
    // -------------------------------------------------------------------------

    pub const fn sub_delay_ms(&self) -> i32 {
        self.sub_delay_ms
    }

    /// Sets the subtitle delay directly, clamping to `[-10_000, +10_000]` ms.
    pub fn set_sub_delay_ms(&mut self, delay_ms: i32) -> i32 {
        self.sub_delay_ms = delay_ms.clamp(SUB_DELAY_MIN_MS, SUB_DELAY_MAX_MS);
        self.sub_delay_ms
    }

    /// Adjusts subtitle delay by `steps * 50 ms`, clamped to `±10_000 ms`.
    pub fn nudge_sub_delay(&mut self, steps: i32) -> i32 {
        let delta = steps.saturating_mul(SUB_DELAY_STEP_MS);
        let next = self.sub_delay_ms.saturating_add(delta);
        self.set_sub_delay_ms(next)
    }

    /// Shifts subtitles 50 ms earlier (`-50 ms`).
    pub fn step_sub_earlier(&mut self) -> i32 {
        self.nudge_sub_delay(-1)
    }

    /// Shifts subtitles 50 ms later (`+50 ms`).
    pub fn step_sub_later(&mut self) -> i32 {
        self.nudge_sub_delay(1)
    }

    /// Resets subtitle sync delay back to `0 ms`.
    pub fn reset_sub_delay(&mut self) -> i32 {
        self.sub_delay_ms = 0;
        0
    }

    /// Translates the current media playback timestamp into the cue lookup
    /// timestamp accounting for `sub_delay_ms` (positive delay shows cues later).
    pub fn subtitle_lookup_ms(&self, media_pts_ms: u64) -> u64 {
        let adjusted = (media_pts_ms as i128) - (self.sub_delay_ms as i128);
        if adjusted <= 0 {
            0
        } else if adjusted > u64::MAX as i128 {
            u64::MAX
        } else {
            adjusted as u64
        }
    }

    // -------------------------------------------------------------------------
    // Playback speed step table (0.50x .. 2.00x in Q8 / permille)
    // -------------------------------------------------------------------------

    pub const fn speed_index(&self) -> usize {
        self.speed_index
    }

    pub const fn speed_step(&self) -> SpeedStep {
        SPEED_STEPS[self.speed_index]
    }

    pub const fn speed_permille(&self) -> u16 {
        SPEED_STEPS[self.speed_index].permille
    }

    pub const fn speed_q8(&self) -> u16 {
        SPEED_STEPS[self.speed_index].q8
    }

    pub const fn speed_label(&self) -> &'static str {
        SPEED_STEPS[self.speed_index].label
    }

    /// Steps playback speed up by one notch, clamping at `2.00x`.
    pub fn speed_up(&mut self) -> SpeedStep {
        if self.speed_index + 1 < SPEED_STEPS.len() {
            self.speed_index += 1;
        }
        self.speed_step()
    }

    /// Steps playback speed down by one notch, clamping at `0.50x`.
    pub fn speed_down(&mut self) -> SpeedStep {
        if self.speed_index > 0 {
            self.speed_index -= 1;
        }
        self.speed_step()
    }

    /// Resets playback speed to `1.00x`.
    pub fn reset_speed(&mut self) -> SpeedStep {
        self.speed_index = DEFAULT_SPEED_INDEX;
        self.speed_step()
    }

    /// Selects a speed step by index (clamped to valid table bounds).
    pub fn set_speed_index(&mut self, idx: usize) -> SpeedStep {
        self.speed_index = if idx >= SPEED_STEPS.len() {
            SPEED_STEPS.len() - 1
        } else {
            idx
        };
        self.speed_step()
    }

    /// Converts elapsed wall-clock milliseconds into media-clock milliseconds
    /// using the active Q8 playback speed multiplier.
    pub const fn media_advance_ms(&self, wall_ms: u64) -> u64 {
        let q8 = self.speed_q8() as u128;
        ((wall_ms as u128 * q8) >> 8) as u64
    }

    // -------------------------------------------------------------------------
    // Picture-in-Picture (16:9 rect clamping within screen bounds)
    // -------------------------------------------------------------------------

    pub const fn is_pip_active(&self) -> bool {
        self.pip_active
    }

    pub fn set_pip_active(&mut self, active: bool) {
        self.pip_active = active;
    }

    pub fn toggle_pip(&mut self) -> bool {
        self.pip_active = !self.pip_active;
        self.pip_active
    }

    pub const fn pip_corner(&self) -> PipCorner {
        self.pip_corner
    }

    pub fn set_pip_corner(&mut self, corner: PipCorner) {
        self.pip_corner = corner;
    }

    pub fn cycle_pip_corner(&mut self) -> PipCorner {
        self.pip_corner = self.pip_corner.next_clockwise();
        self.pip_corner
    }

    pub fn set_pip_width(&mut self, width: u32) {
        self.pip_width = width.max(PIP_MIN_WIDTH);
    }

    pub fn set_pip_margin(&mut self, margin: u32) {
        self.pip_margin = margin;
    }

    /// Computes the clamped 16:9 Picture-in-Picture rectangle inside a display
    /// of `screen_w x screen_h` pixels. Guaranteed to fit within `[0, screen_w)`
    /// and `[0, screen_h)` while preserving 16:9 aspect ratio.
    pub fn pip_rect(&self, screen_w: u32, screen_h: u32) -> PipRect {
        if screen_w == 0 || screen_h == 0 {
            return PipRect {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            };
        }

        let eff_mx = if screen_w > self.pip_margin.saturating_mul(2) {
            self.pip_margin
        } else {
            0
        };
        let eff_my = if screen_h > self.pip_margin.saturating_mul(2) {
            self.pip_margin
        } else {
            0
        };

        let avail_w = screen_w - eff_mx * 2;
        let avail_h = screen_h - eff_my * 2;

        // Start from requested width, bounded by available width.
        let mut width = self.pip_width.max(PIP_MIN_WIDTH).min(avail_w);
        let mut height = (width as u64 * 9 / 16) as u32;

        // If height exceeds available height, clamp height and recompute 16:9 width.
        if height > avail_h {
            height = avail_h;
            width = ((height as u64 * 16) / 9) as u32;
            if width > avail_w {
                width = avail_w;
            }
        }

        // Handle ultra-tiny screens where integer division rounds height to 0.
        if height == 0 && avail_h > 0 {
            height = 1;
        }
        if width == 0 && avail_w > 0 {
            width = 1;
        }

        let x = match self.pip_corner {
            PipCorner::TopLeft | PipCorner::BottomLeft => eff_mx,
            PipCorner::TopRight | PipCorner::BottomRight => screen_w - eff_mx - width,
        };
        let y = match self.pip_corner {
            PipCorner::TopLeft | PipCorner::TopRight => eff_my,
            PipCorner::BottomLeft | PipCorner::BottomRight => screen_h - eff_my - height,
        };

        PipRect {
            x: x as i32,
            y: y as i32,
            width,
            height,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osd_auto_hides_after_timeout_unless_paused_or_hovered() {
        let mut tc = TheaterController::new();
        tc.note_activity(1_000);
        assert!(tc.tick_osd(1_000));
        assert!(tc.tick_osd(3_499));
        assert!(!tc.tick_osd(3_500)); // 1000 + 2500

        // Pointer activity wakes OSD again.
        tc.note_activity(5_000);
        assert!(tc.is_osd_visible());

        // Paused keeps OSD visible well past OSD_HIDE_MS.
        tc.set_paused(true, 5_100);
        assert!(tc.tick_osd(50_000));

        // Unpausing restarts countdown from unpause timestamp.
        tc.set_paused(false, 50_000);
        assert!(tc.tick_osd(52_499));
        assert!(!tc.tick_osd(52_500));

        // Hovering keeps OSD visible; leaving hover restarts countdown.
        tc.set_osd_hovered(true, 60_000);
        assert!(tc.tick_osd(90_000));
        tc.set_osd_hovered(false, 90_000);
        assert!(tc.tick_osd(92_499));
        assert!(!tc.tick_osd(92_500));
    }

    #[test]
    fn skip_segment_prompt_dismiss_and_one_key_skip() {
        let mut tc = TheaterController::new();
        assert!(!tc.add_skip_segment(SkipSegment::new(SkipKind::Intro, 5_000, 5_000)));
        assert!(tc.add_skip_segment(SkipSegment::new(SkipKind::Credits, 2_400_000, 2_520_000)));
        assert!(tc.add_skip_segment(SkipSegment::new(SkipKind::Intro, 30_000, 95_000)));
        assert!(tc.add_skip_segment(SkipSegment::new(SkipKind::Recap, 0, 20_000)));
        assert_eq!(tc.segment_count(), 3);

        // Recap prompt at 10s.
        let recap = tc.active_skip_prompt(10_000).expect("recap active");
        assert_eq!(recap.kind, SkipKind::Recap);
        assert_eq!(recap.kind.label(), "Skip recap");

        // Dismissing recap hides it without skipping.
        assert!(tc.dismiss_active_skip(10_000));
        assert_eq!(tc.active_skip_prompt(10_000), None);
        assert_eq!(tc.trigger_skip(10_000), None);

        // Intro prompt at 45s -> 1-key skip jumps to 95_000 ms.
        let intro = tc.active_skip_prompt(45_000).expect("intro active");
        assert_eq!(intro.kind, SkipKind::Intro);
        assert_eq!(tc.trigger_skip(45_000), Some(95_000));
        // After skipping, intro is marked dismissed.
        assert_eq!(tc.active_skip_prompt(45_000), None);

        // Credits prompt at 2_410_000 ms.
        let credits = tc.active_skip_prompt(2_410_000).expect("credits active");
        assert_eq!(credits.kind, SkipKind::Credits);
        assert_eq!(tc.trigger_skip(2_410_000), Some(2_520_000));
    }

    #[test]
    fn subtitle_sync_steps_and_clamping() {
        let mut tc = TheaterController::new();
        assert_eq!(tc.sub_delay_ms(), 0);
        assert_eq!(tc.step_sub_later(), 50);
        assert_eq!(tc.step_sub_later(), 100);
        assert_eq!(tc.step_sub_earlier(), 50);
        assert_eq!(tc.subtitle_lookup_ms(1_000), 950);
        assert_eq!(tc.subtitle_lookup_ms(20), 0);

        // Clamp upper bound (+10_000 ms) and lower bound (-10_000 ms).
        assert_eq!(tc.nudge_sub_delay(500), SUB_DELAY_MAX_MS);
        assert_eq!(tc.step_sub_later(), SUB_DELAY_MAX_MS);
        assert_eq!(tc.set_sub_delay_ms(-99_999), SUB_DELAY_MIN_MS);
        assert_eq!(tc.step_sub_earlier(), SUB_DELAY_MIN_MS);
        assert_eq!(tc.reset_sub_delay(), 0);
    }

    #[test]
    fn playback_speed_table_q8_and_permille() {
        let mut tc = TheaterController::new();
        assert_eq!(tc.speed_permille(), 1_000);
        assert_eq!(tc.speed_q8(), 256);
        assert_eq!(tc.speed_label(), "1.00x");
        assert_eq!(tc.media_advance_ms(1_000), 1_000);

        // Step down to 0.50x and verify clamping.
        assert_eq!(tc.speed_down().permille, 750);
        assert_eq!(tc.speed_q8(), 192);
        assert_eq!(tc.speed_down().permille, 500);
        assert_eq!(tc.speed_q8(), 128);
        assert_eq!(tc.media_advance_ms(1_000), 500);
        assert_eq!(tc.speed_down().permille, 500);

        // Step all the way up to 2.00x and verify clamping.
        let mut seen = [0u16; 7];
        seen[0] = tc.speed_permille();
        for slot in seen.iter_mut().skip(1) {
            *slot = tc.speed_up().permille;
        }
        assert_eq!(seen, [500, 750, 1_000, 1_250, 1_500, 1_750, 2_000]);
        assert_eq!(tc.speed_q8(), 512);
        assert_eq!(tc.media_advance_ms(1_000), 2_000);
        assert_eq!(tc.speed_up().permille, 2_000);

        // Reset returns to 1.00x.
        assert_eq!(tc.reset_speed().permille, 1_000);
    }

    #[test]
    fn pip_corner_placement_and_16_9_clamping() {
        let mut tc = TheaterController::new();
        assert!(!tc.is_pip_active());
        assert!(tc.toggle_pip());

        // 1920x1080 default BottomRight (480x270, margin 24).
        let br = tc.pip_rect(1920, 1080);
        assert_eq!(br.width, 480);
        assert_eq!(br.height, 270);
        assert_eq!(br.x, 1920 - 24 - 480);
        assert_eq!(br.y, 1080 - 24 - 270);

        // Cycle corners: BottomRight -> BottomLeft -> TopLeft -> TopRight.
        assert_eq!(tc.cycle_pip_corner(), PipCorner::BottomLeft);
        let bl = tc.pip_rect(1920, 1080);
        assert_eq!(bl.x, 24);
        assert_eq!(bl.y, 1080 - 24 - 270);

        assert_eq!(tc.cycle_pip_corner(), PipCorner::TopLeft);
        let tl = tc.pip_rect(1920, 1080);
        assert_eq!(tl.x, 24);
        assert_eq!(tl.y, 24);

        assert_eq!(tc.cycle_pip_corner(), PipCorner::TopRight);
        let tr = tc.pip_rect(1920, 1080);
        assert_eq!(tr.x, 1920 - 24 - 480);
        assert_eq!(tr.y, 24);

        // Small screen clamping: 320x150 cannot fit 480x270 -> clamped by height (150 - 48 = 102).
        let small = tc.pip_rect(320, 150);
        assert!(small.x >= 0 && small.y >= 0);
        assert!(small.x as u32 + small.width <= 320);
        assert!(small.y as u32 + small.height <= 150);
        assert_eq!(small.height, 102);
        assert_eq!(small.width, (102 * 16) / 9);

        // Ultra-small screen where margin exceeds bounds still stays inside [0, w) x [0, h).
        let tiny = tc.pip_rect(32, 18);
        assert_eq!(tiny.width, 32);
        assert_eq!(tiny.height, 18);
        assert_eq!(tiny.x, 0);
        assert_eq!(tiny.y, 0);
    }
}
