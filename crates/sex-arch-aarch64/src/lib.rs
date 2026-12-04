// SPDX-License-Identifier: GPL-3.0-only
//! SexOS `aarch64` Hardware Abstraction Layer (ARMv8-A 4-level W^X MMU, GICv3 &
//! Generic Architectural Timer, VirtIO 1.2 MMIO & Split Virtqueues, and FDT/DTB boot).

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod dtb_boot;
pub mod gicv3_timer;
pub mod paging_mmu;
pub mod virtio_mmio;
