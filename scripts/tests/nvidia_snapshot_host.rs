// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Standalone host harness for the CPU-only desktop frame handoff. It excludes
//! unrelated SexOS syscall modules that cannot execute on the host.

extern crate self as sex_pdx;

pub mod nvidia_gpu {
    pub const GPU_PD: u32 = 53;
}

#[path = "../../crates/sex-pdx/src/nvidia_desktop_strip.rs"]
pub mod nvidia_desktop_strip;

#[path = "../../servers/sexdisplay/src/nvidia_snapshot.rs"]
mod nvidia_snapshot;
