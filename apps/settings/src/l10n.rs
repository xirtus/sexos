// SPDX-License-Identifier: GPL-3.0-only
//! Tatami's words in the person's language: the system catalogue (`sex_l10n`) for one
//! language at a time, parsed when the language changes and kept until it changes again.
use alloc::string::String;
use sex_l10n::{Arg, Strings};

static mut CURRENT: Option<(usize, Strings)> = None;

/// Index into `sex_l10n::LANGUAGES` of English, the language every catalogue falls back to.
pub const ENGLISH: usize = 0;

/// The strings of language `index` (into `sex_l10n::LANGUAGES`).
pub fn strings(index: usize) -> &'static Strings {
    let index = if index < sex_l10n::LANGUAGES.len() { index } else { ENGLISH };
    // SAFETY: Tatami draws from one task; the slot is replaced only here.
    unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(CURRENT);
        if slot.as_ref().map(|(i, _)| *i) != Some(index) {
            *slot = Some((index, Strings::system(sex_l10n::LANGUAGES[index].tag)));
        }
        &slot.as_ref().unwrap().1
    }
}

/// Message `id` in language `index`.
pub fn t(index: usize, id: &str) -> String { strings(index).get(id) }

/// Message `id` with arguments in language `index`.
pub fn tf(index: usize, id: &str, args: &[(&str, Arg)]) -> String { strings(index).format(id, args) }

/// Index of `tag` in `sex_l10n::LANGUAGES`.
pub fn index_of(tag: &str) -> Option<usize> { sex_l10n::LANGUAGES.iter().position(|l| l.tag == tag) }
