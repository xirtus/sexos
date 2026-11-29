// SPDX-License-Identifier: GPL-3.0-only
//! What every document program does the same way: KDE Plasma's file shortcuts, Save,
//! Save As and Open through Loom (the system file dialog, [`crate::files::pick`]), and
//! the question a window with unsaved changes asks before it closes.
//!
//! A program keeps its own document and its own drawing; this module only decides. The
//! usual shape:
//!
//! ```ignore
//! match doc::command(key) {
//!     Some(doc::Command::Save) => match doc::save_target(window, current.as_deref(), b"Untitled.txt") { .. },
//!     Some(doc::Command::SaveAs) => match doc::save_as_target(window, b"Untitled.txt") { .. },
//!     Some(doc::Command::Open) => if dirty { ask = Some(doc::Unsaved::Pending(Then::Open)) } else { .. },
//!     ..
//! }
//! ```
//!
//! On `Event::Close` with unsaved changes the program calls [`decline_close`] and shows
//! the question ([`UNSAVED_TITLE`], [`unsaved_message`], [`UNSAVED_BUTTONS`]); keys go
//! to [`unsaved_key`]. Shell's next Close after a decline is final, as in KDE.
use crate::{files, Window};
use alloc::{format, string::String, vec::Vec};
use sex_pdx::app_key::Key;

/// Set-1 scan codes of the letters the shortcuts use (the US position, as KDE's defaults).
pub mod key {
    pub const ESC: u8 = 0x01;
    pub const ENTER: u8 = 0x1C;
    pub const TAB: u8 = 0x0F;
    pub const N: u8 = 0x31;
    pub const O: u8 = 0x18;
    pub const S: u8 = 0x1F;
    pub const W: u8 = 0x11;
    pub const Q: u8 = 0x10;
    pub const D: u8 = 0x20;
    pub const C: u8 = 0x2E;
    pub const LEFT: u8 = 0x4B;
    pub const RIGHT: u8 = 0x4D;
}

/// A file command, from KDE Plasma's standard shortcuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Ctrl+N
    New,
    /// Ctrl+O
    Open,
    /// Ctrl+S
    Save,
    /// Ctrl+Shift+S
    SaveAs,
    /// Ctrl+W: close the document (the window, for one-document programs).
    Close,
    /// Ctrl+Q
    Quit,
}

/// The file command `k` is, if any.
pub fn command(k: Key) -> Option<Command> {
    if !k.control || k.alt { return None; }
    Some(match (k.code, k.shift) {
        (key::S, true) => Command::SaveAs,
        (key::S, false) => Command::Save,
        (key::O, false) => Command::Open,
        (key::N, false) => Command::New,
        (key::W, false) => Command::Close,
        (key::Q, false) => Command::Quit,
        _ => return None,
    })
}

/// Where Ctrl+S writes: the document's own file when it has one the person chose,
/// otherwise wherever they choose now in the Save As dialog.
pub fn save_target(window: &mut Window, current: Option<&[u8]>, suggestion: &[u8]) -> Result<Vec<u8>, files::Error> {
    match current {
        Some(path) if !path.is_empty() => Ok(path.to_vec()),
        _ => save_as_target(window, suggestion),
    }
}

/// Ctrl+Shift+S: Loom's Save As dialog, with `suggestion` (a name, no folder) filled in.
/// The answer is a path this run may now write (`@/...`). Err when cancelled.
pub fn save_as_target(window: &mut Window, suggestion: &[u8]) -> Result<Vec<u8>, files::Error> {
    let mut out = [0u8; sex_pdx::fs::PATH_BYTES];
    files::pick(window, files::Pick::Save, suggestion, &mut out).map(|p| p.to_vec())
}

/// Ctrl+O: Loom's Open dialog. The answer is a path this run may now read and write.
pub fn open_target(window: &mut Window) -> Result<Vec<u8>, files::Error> {
    let mut out = [0u8; sex_pdx::fs::PATH_BYTES];
    files::pick(window, files::Pick::Open, b"", &mut out).map(|p| p.to_vec())
}

/// The last part of a path, for titles and the Save As suggestion.
pub fn file_name(path: &[u8]) -> &[u8] { path.rsplit(|b| *b == b'/').next().unwrap_or(path) }

/// Shell asked to close while there are unsaved changes: keep the window open this once
/// (the person's next Close is final) so the program can ask.
pub fn decline_close(window: &Window) {
    for _ in 0..200 {
        match sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, sex_pdx::app_lifecycle::OP_APP_CLOSE_DECLINED,
            window.target as u64, window.task as u64, sex_pdx::app_lifecycle::DECLINE_UNSAVED) {
            Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
            _ => return,
        }
    }
}

/// The person's answer to the unsaved-changes question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer { Save, Discard, Cancel }

/// The question's title, message and buttons, worded as KDE's.
pub const UNSAVED_TITLE: &str = "Close Document";
pub fn unsaved_message(name: &str) -> String {
    format!("The document \u{201C}{name}\u{201D} has been modified.\nDo you want to save your changes or discard them?")
}
/// Left to right, the default (Save) last as KDE draws it.
pub const UNSAVED_BUTTONS: [(&str, Answer); 3] = [("Discard", Answer::Discard), ("Cancel", Answer::Cancel), ("Save", Answer::Save)];

/// A key while the question is up: Enter or Ctrl+S saves, Esc cancels, Ctrl+D or Alt+D
/// discards (KDE's accelerator), and the letters S, D, C on their own.
pub fn unsaved_key(k: Key) -> Option<Answer> {
    match k.code {
        key::ENTER => Some(Answer::Save),
        key::ESC => Some(Answer::Cancel),
        key::S => Some(Answer::Save),
        key::D => Some(Answer::Discard),
        key::C if !k.control => Some(Answer::Cancel),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ctrl(code: u8, shift: bool) -> Key { Key::new(code, shift, true) }

    #[test]
    fn kde_shortcuts() {
        assert_eq!(command(ctrl(key::S, false)), Some(Command::Save));
        assert_eq!(command(ctrl(key::S, true)), Some(Command::SaveAs));
        assert_eq!(command(ctrl(key::O, false)), Some(Command::Open));
        assert_eq!(command(ctrl(key::N, false)), Some(Command::New));
        assert_eq!(command(ctrl(key::W, false)), Some(Command::Close));
        assert_eq!(command(Key::new(key::S, false, false)), None);
        assert_eq!(command(ctrl(key::S, false).with_alt(true)), None);
    }

    #[test]
    fn unsaved_keys() {
        assert_eq!(unsaved_key(Key::new(key::ENTER, false, false)), Some(Answer::Save));
        assert_eq!(unsaved_key(Key::new(key::ESC, false, false)), Some(Answer::Cancel));
        assert_eq!(unsaved_key(Key::new(key::D, false, true)), Some(Answer::Discard));
        assert!(unsaved_message("a.docx").contains("\u{201C}a.docx\u{201D}"));
        assert_eq!(file_name(b"@/home/me/a.docx"), b"a.docx");
    }
}
