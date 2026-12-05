// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The shared system catalogue, one file per language in `catalogs/`. Serbo-Croatian
//! Cyrillic has no file: it is the Latin file respelled (`crate::translit`).
//!
//! Every file other than English starts with `# status: machine-draft` until a
//! native speaker reviews it; `Review` in [`crate::LANGUAGES`] must say the same, and
//! the tests check both.

/// `(tag, ftl)` for every language with a file.
pub const SYSTEM: &[(&str, &str)] = &[
    ("en", include_str!("../catalogs/en.ftl")),
    ("es", include_str!("../catalogs/es.ftl")),
    ("pt-BR", include_str!("../catalogs/pt-BR.ftl")),
    ("fr", include_str!("../catalogs/fr.ftl")),
    ("de", include_str!("../catalogs/de.ftl")),
    ("it", include_str!("../catalogs/it.ftl")),
    ("sh-Latn", include_str!("../catalogs/sh-Latn.ftl")),
    ("ru", include_str!("../catalogs/ru.ftl")),
    ("ka", include_str!("../catalogs/ka.ftl")),
    ("el", include_str!("../catalogs/el.ftl")),
    ("he", include_str!("../catalogs/he.ftl")),
    ("pl", include_str!("../catalogs/pl.ftl")),
    ("tr", include_str!("../catalogs/tr.ftl")),
    ("ja", include_str!("../catalogs/ja.ftl")),
    ("vi", include_str!("../catalogs/vi.ftl")),
    ("zh-Hans-CN", include_str!("../catalogs/zh-Hans-CN.ftl")),
    ("zh-Hant-TW", include_str!("../catalogs/zh-Hant-TW.ftl")),
    ("ko", include_str!("../catalogs/ko.ftl")),
    ("uk", include_str!("../catalogs/uk.ftl")),
];

/// The file of language `tag` (exact tag; `sh-Cyrl` has none).
pub fn system(tag: &str) -> Option<&'static str> {
    SYSTEM.iter().find(|(t, _)| *t == tag).map(|(_, f)| *f)
}

/// The review status line of a catalogue file (`source`, `machine-draft`, `reviewed`).
pub fn status(ftl: &str) -> Option<&str> {
    ftl.lines().take(12).find_map(|l| l.strip_prefix("# status:")).map(|s| s.trim())
}
