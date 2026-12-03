// SPDX-License-Identifier: GPL-3.0-only
//! Dedicated zero-tearing hardware-style cursor plane (`#![no_std]`, zero-heap,
//! pure integer arithmetic).
//!
//! Features:
//! - Up to `64x64` ARGB (`0xAARRGGBB`) cursor sprite with configurable hotspot `(hx, hy)`.
//! - HiDPI integer scaling (`1x` / `2x`, up to `128x128` physical pixels).
//! - Save-under backing store (`128x128` pixels) for instant pixel-exact cursor
//!   restore without full-screen redraw.
//! - Dirty-rect pair emission (`old_bounds`, `new_bounds`) for partial scanout.
//! - 1000 Hz pointer-move coalescing decoupled from display vblank.

/// Maximum logical cursor width and height in pixels.
pub const CURSOR_MAX_DIM: usize = 64;

/// Total texel storage for a `64x64` cursor sprite.
pub const CURSOR_SPRITE_PIXELS: usize = CURSOR_MAX_DIM * CURSOR_MAX_DIM;

/// Maximum supported HiDPI integer scale factor (`2x`).
pub const CURSOR_MAX_SCALE: usize = 2;

/// Maximum physical cursor dimension (`64 * 2 = 128`).
pub const SAVE_UNDER_MAX_DIM: usize = CURSOR_MAX_DIM * CURSOR_MAX_SCALE;

/// Total pixel storage for the save-under backing store (`128x128` = 16,384 pixels).
pub const SAVE_UNDER_PIXELS: usize = SAVE_UNDER_MAX_DIM * SAVE_UNDER_MAX_DIM;

/// Default pointer coalescing interval (`1_000 us` = 1000 Hz) decoupled from display vblank.
pub const DEFAULT_COALESCE_INTERVAL_US: u64 = 1_000;

/// Supported integer HiDPI scale factors for the cursor plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CursorScale {
    /// 1x standard DPI (`1:1` sprite-to-screen pixels).
    Scale1x = 1,
    /// 2x HiDPI (`2x2` screen pixel block per sprite texel).
    Scale2x = 2,
}

impl CursorScale {
    /// Returns the integer scale factor (`1` or `2`).
    #[inline]
    pub const fn factor(self) -> u32 {
        match self {
            Self::Scale1x => 1,
            Self::Scale2x => 2,
        }
    }

    /// Maps an arbitrary scale integer to [`CursorScale`] (`>= 2` -> `Scale2x`, else `Scale1x`).
    #[inline]
    pub const fn from_u8(scale: u8) -> Self {
        if scale >= 2 {
            Self::Scale2x
        } else {
            Self::Scale1x
        }
    }
}

/// Screen-space integer rectangle `(x, y, width, height)` for cursor dirty reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl CursorRect {
    /// Canonical empty rectangle.
    pub const EMPTY: Self = Self {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };

    /// Returns `true` if width or height is zero.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Exclusive right edge (`x + width`).
    #[inline]
    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }

    /// Exclusive bottom edge (`y + height`).
    #[inline]
    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }

    /// Area in pixels.
    #[inline]
    pub const fn area(self) -> u64 {
        (self.width as u64) * (self.height as u64)
    }
}

/// Pair of dirty rectangles emitted by a cursor plane commit:
/// - `old_bounds`: previously occupied screen rect (restored from save-under).
/// - `new_bounds`: newly occupied screen rect (freshly composited).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorDirtyPair {
    pub old_bounds: Option<CursorRect>,
    pub new_bounds: Option<CursorRect>,
}

impl CursorDirtyPair {
    /// Empty dirty pair (no framebuffer changes).
    pub const EMPTY: Self = Self {
        old_bounds: None,
        new_bounds: None,
    };

    /// Returns `true` when neither `old_bounds` nor `new_bounds` is present.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.old_bounds.is_none() && self.new_bounds.is_none()
    }

    /// Number of dirty rectangles (`0`, `1`, or `2`).
    #[inline]
    pub const fn count(self) -> usize {
        (self.old_bounds.is_some() as usize) + (self.new_bounds.is_some() as usize)
    }
}

/// Pure-integer Porter-Duff source-over alpha blend (`src` over `dst` in `0xAARRGGBB`).
#[inline]
pub const fn blend_argb_over(src: u32, dst: u32) -> u32 {
    let a = (src >> 24) & 0xFF;
    if a == 0 {
        return dst;
    }
    if a == 255 {
        return src;
    }
    let inv_a = 255 - a;
    let sr = (src >> 16) & 0xFF;
    let sg = (src >> 8) & 0xFF;
    let sb = src & 0xFF;

    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;

    let or = (sr * a + dr * inv_a + 127) / 255;
    let og = (sg * a + dg * inv_a + 127) / 255;
    let ob = (sb * a + db * inv_a + 127) / 255;

    0xFF00_0000 | (or << 16) | (og << 8) | ob
}

/// Dedicated zero-tearing hardware-style cursor plane with save-under backing store
/// and 1000 Hz pointer-move coalescing.
#[derive(Clone, Debug)]
pub struct CursorPlane {
    /// `64x64` ARGB (`0xAARRGGBB`) sprite buffer (row-major, stride `CURSOR_MAX_DIM`).
    sprite: [u32; CURSOR_SPRITE_PIXELS],
    /// Active sprite width (`1..=64`).
    sprite_w: u8,
    /// Active sprite height (`1..=64`).
    sprite_h: u8,
    /// Hotspot X offset in logical sprite pixels (`0..sprite_w`).
    hotspot_x: u8,
    /// Hotspot Y offset in logical sprite pixels (`0..sprite_h`).
    hotspot_y: u8,
    /// Integer HiDPI scale (`1x` or `2x`).
    scale: CursorScale,
    /// Whether the cursor is visible.
    visible: bool,

    /// Currently committed cursor hotspot position in screen pixels.
    committed_x: i32,
    committed_y: i32,
    /// Latest coalesced pending pointer position in screen pixels.
    pending_x: i32,
    pending_y: i32,
    /// `true` when position, sprite, scale, or visibility changed since last commit.
    dirty_state: bool,

    /// Minimum interval between cursor commits in microseconds (`1000 us` = 1000 Hz).
    coalesce_interval_us: u64,
    /// Timestamp (in microseconds) of the last cursor commit.
    last_commit_us: u64,
    /// `true` once at least one commit has occurred.
    has_committed: bool,

    /// Save-under backing store for the screen pixels occluded by the cursor.
    save_under: [u32; SAVE_UNDER_PIXELS],
    /// Screen rectangle currently captured in `save_under`.
    saved_rect: CursorRect,
    /// `true` when `save_under` holds valid framebuffer pixels at `saved_rect`.
    save_under_valid: bool,

    /// Telemetry counters.
    events_received: u64,
    events_coalesced: u64,
    commits: u64,
}

impl Default for CursorPlane {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl CursorPlane {
    /// Creates a new hidden [`CursorPlane`] at `(0, 0)` with 1x scale and 1000 Hz coalescing.
    #[inline]
    pub const fn new() -> Self {
        Self {
            sprite: [0; CURSOR_SPRITE_PIXELS],
            sprite_w: 0,
            sprite_h: 0,
            hotspot_x: 0,
            hotspot_y: 0,
            scale: CursorScale::Scale1x,
            visible: false,
            committed_x: 0,
            committed_y: 0,
            pending_x: 0,
            pending_y: 0,
            dirty_state: false,
            coalesce_interval_us: DEFAULT_COALESCE_INTERVAL_US,
            last_commit_us: 0,
            has_committed: false,
            save_under: [0; SAVE_UNDER_PIXELS],
            saved_rect: CursorRect::EMPTY,
            save_under_valid: false,
            events_received: 0,
            events_coalesced: 0,
            commits: 0,
        }
    }

    /// Configures the minimum coalescing interval in microseconds (default `1000 us` = 1000 Hz).
    #[inline]
    pub fn set_coalesce_interval_us(&mut self, interval_us: u64) {
        self.coalesce_interval_us = interval_us;
    }

    /// Returns the configured coalescing interval in microseconds.
    #[inline]
    pub const fn coalesce_interval_us(&self) -> u64 {
        self.coalesce_interval_us
    }

    /// Sets the integer HiDPI scale (`Scale1x` or `Scale2x`).
    #[inline]
    pub fn set_scale(&mut self, scale: CursorScale) {
        if self.scale != scale {
            self.scale = scale;
            self.dirty_state = true;
        }
    }

    /// Returns the active HiDPI scale.
    #[inline]
    pub const fn scale(&self) -> CursorScale {
        self.scale
    }

    /// Shows or hides the cursor plane.
    #[inline]
    pub fn set_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            self.dirty_state = true;
        }
    }

    /// Returns `true` if the cursor plane is visible.
    #[inline]
    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    /// Loads an ARGB (`0xAARRGGBB`) sprite of size `(width, height)` (`<= 64x64`)
    /// with hotspot `(hotspot_x, hotspot_y)`.
    ///
    /// `rgba` is row-major with stride `width`. Returns `false` if dimensions are zero,
    /// exceed `64x64`, or `rgba` is too short.
    pub fn set_sprite(
        &mut self,
        width: u8,
        height: u8,
        hotspot_x: u8,
        hotspot_y: u8,
        rgba: &[u32],
    ) -> bool {
        let w = width as usize;
        let h = height as usize;
        if w == 0 || h == 0 || w > CURSOR_MAX_DIM || h > CURSOR_MAX_DIM {
            return false;
        }
        if rgba.len() < w * h {
            return false;
        }

        // Clear unused sprite area so out-of-bounds reads are always transparent.
        let mut idx = 0;
        while idx < CURSOR_SPRITE_PIXELS {
            self.sprite[idx] = 0;
            idx += 1;
        }

        let mut y = 0;
        while y < h {
            let src_row = y * w;
            let dst_row = y * CURSOR_MAX_DIM;
            let mut x = 0;
            while x < w {
                self.sprite[dst_row + x] = rgba[src_row + x];
                x += 1;
            }
            y += 1;
        }

        self.sprite_w = width;
        self.sprite_h = height;
        self.hotspot_x = if hotspot_x < width {
            hotspot_x
        } else {
            width - 1
        };
        self.hotspot_y = if hotspot_y < height {
            hotspot_y
        } else {
            height - 1
        };
        self.dirty_state = true;
        true
    }

    /// Returns the sprite logical dimensions `(width, height)`.
    #[inline]
    pub const fn sprite_size(&self) -> (u8, u8) {
        (self.sprite_w, self.sprite_h)
    }

    /// Returns the logical hotspot `(hx, hy)`.
    #[inline]
    pub const fn hotspot(&self) -> (u8, u8) {
        (self.hotspot_x, self.hotspot_y)
    }

    /// Returns the currently committed hotspot position `(x, y)` on screen.
    #[inline]
    pub const fn committed_pos(&self) -> (i32, i32) {
        (self.committed_x, self.committed_y)
    }

    /// Returns the latest coalesced pending hotspot position `(x, y)`.
    #[inline]
    pub const fn pending_pos(&self) -> (i32, i32) {
        (self.pending_x, self.pending_y)
    }

    /// Returns `true` if there is an uncommitted cursor position, sprite, scale, or visibility change.
    #[inline]
    pub const fn has_pending_update(&self) -> bool {
        self.dirty_state
    }

    /// Returns `true` when the save-under backing store currently holds valid screen pixels.
    #[inline]
    pub const fn has_save_under(&self) -> bool {
        self.save_under_valid
    }

    /// Returns the screen rectangle currently backed by save-under, if any.
    #[inline]
    pub const fn saved_rect(&self) -> Option<CursorRect> {
        if self.save_under_valid {
            Some(self.saved_rect)
        } else {
            None
        }
    }

    /// Total pointer-move events submitted.
    #[inline]
    pub const fn events_received(&self) -> u64 {
        self.events_received
    }

    /// Number of redundant pointer-move events coalesced prior to commit.
    #[inline]
    pub const fn events_coalesced(&self) -> u64 {
        self.events_coalesced
    }

    /// Total cursor plane commits executed.
    #[inline]
    pub const fn commits(&self) -> u64 {
        self.commits
    }

    /// Submits an absolute pointer move event `(x, y)` at `timestamp_us`.
    ///
    /// High-frequency events (e.g. 1000 Hz–8000 Hz HID mice) overwrite any
    /// uncommitted pending position, coalescing intermediate positions without
    /// waiting for display vblank.
    pub fn submit_pointer_move(&mut self, x: i32, y: i32, _timestamp_us: u64) {
        self.events_received = self.events_received.saturating_add(1);
        if self.dirty_state && (self.pending_x != self.committed_x || self.pending_y != self.committed_y) {
            self.events_coalesced = self.events_coalesced.saturating_add(1);
        }
        self.pending_x = x;
        self.pending_y = y;
        if self.pending_x != self.committed_x || self.pending_y != self.committed_y {
            self.dirty_state = true;
        }
    }

    /// Submits a relative pointer delta `(dx, dy)` clamped to `[0, screen_w - 1] x [0, screen_h - 1]`.
    pub fn submit_pointer_delta(
        &mut self,
        dx: i32,
        dy: i32,
        screen_w: u32,
        screen_h: u32,
        timestamp_us: u64,
    ) {
        let max_x = (screen_w as i32).saturating_sub(1).max(0);
        let max_y = (screen_h as i32).saturating_sub(1).max(0);
        let nx = self.pending_x.saturating_add(dx).clamp(0, max_x);
        let ny = self.pending_y.saturating_add(dy).clamp(0, max_y);
        self.submit_pointer_move(nx, ny, timestamp_us);
    }

    /// Returns `true` if a pending cursor update is ready to commit at `now_us`
    /// under the 1000 Hz decoupled rate cap (independent of display vblank).
    #[inline]
    pub const fn is_commit_ready(&self, now_us: u64) -> bool {
        if !self.dirty_state {
            return false;
        }
        if !self.has_committed {
            return true;
        }
        now_us.saturating_sub(self.last_commit_us) >= self.coalesce_interval_us
    }

    /// Computes the screen-clipped bounding rectangle of the cursor sprite when its
    /// hotspot is placed at `(cursor_x, cursor_y)` on a `(fb_w, fb_h)` screen.
    pub const fn clipped_bounds_at(
        &self,
        cursor_x: i32,
        cursor_y: i32,
        fb_w: u32,
        fb_h: u32,
    ) -> Option<CursorRect> {
        if self.sprite_w == 0 || self.sprite_h == 0 || fb_w == 0 || fb_h == 0 {
            return None;
        }
        let scale = self.scale.factor() as i64;
        let origin_x = (cursor_x as i64) - (self.hotspot_x as i64) * scale;
        let origin_y = (cursor_y as i64) - (self.hotspot_y as i64) * scale;
        let scaled_w = (self.sprite_w as i64) * scale;
        let scaled_h = (self.sprite_h as i64) * scale;

        let fb_w_i = fb_w as i64;
        let fb_h_i = fb_h as i64;

        let x0 = if origin_x < 0 {
            0
        } else if origin_x > fb_w_i {
            fb_w_i
        } else {
            origin_x
        };
        let y0 = if origin_y < 0 {
            0
        } else if origin_y > fb_h_i {
            fb_h_i
        } else {
            origin_y
        };
        let end_x = origin_x + scaled_w;
        let end_y = origin_y + scaled_h;
        let x1 = if end_x < 0 {
            0
        } else if end_x > fb_w_i {
            fb_w_i
        } else {
            end_x
        };
        let y1 = if end_y < 0 {
            0
        } else if end_y > fb_h_i {
            fb_h_i
        } else {
            end_y
        };

        if x0 >= x1 || y0 >= y1 {
            return None;
        }

        Some(CursorRect {
            x: x0 as i32,
            y: y0 as i32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        })
    }

    /// Restores the saved background pixels from the save-under backing store back
    /// into `fb`, instantly erasing the cursor without a full-screen redraw.
    ///
    /// Returns the restored screen rectangle, or `None` if no save-under was active.
    pub fn restore_under(
        &mut self,
        fb: &mut [u32],
        fb_w: u32,
        fb_h: u32,
        fb_stride: usize,
    ) -> Option<CursorRect> {
        if !self.save_under_valid {
            return None;
        }
        let rect = self.saved_rect;
        self.save_under_valid = false;
        self.saved_rect = CursorRect::EMPTY;

        if rect.is_empty() || rect.x < 0 || rect.y < 0 {
            return None;
        }
        let rx = rect.x as usize;
        let ry = rect.y as usize;
        let rw = rect.width as usize;
        let rh = rect.height as usize;

        let mut row = 0;
        while row < rh {
            let sy = ry + row;
            if sy >= fb_h as usize {
                break;
            }
            let fb_row = sy * fb_stride;
            let save_row = row * rw;
            let mut col = 0;
            while col < rw {
                let sx = rx + col;
                if sx >= fb_w as usize {
                    break;
                }
                let fb_idx = fb_row + sx;
                let save_idx = save_row + col;
                if fb_idx < fb.len() && save_idx < SAVE_UNDER_PIXELS {
                    fb[fb_idx] = self.save_under[save_idx];
                }
                col += 1;
            }
            row += 1;
        }
        Some(rect)
    }

    /// Captures the save-under pixels and alpha-blends the cursor sprite onto `fb`
    /// at the currently committed position `(committed_x, committed_y)`.
    pub fn composite_at_current(
        &mut self,
        fb: &mut [u32],
        fb_w: u32,
        fb_h: u32,
        fb_stride: usize,
    ) -> Option<CursorRect> {
        if !self.visible {
            self.save_under_valid = false;
            self.saved_rect = CursorRect::EMPTY;
            return None;
        }
        let Some(rect) = self.clipped_bounds_at(self.committed_x, self.committed_y, fb_w, fb_h)
        else {
            self.save_under_valid = false;
            self.saved_rect = CursorRect::EMPTY;
            return None;
        };

        let scale = self.scale.factor() as i64;
        let origin_x = (self.committed_x as i64) - (self.hotspot_x as i64) * scale;
        let origin_y = (self.committed_y as i64) - (self.hotspot_y as i64) * scale;

        let rx = rect.x as usize;
        let ry = rect.y as usize;
        let rw = rect.width as usize;
        let rh = rect.height as usize;

        // 1) Save-under capture + 2) Alpha-blended cursor composite in a single pass.
        let mut row = 0;
        while row < rh {
            let sy = ry + row;
            let ly = ((sy as i64) - origin_y) as usize;
            let ty = ly / (scale as usize);
            let sprite_row = ty * CURSOR_MAX_DIM;
            let fb_row = sy * fb_stride;
            let save_row = row * rw;

            let mut col = 0;
            while col < rw {
                let sx = rx + col;
                let fb_idx = fb_row + sx;
                let save_idx = save_row + col;
                if fb_idx < fb.len() && save_idx < SAVE_UNDER_PIXELS {
                    let bg = fb[fb_idx];
                    self.save_under[save_idx] = bg;

                    let lx = ((sx as i64) - origin_x) as usize;
                    let tx = lx / (scale as usize);
                    let src = self.sprite[sprite_row + tx];
                    fb[fb_idx] = blend_argb_over(src, bg);
                }
                col += 1;
            }
            row += 1;
        }

        self.saved_rect = rect;
        self.save_under_valid = true;
        Some(rect)
    }

    /// Commits pending cursor state to `fb` if [`Self::is_commit_ready`] is `true`
    /// (respecting the 1000 Hz decoupled rate cap).
    ///
    /// Returns `Some(CursorDirtyPair)` when a commit occurred, or `None` if throttled
    /// or no update was pending.
    pub fn try_commit_decoupled(
        &mut self,
        fb: &mut [u32],
        fb_w: u32,
        fb_h: u32,
        fb_stride: usize,
        now_us: u64,
    ) -> Option<CursorDirtyPair> {
        if !self.is_commit_ready(now_us) {
            return None;
        }
        Some(self.commit_immediate(fb, fb_w, fb_h, fb_stride, now_us))
    }

    /// Immediately restores the old save-under region, updates the committed position,
    /// captures the new save-under region, composites the cursor, and returns the
    /// `(old_bounds, new_bounds)` dirty-rect pair.
    pub fn commit_immediate(
        &mut self,
        fb: &mut [u32],
        fb_w: u32,
        fb_h: u32,
        fb_stride: usize,
        now_us: u64,
    ) -> CursorDirtyPair {
        let old_bounds = self.restore_under(fb, fb_w, fb_h, fb_stride);

        self.committed_x = self.pending_x;
        self.committed_y = self.pending_y;
        self.dirty_state = false;
        self.last_commit_us = now_us;
        self.has_committed = true;
        self.commits = self.commits.saturating_add(1);

        let new_bounds = self.composite_at_current(fb, fb_w, fb_h, fb_stride);
        CursorDirtyPair {
            old_bounds,
            new_bounds,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_pattern_fb(w: usize, h: usize) -> [u32; 64 * 64] {
        let mut fb = [0u32; 64 * 64];
        let mut y = 0;
        while y < h {
            let mut x = 0;
            while x < w {
                let r = ((x * 4) & 0xFF) as u32;
                let g = ((y * 4) & 0xFF) as u32;
                let b = (((x + y) * 2) & 0xFF) as u32;
                fb[y * w + x] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                x += 1;
            }
            y += 1;
        }
        fb
    }

    fn make_test_sprite_4x4() -> [u32; 16] {
        // Mix of opaque, semi-transparent, and fully transparent pixels.
        [
            0xFFFF_0000, 0x8000_FF00, 0x0000_0000, 0xFF00_00FF,
            0x80FF_FF00, 0xFFFF_FFFF, 0x40FF_00FF, 0x0000_0000,
            0x0000_0000, 0xC000_FFFF, 0xFF11_2233, 0x80AA_BBCC,
            0xFF44_5566, 0x0000_0000, 0xFF77_8899, 0xFFAA_BBCC,
        ]
    }

    #[test]
    fn cursor_hotspot_clipping_at_all_screen_edges_and_offscreen() {
        let mut plane = CursorPlane::new();
        let sprite = [0xFFFF_FFFFu32; 16 * 16];
        assert!(plane.set_sprite(16, 16, 4, 6, &sprite));

        // 1x scale, interior: origin = (20 - 4, 30 - 6) = (16, 24), size 16x16.
        assert_eq!(
            plane.clipped_bounds_at(20, 30, 100, 100),
            Some(CursorRect {
                x: 16,
                y: 24,
                width: 16,
                height: 16,
            })
        );

        // Top-left edge clipping: hotspot at (0, 0) -> origin (-4, -6), visible [0..12) x [0..10).
        assert_eq!(
            plane.clipped_bounds_at(0, 0, 100, 100),
            Some(CursorRect {
                x: 0,
                y: 0,
                width: 12,
                height: 10,
            })
        );

        // Bottom-right edge clipping: hotspot at (99, 99) -> origin (95, 93), visible [95..100) x [93..100).
        assert_eq!(
            plane.clipped_bounds_at(99, 99, 100, 100),
            Some(CursorRect {
                x: 95,
                y: 93,
                width: 5,
                height: 7,
            })
        );

        // 2x HiDPI scale: hotspot (4, 6) scales to (8, 12), size scales to 32x32.
        // At (0, 0) -> origin (-8, -12), visible [0..24) x [0..20).
        plane.set_scale(CursorScale::Scale2x);
        assert_eq!(
            plane.clipped_bounds_at(0, 0, 100, 100),
            Some(CursorRect {
                x: 0,
                y: 0,
                width: 24,
                height: 20,
            })
        );

        // Completely off-screen -> None.
        assert_eq!(plane.clipped_bounds_at(-100, -100, 100, 100), None);
        assert_eq!(plane.clipped_bounds_at(200, 200, 100, 100), None);
    }

    #[test]
    fn save_under_restore_is_pixel_exact_across_moves_and_hidpi() {
        const W: usize = 64;
        const H: usize = 64;
        let original = make_pattern_fb(W, H);
        let mut fb = original;

        let mut plane = CursorPlane::new();
        let sprite = make_test_sprite_4x4();
        assert!(plane.set_sprite(4, 4, 1, 1, &sprite));
        plane.set_visible(true);

        // 1) Initial commit at (10, 10) in 1x scale.
        plane.submit_pointer_move(10, 10, 1_000);
        let d1 = plane.commit_immediate(&mut fb, W as u32, H as u32, W, 1_000);
        assert_eq!(d1.old_bounds, None);
        assert_eq!(
            d1.new_bounds,
            Some(CursorRect {
                x: 9,
                y: 9,
                width: 4,
                height: 4,
            })
        );
        // Framebuffer must actually have been modified at opaque sprite pixel (9, 9).
        assert_eq!(fb[9 * W + 9], 0xFFFF_0000);

        // 2) Move to top-left corner (0, 0) in 2x HiDPI (clipped at left/top edges!).
        plane.set_scale(CursorScale::Scale2x);
        plane.submit_pointer_move(0, 0, 2_000);
        let d2 = plane.commit_immediate(&mut fb, W as u32, H as u32, W, 2_000);
        assert_eq!(d2.old_bounds, d1.new_bounds);
        // Hotspot (1,1) * 2 = (2,2), 4x4 * 2 = 8x8 -> origin (-2, -2) -> clipped [0..6) x [0..6).
        assert_eq!(
            d2.new_bounds,
            Some(CursorRect {
                x: 0,
                y: 0,
                width: 6,
                height: 6,
            })
        );

        // Verify the old (9, 9) 4x4 region was restored pixel-exactly!
        for y in 9..13 {
            for x in 9..13 {
                assert_eq!(
                    fb[y * W + x],
                    original[y * W + x],
                    "pixel mismatch at ({}, {}) after restore",
                    x,
                    y
                );
            }
        }

        // 3) Move to bottom-right edge (63, 63) then hide cursor.
        plane.submit_pointer_move(63, 63, 3_000);
        let _d3 = plane.commit_immediate(&mut fb, W as u32, H as u32, W, 3_000);

        plane.set_visible(false);
        let d4 = plane.commit_immediate(&mut fb, W as u32, H as u32, W, 4_000);
        assert!(d4.old_bounds.is_some());
        assert_eq!(d4.new_bounds, None);
        assert!(!plane.has_save_under());

        // Entire framebuffer MUST be 100% bit-for-bit identical to the original!
        assert_eq!(fb, original);
    }

    #[test]
    fn pointer_move_coalescing_decouples_1000hz_cursor_from_vblank() {
        const W: usize = 64;
        const H: usize = 64;
        let mut fb = make_pattern_fb(W, H);

        let mut plane = CursorPlane::new();
        let sprite = [0xFFFF_FFFFu32; 4];
        assert!(plane.set_sprite(2, 2, 0, 0, &sprite));
        plane.set_visible(true);

        // First commit at t = 0 us.
        plane.submit_pointer_move(5, 5, 0);
        let first = plane.try_commit_decoupled(&mut fb, W as u32, H as u32, W, 0);
        assert!(first.is_some());
        assert_eq!(plane.commits(), 1);

        // Burst of 4 high-rate HID events inside the 1000 us window (t = 200, 400, 600, 800 us).
        plane.submit_pointer_move(10, 10, 200);
        assert!(plane.try_commit_decoupled(&mut fb, W as u32, H as u32, W, 200).is_none());

        plane.submit_pointer_move(15, 12, 400);
        assert!(plane.try_commit_decoupled(&mut fb, W as u32, H as u32, W, 400).is_none());

        plane.submit_pointer_move(20, 14, 600);
        plane.submit_pointer_move(25, 16, 800);
        assert!(plane.try_commit_decoupled(&mut fb, W as u32, H as u32, W, 800).is_none());

        // Still only 1 commit; 3 intermediate positions coalesced.
        assert_eq!(plane.commits(), 1);
        assert_eq!(plane.events_received(), 5);
        assert_eq!(plane.events_coalesced(), 3);
        assert_eq!(plane.committed_pos(), (5, 5));
        assert_eq!(plane.pending_pos(), (25, 16));

        // At t = 1000 us (well before a 16_667 us 60 Hz vblank!), commit fires with latest (25, 16).
        let second = plane
            .try_commit_decoupled(&mut fb, W as u32, H as u32, W, 1_000)
            .expect("1000 Hz commit should fire at 1000 us");
        assert_eq!(plane.commits(), 2);
        assert_eq!(plane.committed_pos(), (25, 16));
        assert_eq!(
            second.old_bounds,
            Some(CursorRect {
                x: 5,
                y: 5,
                width: 2,
                height: 2,
            })
        );
        assert_eq!(
            second.new_bounds,
            Some(CursorRect {
                x: 25,
                y: 16,
                width: 2,
                height: 2,
            })
        );
    }

    #[test]
    fn hidpi_2x_nearest_neighbor_scales_each_texel_to_2x2_block() {
        const W: usize = 64;
        const H: usize = 64;
        let mut fb = [0xFF00_0000u32; W * H];

        let mut plane = CursorPlane::new();
        let sprite = [0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0xFFFF_FF00];
        assert!(plane.set_sprite(2, 2, 0, 0, &sprite));
        plane.set_scale(CursorScale::Scale2x);
        plane.set_visible(true);
        plane.submit_pointer_move(10, 10, 0);

        let dirty = plane.commit_immediate(&mut fb, W as u32, H as u32, W, 0);
        assert_eq!(
            dirty.new_bounds,
            Some(CursorRect {
                x: 10,
                y: 10,
                width: 4,
                height: 4,
            })
        );

        // Top-left 2x2 block = red.
        assert_eq!(fb[10 * W + 10], 0xFFFF_0000);
        assert_eq!(fb[10 * W + 11], 0xFFFF_0000);
        assert_eq!(fb[11 * W + 10], 0xFFFF_0000);
        assert_eq!(fb[11 * W + 11], 0xFFFF_0000);
        // Bottom-right 2x2 block = yellow.
        assert_eq!(fb[12 * W + 12], 0xFFFF_FF00);
        assert_eq!(fb[13 * W + 13], 0xFFFF_FF00);
    }

    #[test]
    fn semi_transparent_alpha_blending_and_restore_work_correctly() {
        const W: usize = 64;
        const H: usize = 64;
        let bg = 0xFF00_00FFu32; // Pure blue.
        let mut fb = [bg; W * H];

        let mut plane = CursorPlane::new();
        // ~50% alpha red (a=128) over pure blue -> R~128, G=0, B~127.
        let sprite = [0x80FF_0000u32];
        assert!(plane.set_sprite(1, 1, 0, 0, &sprite));
        plane.set_visible(true);
        plane.submit_pointer_move(4, 4, 0);

        let _ = plane.commit_immediate(&mut fb, W as u32, H as u32, W, 0);
        let blended = fb[4 * W + 4];
        let r = (blended >> 16) & 0xFF;
        let g = (blended >> 8) & 0xFF;
        let b = blended & 0xFF;
        assert_eq!(g, 0);
        assert!(r >= 127 && r <= 129, "expected r ~ 128, got {}", r);
        assert!(b >= 126 && b <= 128, "expected b ~ 127, got {}", b);

        // Restoring under lifts cursor and recovers exact pure blue.
        let restored = plane.restore_under(&mut fb, W as u32, H as u32, W);
        assert_eq!(
            restored,
            Some(CursorRect {
                x: 4,
                y: 4,
                width: 1,
                height: 1,
            })
        );
        assert_eq!(fb[4 * W + 4], bg);
    }
}
