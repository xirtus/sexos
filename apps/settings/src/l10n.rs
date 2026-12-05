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
    #[cfg(test)]
    {
        std::thread_local! { static CACHE: core::cell::RefCell<std::collections::BTreeMap<usize, &'static Strings>> = Default::default(); }
        return CACHE.with(|c| *c.borrow_mut().entry(index).or_insert_with(|| alloc::boxed::Box::leak(alloc::boxed::Box::new(Strings::system(sex_l10n::LANGUAGES[index].tag)))));
    }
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

/// The language Tatami's own words are shown in (index into `sex_l10n::LANGUAGES`).
#[cfg(not(test))]
static mut UI: usize = ENGLISH;
// Host tests run in parallel threads, each drawing its own Tatami.
#[cfg(test)]
std::thread_local! { static UI: core::cell::Cell<usize> = const { core::cell::Cell::new(ENGLISH) }; }

/// Sets the language of Tatami's own words (`locale.language` changed).
pub fn set_ui(index: usize) {
    let index = if index < sex_l10n::LANGUAGES.len() { index } else { ENGLISH };
    #[cfg(not(test))]
    unsafe { UI = index; }
    #[cfg(test)]
    UI.with(|u| u.set(index));
}

fn ui_language() -> usize {
    #[cfg(not(test))]
    return unsafe { UI };
    #[cfg(test)]
    return UI.with(|u| u.get());
}

/// The catalogue id of an English interface label: `ui-` and the words in lower case
/// joined by `-` ("Language & Region" is `ui-language-region`).
pub fn ui_id(english: &str) -> String {
    let mut id = String::from("ui");
    let mut gap = true;
    for c in english.chars() {
        if c.is_ascii_alphanumeric() {
            if gap { id.push('-'); gap = false; }
            id.push(c.to_ascii_lowercase());
        } else {
            gap = true;
        }
    }
    id
}

/// Catalogue text `id` in the language Tatami speaks; English shows `english` as is.
pub fn word(id: &str, english: &'static str) -> alloc::borrow::Cow<'static, str> {
    let lang = ui_language();
    if lang == ENGLISH { return alloc::borrow::Cow::Borrowed(english); }
    let s = strings(lang);
    if s.has_local(id) { alloc::borrow::Cow::Owned(s.get(id)) } else { alloc::borrow::Cow::Borrowed(english) }
}

/// An English interface label in the language Tatami speaks. English costs nothing
/// (the label itself); a label the language has no word for yet stays English.
pub fn ui(english: &'static str) -> alloc::borrow::Cow<'static, str> {
    let lang = ui_language();
    if lang == ENGLISH || english.is_empty() { return alloc::borrow::Cow::Borrowed(english); }
    let s = strings(lang);
    let id = ui_id(english);
    if s.has_local(&id) { alloc::borrow::Cow::Owned(s.get(&id)) } else { alloc::borrow::Cow::Borrowed(english) }
}
