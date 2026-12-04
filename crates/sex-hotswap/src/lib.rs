// SPDX-License-Identifier: GPL-3.0-only
//! SexOS Zero-Reboot Live Hotswap Engine (`SXSX` v1 state capsules & multi-server
//! dependency-ordered quiesce/drain/hydrate/rollback coordinator).

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod quiesce_coordinator;
pub mod sxsx_capsule;
