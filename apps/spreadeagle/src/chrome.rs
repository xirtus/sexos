// SPDX-License-Identifier: GPL-3.0-only
//! Spreadeagle's menus (File, Edit, Insert, Format, Data, Chart, View, Help) and
//! toolbar, drawn by the office apps' shared chrome (`sex_office::chrome`). Each item
//! names the key it stands for, so a menu and its shortcut run the same code.
pub use sex_office::chrome::*;

/// Set-1 codes Spreadeagle's menus use beyond the shared ones.
mod d {
    pub const ONE: u8 = 0x02; pub const THREE: u8 = 0x04; pub const FOUR: u8 = 0x05;
    pub const FIVE: u8 = 0x06; pub const GRAVE: u8 = 0x29; pub const J: u8 = 0x24; pub const Q: u8 = 0x10;
}

const FILE: &[Item] = &[
    Some(("Open…", "Ctrl+O", ctrl(k::O))),
    None,
    Some(("Save", "Ctrl+S", ctrl(k::S))),
    Some(("Save As…", "Ctrl+Shift+S", ctrl_shift(k::S))),
    None,
    Some(("Export as PDF", "Ctrl+P", ctrl(k::P))),
];
const EDIT: &[Item] = &[
    Some(("Undo", "Ctrl+Z", ctrl(k::Z))),
    Some(("Redo", "Ctrl+Y", ctrl(k::Y))),
    None,
    Some(("Cut", "Ctrl+X", ctrl(k::X))),
    Some(("Copy", "Ctrl+C", ctrl(k::C))),
    Some(("Paste", "Ctrl+V", ctrl(k::V))),
    Some(("Paste as Text", "Ctrl+Shift+V", ctrl_shift(k::V))),
    None,
    Some(("Fill Down", "Ctrl+D", ctrl(k::D))),
    Some(("Fill Right", "Ctrl+R", ctrl(k::R))),
    None,
    Some(("Find…", "Ctrl+F", ctrl(k::F))),
    Some(("Find and Replace…", "Ctrl+H", ctrl(k::H))),
    Some(("Go to Cell…", "Ctrl+G", ctrl(k::G))),
];
const INSERT: &[Item] = &[
    Some(("Rows or Columns…", "Ctrl+Shift+=", ctrl_shift(k::EQUAL))),
    Some(("Delete Rows or Columns…", "Ctrl+-", ctrl(k::MINUS))),
    None,
    Some(("Function…", "Ctrl+Shift+I", ctrl_shift(k::I))),
    Some(("AutoSum", "Ctrl+Shift+T", ctrl_shift(k::T))),
    None,
    Some(("Chart…", "Ctrl+Shift+M", ctrl_shift(k::M))),
    Some(("Quick Column Chart", "Ctrl+Shift+C", ctrl_shift(k::C))),
];
const FORMAT: &[Item] = &[
    Some(("Bold", "Ctrl+B", ctrl(k::B))),
    Some(("Italic", "Ctrl+I", ctrl(k::I))),
    Some(("Underline", "Ctrl+U", ctrl(k::U))),
    None,
    Some(("Number", "Ctrl+Shift+1", ctrl_shift(d::ONE))),
    Some(("Currency", "Ctrl+Shift+4", ctrl_shift(d::FOUR))),
    Some(("Percentage", "Ctrl+Shift+5", ctrl_shift(d::FIVE))),
    Some(("Date", "Ctrl+Shift+3", ctrl_shift(d::THREE))),
    Some(("General", "Ctrl+Shift+`", ctrl_shift(d::GRAVE))),
    None,
    Some(("Wrap Text", "Ctrl+Shift+U", ctrl_shift(k::U))),
    Some(("Fit Column Width", "Ctrl+Alt+C", ctrl_alt(k::C))),
    Some(("Fit Row Height", "Ctrl+Alt+R", ctrl_alt(k::R))),
];
const DATA: &[Item] = &[
    Some(("Sort A to Z", "Ctrl+Shift+A", ctrl_shift(k::A))),
    Some(("Sort Z to A", "Ctrl+Shift+D", ctrl_shift(k::D))),
    Some(("Sort by Several Columns…", "Ctrl+Shift+J", ctrl_shift(d::J))),
    None,
    Some(("AutoFilter", "Ctrl+Shift+L", ctrl_shift(k::L))),
    Some(("Filter Values…", "Ctrl+Shift+O", ctrl_shift(k::O))),
    Some(("Filter Like This Cell", "Ctrl+Shift+E", ctrl_shift(k::E))),
    Some(("Filter Condition…", "Ctrl+Shift+K", ctrl_shift(k::K))),
    None,
    Some(("Choice List…", "Ctrl+Alt+L", ctrl_alt(k::L))),
    Some(("Freeze Panes", "Ctrl+Shift+F", ctrl_shift(k::F))),
];
const CHART: &[Item] = &[
    Some(("Insert Chart…", "Ctrl+Shift+M", ctrl_shift(k::M))),
    Some(("Edit Chart…", "Ctrl+Shift+Q", ctrl_shift(d::Q))),
];
const VIEW: &[Item] = &[
    Some(("Import Warnings", "Ctrl+Shift+W", ctrl_shift(k::W))),
];
const HELP: &[Item] = &[
    Some(("Keyboard Shortcuts", "Ctrl+Shift+/", ctrl_shift(k::SLASH))),
];

pub const MENUS: &[Menu] = &[
    ("File", FILE), ("Edit", EDIT), ("Insert", INSERT), ("Format", FORMAT),
    ("Data", DATA), ("Chart", CHART), ("View", VIEW), ("Help", HELP),
];

pub const BUTTONS: &[Button] = &[
    Some((Face::Icon("folder-open"), "Open (Ctrl+O)", ctrl(k::O))),
    Some((Face::Icon("save"), "Save (Ctrl+S)", ctrl(k::S))),
    None,
    Some((Face::Icon("undo"), "Undo (Ctrl+Z)", ctrl(k::Z))),
    Some((Face::Icon("redo"), "Redo (Ctrl+Y)", ctrl(k::Y))),
    None,
    Some((Face::Icon("cut"), "Cut (Ctrl+X)", ctrl(k::X))),
    Some((Face::Icon("copy"), "Copy (Ctrl+C)", ctrl(k::C))),
    Some((Face::Icon("paste"), "Paste (Ctrl+V)", ctrl(k::V))),
    None,
    Some((Face::Bold, "Bold (Ctrl+B)", ctrl(k::B))),
    Some((Face::Italic, "Italic (Ctrl+I)", ctrl(k::I))),
    Some((Face::Underline, "Underline (Ctrl+U)", ctrl(k::U))),
    None,
    Some((Face::Icon("calculator"), "Insert Function (Ctrl+Shift+I)", ctrl_shift(k::I))),
    Some((Face::Icon("plus"), "AutoSum (Ctrl+Shift+T)", ctrl_shift(k::T))),
    Some((Face::Icon("arrow-up"), "Sort A to Z (Ctrl+Shift+A)", ctrl_shift(k::A))),
    Some((Face::Icon("arrow-down"), "Sort Z to A (Ctrl+Shift+D)", ctrl_shift(k::D))),
    Some((Face::Icon("list"), "AutoFilter (Ctrl+Shift+L)", ctrl_shift(k::L))),
    Some((Face::Icon("image"), "Insert Chart (Ctrl+Shift+M)", ctrl_shift(k::M))),
    None,
    Some((Face::Icon("search"), "Find (Ctrl+F)", ctrl(k::F))),
];
