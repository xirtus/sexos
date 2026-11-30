// SPDX-License-Identifier: GPL-3.0-only
//! The Shell's own code, by area.
//!
//! Everything here was one file (main.rs) until 2026-11-30. `main.rs` keeps the
//! entry point and the event loop; each area has a module below. A module sees
//! the whole Shell through `use crate::*;`, and what it offers the others is
//! `pub(crate)`. New code goes in the module of its area and stays private
//! unless another file calls it. State, constants and types that only one
//! module uses live in that module; `state.rs`, `consts.rs` and `types.rs` hold
//! what several share.
mod types;
mod consts;
mod state;
mod app_io;
mod app_lifecycle;
mod app_surfaces;
mod display_client;
mod surfaces;
mod scenes;
mod atlas;
mod overview;
mod tiling;
mod wm_glue;
mod frames;
mod frame_tabs;
mod focus;
mod drag_resize;
mod hit_test;
mod click;
mod pointer;
mod input;
mod tray;
mod capture;
mod notifications;
mod bell;
mod palette;
mod launcher_glue;
mod programs;
mod power;
mod builtin_windows;
mod linen_panel;
mod quil_panel;
mod collar;
mod mesh;
mod yarn;
mod appearance;
mod a11y_tree;
mod layout_snapshot;
mod proofs_desktop;
mod proofs_atlas;
mod proofs_palette;
mod proofs_panels;
mod proofs_browser;

pub(crate) use self::types::*;
pub(crate) use self::consts::*;
pub(crate) use self::state::*;
pub(crate) use self::app_io::*;
pub(crate) use self::app_lifecycle::*;
pub(crate) use self::app_surfaces::*;
pub(crate) use self::display_client::*;
pub(crate) use self::surfaces::*;
pub(crate) use self::scenes::*;
pub(crate) use self::atlas::*;
pub(crate) use self::overview::*;
pub(crate) use self::tiling::*;
pub(crate) use self::wm_glue::*;
pub(crate) use self::frames::*;
pub(crate) use self::frame_tabs::*;
pub(crate) use self::focus::*;
pub(crate) use self::drag_resize::*;
pub(crate) use self::hit_test::*;
pub(crate) use self::click::*;
pub(crate) use self::pointer::*;
pub(crate) use self::input::*;
pub(crate) use self::tray::*;
pub(crate) use self::capture::*;
pub(crate) use self::notifications::*;
pub(crate) use self::bell::*;
pub(crate) use self::palette::*;
pub(crate) use self::launcher_glue::*;
pub(crate) use self::programs::*;
pub(crate) use self::power::*;
pub(crate) use self::builtin_windows::*;
pub(crate) use self::linen_panel::*;
pub(crate) use self::quil_panel::*;
pub(crate) use self::collar::*;
pub(crate) use self::mesh::*;
pub(crate) use self::yarn::*;
pub(crate) use self::appearance::*;
pub(crate) use self::a11y_tree::*;
pub(crate) use self::layout_snapshot::*;
pub(crate) use self::proofs_desktop::*;
pub(crate) use self::proofs_atlas::*;
pub(crate) use self::proofs_palette::*;
pub(crate) use self::proofs_panels::*;
pub(crate) use self::proofs_browser::*;
