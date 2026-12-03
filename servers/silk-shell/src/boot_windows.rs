// SPDX-License-Identifier: GPL-3.0-only
//! The windows a real machine starts with, driven by [`crate::boot_policy`].
//!
//! In a virtual machine (`BootProfile::VmGateLegacy`) the legacy reference desktop
//! (`Linen`, `Quil`, `Kaleidoscope`) stays untouched so all QEMU CI desktop gates
//! remain 100% green. On bare metal (`BootProfile::BareMetalModern`), obsolete boot
//! windows (`Linen`, `Quil`) and unrequested boot surfaces (`Kaleidoscope`) are
//! suppressed before first paint (`BootAction::SuppressBeforePaint`, 0 ms settle
//! delay) and **Spindle** is focused immediately on frame 0.
//!
//! A Shell started again after a crash (`BootProfile::CrashRecovery`) preserves
//! every running user window untouched.
use super::*;
use crate::boot_policy::{BootProfile, BootTracker, MANAGED_BOOT_SURFACES};

static mut TRACKER: Option<BootTracker> = None;

/// CPUID leaf 1, ECX bit 31: a hypervisor is present.
fn in_vm() -> bool {
    core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0
}

/// Active boot desktop profile for the current Silk Shell run.
#[allow(dead_code)]
pub(crate) fn active_profile() -> BootProfile {
    unsafe {
        if let Some(tracker) = TRACKER {
            tracker.profile()
        } else {
            BootProfile::detect(in_vm(), sex_pdx::crash_log::restarts(), false)
        }
    }
}

/// Returns `true` if `sid` is suppressed before first paint under the active profile.
#[allow(dead_code)]
pub(crate) fn should_suppress_on_boot(sid: u64) -> bool {
    active_profile().should_suppress_before_paint(sid)
}

/// Whether `sid`'s window exists and its app has registered (has a place).
unsafe fn ready(sid: u64) -> Option<u32> {
    let fid = frame_for_surface(sid)?;
    if !surface_is_alive(sid) {
        return None;
    }
    // Apps with a custody row are ready once their registration is answered. Only an
    // app whose window is its own surface (Kaleidoscope) gets custody bounds; Quil's
    // window is the Shell's frame 201 around its content, which never does.
    if let Some(e) = APP_CUSTODY.iter().flatten().find(|e| e.owns_surface(sid)) {
        if e.dead || e.registration_reply || (e.surface == sid && e.bounds.is_none()) {
            return None;
        }
    }
    Some(fid)
}

/// From the main loop.
pub(crate) unsafe fn poll() {
    let now = sex_pdx::get_ticks();
    if TRACKER.is_none() {
        let profile = BootProfile::detect(in_vm(), sex_pdx::crash_log::restarts(), false);
        TRACKER = Some(BootTracker::new(profile, now));
        if let Some(reason) = profile.skip_reason() {
            sex_pdx::serial_record!(
                "[shell.boot.windows] tidy=0 reason={} profile={}",
                reason,
                profile.as_str()
            );
            return;
        }
    }

    let Some(tracker) = TRACKER.as_mut() else {
        return;
    };
    if tracker.is_done() {
        return;
    }

    let mut ready_mask = 0u8;
    let mut fids = [None; MANAGED_BOOT_SURFACES.len()];
    let left = tracker.left_mask();
    for (i, surface) in MANAGED_BOOT_SURFACES.iter().enumerate() {
        if (left & (1u8 << i)) == 0 {
            continue;
        }
        if let Some(fid) = ready(surface.surface_id()) {
            ready_mask |= 1u8 << i;
            fids[i] = Some(fid);
        }
    }

    let step = tracker.step(now, ready_mask);

    for (i, fid) in fids.iter().enumerate() {
        if (step.suppress_mask & (1u8 << i)) == 0 {
            continue;
        }
        // The person may already have put it away (or closed it) themselves.
        if let Some(fid) = *fid {
            if !frame_is_minimized(fid) && minimize_frame(fid) {
                tracker.record_suppressed(i);
            }
        }
    }

    if step.focus_spindle {
        // The ordinary open path: maps and tiles the frame if it is not up yet,
        // restores it if minimized, and focuses it on frame 0.
        let focused = open_spindle_in_active_scene();
        tracker.record_spindle_focused(focused);
    }

    if tracker.is_done() {
        sex_pdx::serial_record!(
            "[shell.boot.windows] tidy=1 profile={} minimized={:#05b} left={:#05b} spindle_focus={} ms={}",
            tracker.profile().as_str(),
            tracker.suppressed_mask(),
            tracker.left_mask(),
            tracker.spindle_focused() as u8,
            tracker.elapsed_ms(now)
        );
    }
}
