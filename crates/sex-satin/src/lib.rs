// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Satin: SexOS's Vulkan compute driver for NVIDIA Ampere (the RTX 3070 Laptop, GA104).
//!
//! It runs as a library inside the program that uses Vulkan, like Mesa's NVK: the
//! program owns its channel's GPFIFO, push buffers and memory through capabilities
//! that the `sexgpu-nv` service hands out after GSP-RM has made the channel. Shaders
//! are compiled by Bobbin (`crates/sex-bobbin`).
//!
//! This crate is the hardware half that does not need a running GPU: QMD launch
//! descriptors, push-buffer encoding, the GPFIFO ring and fences, memory heaps and the
//! root table. Plan: `docs/SATIN_VULKAN_COMPUTE_PLAN_2026_11_29.md`.
#![no_std]

pub mod dispatch;
pub mod heap;
pub mod push;
pub mod qmd;
pub mod ring;
pub mod root;
pub mod submission;
