//! GPU reset and recovery checks that need no kernel state.
//!
//! Pure, fail-closed models and validators for the x17's GA104 reset path:
//! what a function-level reset must leave behind, which registers prove it,
//! and when a DMA pool may be released. They were written inside the kernel;
//! they live here so they are tested on the host and so the service that owns
//! GPU recovery can run them without the kernel knowing what a GA104 is.
#![no_std]
#![allow(dead_code)]

pub mod pci_flr_receipt;
pub mod gpu_dma_custody;
pub mod gpu_survivor_readback;
pub mod gpu_bar0_postflight;
pub mod gpu_iommu_detach;
pub mod gpu_flr_policy;
pub mod gpu_bar0_window;
pub mod gpu_sibling_receipt;
