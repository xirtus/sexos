// SPDX-License-Identifier: GPL-3.0-only
//! Patchwork OTA & Package Service library root (`#![no_std]` + `alloc`).

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod live_update_orchestrator;
pub mod ota_delta_server;
