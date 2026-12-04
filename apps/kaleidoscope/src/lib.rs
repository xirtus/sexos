// SPDX-License-Identifier: GPL-3.0-only
//! Host-testable live browser session and 1-Click Cinema Mode handoff modules
//! for Kaleidoscope (`#![no_std]` + `alloc`).
#![no_std]
extern crate alloc;

pub mod browser_session;
pub mod cinema_bridge;
pub mod conquest_ui_controller;
pub mod live_fetch_pipeline;
pub mod local_ai_copilot;
pub mod site_compat_harness;
pub mod top20_conquest_harness;
pub mod unified_conquest_engine;
pub mod x9_sync_vault;
pub mod x9_tab_teleport;
