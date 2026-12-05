// SPDX-License-Identifier: GPL-3.0-only
//! Weft's strings: the shared SexOS localization layer (`sex-l10n`: Fluent catalogues,
//! CLDR plurals, English fallback) with Weft's own button, menu and dialog strings
//! already added. See `sex_l10n::fluent` for the syntax.
use core::ops::{Deref, DerefMut};

pub use sex_l10n::{plural, Arg, Catalog, Problem};

/// Weft's own strings (buttons, menus, the command palette, dialogs).
pub const WEFT_EN: &str = include_str!("../i18n/en.ftl");
pub const WEFT_DE: &str = include_str!("../i18n/de.ftl");

/// Weft's own catalogues by language tag.
pub const WEFT: &[(&str, &str)] = &[("en", WEFT_EN), ("de", WEFT_DE)];

/// The program's strings: its language's catalogue over English, with Weft's own.
#[derive(Clone, Debug)]
pub struct Strings(pub sex_l10n::Strings);

impl Default for Strings {
    fn default() -> Self { Strings::new("en") }
}

impl Strings {
    /// Strings in `language` (a BCP 47 tag such as `de` or `pt-BR`), with Weft's own.
    pub fn new(language: &str) -> Strings {
        let mut s = sex_l10n::Strings::new(language);
        s.add_set(WEFT);
        Strings(s)
    }
    /// Strings in `language` with Weft's own and the shared system catalogue (setup,
    /// languages, what every app is).
    pub fn system(language: &str) -> Strings {
        let mut s = Strings::new(language);
        s.0.add_set(sex_l10n::catalogs::SYSTEM);
        s
    }
}

impl Deref for Strings {
    type Target = sex_l10n::Strings;
    fn deref(&self) -> &sex_l10n::Strings { &self.0 }
}
impl DerefMut for Strings {
    fn deref_mut(&mut self) -> &mut sex_l10n::Strings { &mut self.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FTL: &str = "\
# Comment
-brand = SexOS
hello = Hello, { $name }!
welcome = Welcome to { -brand }
    on two lines.
files = { $count ->
    [0] Nothing selected
    [one] One file selected
   *[other] { $count } files selected
}
save = Save
    .tooltip = Write the file to disk
braces = Literal {\"{\"} brace
";
    #[test]
    fn messages_terms_attributes_and_plurals() {
        let mut s = Strings::new("en");
        assert!(s.add("en", FTL).is_empty());
        assert_eq!(s.format("hello", &[("name", "Andreas".into())]), "Hello, Andreas!");
        assert_eq!(s.get("welcome"), "Welcome to SexOS\non two lines.");
        assert_eq!(s.format("files", &[("count", 0usize.into())]), "Nothing selected");
        assert_eq!(s.format("files", &[("count", 1usize.into())]), "One file selected");
        assert_eq!(s.format("files", &[("count", 7usize.into())]), "7 files selected");
        assert_eq!(s.get("save.tooltip"), "Write the file to disk");
        assert_eq!(s.get("braces"), "Literal { brace");
        assert_eq!(s.get("missing-id"), "missing-id");
    }
    #[test]
    fn german_falls_back_to_english_and_weft_ships_german() {
        let mut s = Strings::new("de");
        s.add("en", "only-en = Only English\n");
        s.add("de", "hello = Hallo\n");
        assert_eq!(s.get("hello"), "Hallo");
        assert_eq!(s.get("only-en"), "Only English");
        assert_eq!(s.get("weft-ok"), "OK");
        assert_eq!(s.get("weft-cancel"), "Abbrechen");
    }
    #[test]
    fn system_strings_come_with_weft_strings() {
        let s = Strings::system("de");
        assert_eq!(s.get("weft-save"), "Speichern");
        assert_eq!(s.get("language-title"), "Sprache");
    }
    #[test]
    fn plural_rules() {
        assert_eq!(plural("en", 1.0), "one");
        assert_eq!(plural("fr", 0.0), "one");
        assert_eq!(plural("ru", 21.0), "one");
        assert_eq!(plural("ru", 3.0), "few");
        assert_eq!(plural("ru", 11.0), "many");
        assert_eq!(plural("sh", 11.0), "other");
        assert_eq!(plural("pl", 22.0), "few");
        assert_eq!(plural("pl", 25.0), "many");
        assert_eq!(plural("ar", 0.0), "zero");
        assert_eq!(plural("ar", 105.0), "few");
        assert_eq!(plural("ja", 1.0), "other");
        assert_eq!(plural("ko", 1.0), "other");
        assert_eq!(plural("tr", 1.0), "one");
    }
    #[test]
    fn every_weft_message_has_a_german_translation() {
        let mut en = Catalog::default();
        assert!(en.add_ftl(WEFT_EN).is_empty());
        let mut de = Catalog::default();
        assert!(de.add_ftl(WEFT_DE).is_empty());
        for id in en.ids() { assert!(de.has(id), "{id} lacks German"); }
    }
}
