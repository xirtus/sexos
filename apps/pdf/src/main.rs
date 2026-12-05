// SPDX-License-Identifier: GPL-3.0-only
//! PDF: reads PDF documents. `run pdf NAME.pdf` opens a file in the program's folder;
//! with no name it opens `welcome.pdf`, writing it there first if it is missing.
//!
//! The first ordinary `std` program: hayro parses and renders the pages (pure Rust,
//! vello_cpu underneath), std::fs reads the file, and the window shows the page.
//!
//! Keys: Right, Space, Page Down or N for the next page; Left, Page Up or P for the
//! previous one; Home and End for the first and last; Up and Down scroll a page taller
//! than the window; + and - zoom, 0 or W fits the page to the window's width, F fits
//! the whole page, 1 shows it at 100 %. Ctrl+F finds text (Enter, Ctrl+G or F3 for the
//! next hit, Shift for the one before, Escape closes the bar); T shows page thumbnails and
//! O the document's outline, where Up, Down and Enter choose.
//!
//! Annotating (Vellum, through vellum-edit): Ctrl+H highlights the found word, or the
//! region chosen with Ctrl+R (arrows move it, Shift+arrows size it, Enter highlights);
//! Ctrl+N writes a sticky note there (type, Enter); Ctrl+L lists the page's annotations
//! (Up, Down, Delete removes one). Ctrl+E fills the form: Ctrl+Down for the next
//! field (or Tab, where Shell passes it on), Ctrl+Up for the one before, type into text fields, Space ticks a
//! checkbox, Escape ends. Ctrl+S saves every change as an incremental update appended
//! to the file (its original bytes stay as they were) and shows the file as saved.
//! Ctrl+Z and Ctrl+Shift+Z undo/redo committed form-field edits and annotation
//! markup before saving.
//! Ctrl+Shift+G places a typed visual signature. It is visible markup, not a
//! cryptographically verified digital signature. Ctrl+Shift+/ opens Vellum's
//! keyboard reference; Escape closes it.
//!
//! `vellum --thumb @IN @OUT SIZE` opens no window: it writes the first page, on white, as
//! a thumbnail (the format is in the `thumb` module).
mod sample;
#[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
mod marks;
#[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
mod history;
#[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
mod recovery;
#[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
mod thumb;
// The pure parts, and those that need only hayro, build and are tested on the host too.
#[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
mod render;
#[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
mod search;
#[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
mod select;
#[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
mod zoom;
#[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
mod text;
#[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
mod outline;
#[allow(dead_code)]
mod annotations;
#[allow(dead_code)]
mod toc_search;
#[allow(dead_code)]
pub mod pdf_forms;
#[allow(dead_code)]
pub mod pdf_redact;
#[allow(dead_code)]
pub mod vellum_forms_ui;
#[cfg(target_os = "hermit")]
mod chrome;
#[cfg(target_os = "hermit")]
mod viewer;

fn main() {
    #[cfg(target_os = "hermit")]
    viewer::main();
}
