// SPDX-License-Identifier: GPL-3.0-only
//! Vellum's menus (File, Edit, View, Go, Annotate, Form, Help) and toolbar, drawn by
//! the office apps' shared chrome (`sex_office::chrome`). Each item names the key it
//! stands for, so a menu and its shortcut run the same code.
pub use sex_office::chrome::*;

/// Set-1 codes Vellum's menus use beyond the shared ones.
mod d {
    pub const ONE: u8 = 0x02; pub const ZERO: u8 = 0x0B; pub const RIGHT: u8 = 0x4D; pub const LEFT: u8 = 0x4B;
    pub const HOME: u8 = 0x47; pub const END: u8 = 0x4F; pub const F3: u8 = 0x3D;
}

const FILE: &[Item] = &[
    Some(("Open…", "Ctrl+O", ctrl(k::O))),
    None,
    Some(("Save", "Ctrl+S", ctrl(k::S))),
    Some(("Save As…", "Ctrl+Shift+S", ctrl_shift(k::S))),
];
const EDIT: &[Item] = &[
    Some(("Undo", "Ctrl+Z", ctrl(k::Z))),
    Some(("Redo", "Ctrl+Shift+Z", ctrl_shift(k::Z))),
    None,
    Some(("Copy", "Ctrl+C", ctrl(k::C))),
    Some(("Select All on Page", "Ctrl+A", ctrl(k::A))),
    None,
    Some(("Find…", "Ctrl+F", ctrl(k::F))),
    Some(("Find Next", "F3", plain(d::F3))),
    Some(("Match Case (while finding)", "Ctrl+Shift+M", ctrl_shift(k::M))),
];
const VIEW: &[Item] = &[
    Some(("Zoom In", "+", plain(k::EQUAL))),
    Some(("Zoom Out", "-", plain(k::MINUS))),
    Some(("Fit Width", "0", plain(d::ZERO))),
    Some(("Fit Page", "F", plain(k::F))),
    Some(("Actual Size", "1", plain(d::ONE))),
    None,
    Some(("Thumbnails", "T", plain(k::T))),
    Some(("Outline", "O", plain(k::O))),
    Some(("Annotations", "Ctrl+L", ctrl(k::L))),
];
const GO: &[Item] = &[
    Some(("Next Page", "Right", plain(d::RIGHT))),
    Some(("Previous Page", "Left", plain(d::LEFT))),
    Some(("First Page", "Home", plain(d::HOME))),
    Some(("Last Page", "End", plain(d::END))),
];
const ANNOTATE: &[Item] = &[
    Some(("Highlight", "Ctrl+H", ctrl(k::H))),
    Some(("Next Highlight Colour", "Ctrl+Shift+H", ctrl_shift(k::H))),
    Some(("Next Highlight Opacity", "Ctrl+Shift+O", ctrl_shift(k::O))),
    None,
    Some(("Choose a Region", "Ctrl+R", ctrl(k::R))),
    Some(("Sticky Note…", "Ctrl+N", ctrl(k::N))),
    Some(("Visual Signature…", "Ctrl+Shift+G", ctrl_shift(k::G))),
];
const FORM: &[Item] = &[
    Some(("Fill In Form", "Ctrl+E", ctrl(k::E))),
    None,
    Some(("Add Signature Field", "Ctrl+Shift+D", ctrl_shift(k::D))),
    Some(("Check Signatures", "Ctrl+Shift+V", ctrl_shift(k::V))),
];
const HELP: &[Item] = &[
    Some(("Keyboard Shortcuts", "Ctrl+Shift+/", ctrl_shift(k::SLASH))),
];

pub const MENUS: &[Menu] = &[
    ("File", FILE), ("Edit", EDIT), ("View", VIEW), ("Go", GO), ("Annotate", ANNOTATE), ("Form", FORM), ("Help", HELP),
];

pub const BUTTONS: &[Button] = &[
    Some((Face::Icon("folder-open"), "Open (Ctrl+O)", ctrl(k::O))),
    Some((Face::Icon("save"), "Save (Ctrl+S)", ctrl(k::S))),
    None,
    Some((Face::Icon("undo"), "Undo (Ctrl+Z)", ctrl(k::Z))),
    Some((Face::Icon("redo"), "Redo (Ctrl+Shift+Z)", ctrl_shift(k::Z))),
    None,
    Some((Face::Icon("chevron-left"), "Previous Page (Left)", plain(d::LEFT))),
    Some((Face::Icon("chevron-right"), "Next Page (Right)", plain(d::RIGHT))),
    Some((Face::Icon("minus"), "Zoom Out (-)", plain(k::MINUS))),
    Some((Face::Icon("plus"), "Zoom In (+)", plain(k::EQUAL))),
    Some((Face::Icon("grid"), "Thumbnails (T)", plain(k::T))),
    Some((Face::Icon("list"), "Outline (O)", plain(k::O))),
    None,
    Some((Face::Icon("edit"), "Highlight (Ctrl+H)", ctrl(k::H))),
    Some((Face::Icon("file-text"), "Sticky Note (Ctrl+N)", ctrl(k::N))),
    Some((Face::Icon("check"), "Fill In Form (Ctrl+E)", ctrl(k::E))),
    None,
    Some((Face::Icon("search"), "Find (Ctrl+F)", ctrl(k::F))),
];
