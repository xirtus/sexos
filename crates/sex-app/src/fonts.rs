// SPDX-License-Identifier: GPL-3.0-only
//! The program's font stack: the faces Geist lacks, read from the system font pack the
//! kernel maps into every program (`sex_pdx::fonts`), parsed one script at a time on
//! first use (`sex_font::stack`). Every text drawer of a program shares this one stack.
use sex_font::stack::Stack;

static mut STACK: Stack = Stack::new();
static mut READY: bool = false;

/// The stack, set up on first use with the font pack and the Han shapes of the
/// person's language (`locale.language`). A program is one task, so one user.
pub fn stack() -> &'static mut Stack {
    let s = unsafe { &mut *core::ptr::addr_of_mut!(STACK) };
    let ready = unsafe { &mut *core::ptr::addr_of_mut!(READY) };
    if !*ready {
        *ready = true;
        #[cfg(target_os = "none")]
        {
            if let Some(pack) = sex_pdx::fonts::pack() { s.set_pack(pack); }
            if let Ok(v) = crate::settings::get(sex_config::id::LANGUAGE) {
                if let Some(tag) = sex_config::LANGUAGES.get(v as usize) { s.set_language(tag); }
            }
        }
    }
    s
}

/// Follows a language change (call when `locale.language` changes): Han characters
/// take that language's shapes from the next frame on.
pub fn set_language(tag: &str) { stack().set_language(tag); }

/// A face the stack already parsed (after [`stack`]`().pick` named it), for as long
/// as the program runs.
pub fn face(face: sex_font::stack::Face) -> Option<&'static sex_font::Font<'static>> {
    unsafe { (*core::ptr::addr_of!(STACK)).get(face) }
}

/// The face and glyph that draw `ch` when the program's own face (`primary`) lacks it.
/// The number is 0 for `primary`, else the stack face's number plus one (for glyph
/// cache keys and kerning, which only applies within one face).
pub fn pick<'a>(primary: &'a sex_font::Font<'static>, ch: char, bold: bool) -> Option<(&'a sex_font::Font<'static>, sex_font::GlyphId, u8)> {
    if let Some(id) = primary.glyph(ch as u32) { return Some((primary, id, 0)); }
    if let Some((f, id)) = stack().pick(ch, bold) {
        if let Some(font) = face(f) { return Some((font, id, f as u8 + 1)); }
    }
    primary.glyph('?' as u32).map(|id| (primary, id, 0))
}
