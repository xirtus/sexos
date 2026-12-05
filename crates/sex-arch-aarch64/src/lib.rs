// SPDX-License-Identifier: GPL-3.0-only
//! Host-tested models of `aarch64` hardware interfaces for a future SexOS port
//! (ARMv8-A 4-level W^X page tables, GICv3 and the generic timer, VirtIO 1.2 MMIO
//! and split virtqueues, FDT/DTB boot info). No kernel builds on them yet; they
//! compute register values and table contents but touch no hardware.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod dtb_boot;
pub mod gicv3_timer;
pub mod paging_mmu;
pub mod virtio_mmio;
