// SPDX-License-Identifier: GPL-3.0-only
//! The rules the kernel applies to programs, as pure functions over plain data: which
//! caller may activate, acknowledge or query which incarnation, which private pages a
//! retiring run may give back and a successor may restore (`app_resource_state`), and
//! what a valid BOOT catalog looks like (`app_catalog_state`). The kernel keeps the
//! mechanism (page tables, tasks, locks) and calls these; host tests include the same
//! files (`tests/app_resource_state.rs`, `tests/boot_app_catalog.rs`,
//! `tests/app_resources_runtime.rs`).
#![no_std]
extern crate alloc;

pub mod app_catalog_state;
pub mod app_resource_state;
