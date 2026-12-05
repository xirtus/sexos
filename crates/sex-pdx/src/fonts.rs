// SPDX-License-Identifier: GPL-3.0-only
//! The system font pack: every face of the UI (Geist and the Noto faces of every
//! script SexOS speaks) in one `SXFP` file (`sex_font::shared_pool`), loaded beside
//! the kernel at boot and mapped read-only into Display, the Shell and every program
//! row. One copy in memory serves the whole system; a program parses a face only when
//! it first draws a character of that script (`sex_font::stack`).
//!
//! The kernel never looks inside the pack: `sex_font` checks its header and directory.

/// The boot module's file name (`MODULE_PATH=boot:///fonts.pack` in limine.cfg).
pub const MODULE: &str = "fonts.pack";
/// The capability slot that holds the read-only view, in every domain that has one.
/// Capability slots run 1..=1024 (the kernel drops a grant to any other number).
pub const SLOT: u64 = 1019;
const _: () = assert!(SLOT >= 1 && SLOT <= 1024, "capability slots are 1..=1024");
/// Region id of the view.
pub const REGION_ID: u32 = 0x6200;

/// The pack's bytes, if this domain was given the pack.
pub fn pack() -> Option<&'static [u8]> {
    use crate::memory_region::{QUERY_VIEW, READ};
    let info = crate::memory_region_info(SLOT).ok()?;
    let view = crate::memory_region_view(SLOT, 0, info.length, QUERY_VIEW | READ).ok()?;
    if view.virtual_address == 0 || view.length == 0 { return None; }
    // The view is read-only and lives as long as the domain: it is granted at boot and
    // never taken back.
    Some(unsafe { core::slice::from_raw_parts(view.virtual_address as *const u8, view.length as usize) })
}
