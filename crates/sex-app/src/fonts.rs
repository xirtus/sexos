// SPDX-License-Identifier: GPL-3.0-only
//! The program's font stack: the faces Geist lacks, read from the system font pack the
//! kernel maps into every program (`sex_pdx::fonts`), parsed one script at a time on
//! first use (`sex_font::stack`). Every text drawer of a program shares this one stack;
//! [`install`] (run by `Window::open`) tells it where the pack and language come from.

/// Points the program's stack at the font pack and the person's language
/// (`locale.language`). Cheap: nothing is read until a face lacks a character.
pub fn install() { sex_font::stack::set_source(source); }

fn source(_s: &mut sex_font::stack::Stack) {
    #[cfg(target_os = "none")]
    {
        if !_s.has_pack() { if let Some(pack) = sex_pdx::fonts::pack() { _s.set_pack(pack); } }
        if let Ok(v) = crate::settings::get(sex_config::id::LANGUAGE) {
            if let Some(tag) = sex_config::LANGUAGES.get(v as usize) { _s.set_language(tag); }
        }
    }
}

/// Follows a language change: Han characters take that language's shapes from the
/// next frame on.
pub fn set_language(tag: &str) { sex_font::stack::set_language(tag); }

/// See [`sex_font::stack::pick`].
pub use sex_font::stack::{pick, picked as face_of};
