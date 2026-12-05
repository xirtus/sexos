// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! `libloading` for a workspace that builds both for SexOS and for other systems, given to
//! Cargo with `[patch.crates-io]` (a patch cannot be per target, so this one crate is
//! right everywhere):
//!
//! * for SexOS (`target_os = "hermit"`, x86_64-sex-std.json) it is the same API over
//!   `sex_std::dl`: see `sexos.rs`;
//! * for every other target it is crates.io's `libloading` itself, re-exported whole.
//!
//! Its version number (0.8.900) is deliberately one crates.io does not have: above every
//! real release of its line, so the patch satisfies whatever the lock file pinned, and
//! the real crate it re-exports is simply the newest real one below it.
#[cfg(not(target_os = "hermit"))]
pub use upstream::*;
#[cfg(target_os = "hermit")]
mod sexos;
#[cfg(target_os = "hermit")]
pub use sexos::*;
