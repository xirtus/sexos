// SPDX-License-Identifier: GPL-3.0-only
//! The laptop half of power: what the firmware's numbers mean, without the firmware.
//!
//! `servers/sexacpi` runs the AML; this crate holds the parts that can be tested on the
//! host: the ACPI embedded controller protocol (over any port pair), battery arithmetic
//! (`_BST`/`_BIX` to a percentage, time left and wear), backlight steps from `_BCL`, thermal
//! trip checks, `_CRS` resource parsing, CPU power profiles, ACPI-WMI `_WDG` parsing, and
//! the vendor WMI protocols (Alienware AWCC fans/profiles, Dell hotkey events, ASUS
//! thermal modes, charge limit, keyboard light and hotkeys).
#![cfg_attr(not(test), no_std)]

pub mod als_autobright;
pub mod asus;
pub mod awcc;
pub mod backlight;
pub mod battery;
pub mod battery_health;
pub mod dell_smbios;
pub mod dell_wmi;
pub mod dgpu_policy;
pub mod ec;
pub mod amd_gpio;
pub mod intel_gpio;
pub mod profile;
pub mod resources;
pub mod smbios;
pub mod thermal;
pub mod wmi;
