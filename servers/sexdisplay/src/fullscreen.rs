// SPDX-License-Identifier: GPL-3.0-only
//! A program shown full screen (`sex_pdx::app_fullscreen`): while Shell names a
//! surface and that surface still has focus, a frame is that program's newest page
//! across the whole screen, centred on black when it is smaller and cut at the
//! screen's edge when larger. No wallpaper, SilkBar, title bar or other window is
//! drawn under it; the frame plan's damage does not matter, every frame copies the
//! whole page (a game repaints everything anyway).
//!
//! Serial record: `[display.fullscreen] surface=.. owner=..` on each change.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static SURFACE: AtomicU64 = AtomicU64::new(0);
static OWNER: AtomicU32 = AtomicU32::new(0);

/// Shell's `OP_DISPLAY_FULLSCREEN`. True when the choice changed (redraw everything).
pub fn set(caller_pd: u32, surface: u64, owner: u32) -> bool {
    if caller_pd != sex_pdx::uiir::SHELL_PD {
        sex_pdx::serial_record!("[display.fullscreen.refused] caller={}", caller_pd);
        return false;
    }
    let owner = if surface == 0 { 0 } else { owner };
    if SURFACE.load(Ordering::Relaxed) == surface && OWNER.load(Ordering::Relaxed) == owner { return false; }
    OWNER.store(owner, Ordering::Relaxed);
    SURFACE.store(surface, Ordering::Release);
    sex_pdx::serial_record!("[display.fullscreen] surface={} owner={}", surface, owner);
    true
}

/// The surface shown full screen now, if any.
pub fn surface() -> Option<u64> { match SURFACE.load(Ordering::Acquire) { 0 => None, s => Some(s) } }

/// The program row shown full screen in this frame: Shell's choice, while that
/// surface is live, still its owner's, and focused.
pub fn active(scene: &crate::scene::SceneSnapshot) -> Option<usize> {
    let surface = surface()?;
    let owner = OWNER.load(Ordering::Relaxed);
    if scene.focus != surface { return None; }
    if !scene.surfaces.iter().any(|s| s.active && s.surface_id == surface && s.owner_pd == owner) { return None; }
    if !sex_pdx::app_catalog::by_surface(owner, surface).is_some_and(|r| r.app == sex_pdx::app_catalog::App::Program) { return None; }
    let k = sex_pdx::pixel_region::index_of(owner)?;
    let (w, h) = unsafe { crate::PIXEL_SIZE[k] };
    (w != 0 && h != 0 && crate::pixel_page_base(k) != 0).then_some(k)
}

/// Program row `k`'s newest page over the whole `w` by `h` frame.
pub fn blit(fb: *mut u32, w: usize, h: usize, k: usize) -> bool {
    let (pw, ph) = unsafe { crate::PIXEL_SIZE[k] };
    let base = crate::pixel_page_base(k);
    if base == 0 || pw == 0 || ph == 0 { return false; }
    let (cw, ch) = (pw.min(w), ph.min(h));
    let (ox, oy) = ((w - cw) / 2, (h - ch) / 2);
    for y in 0..h {
        let row = unsafe { core::slice::from_raw_parts_mut(fb.add(y * w), w) };
        if y < oy || y >= oy + ch {
            row.fill(0);
            continue;
        }
        row[..ox].fill(0);
        row[ox + cw..].fill(0);
        let src = unsafe { core::slice::from_raw_parts((base as *const u32).add((y - oy) * pw), cw) };
        for (d, s) in row[ox..ox + cw].iter_mut().zip(src) { *d = *s & 0x00FF_FFFF; }
    }
    true
}
