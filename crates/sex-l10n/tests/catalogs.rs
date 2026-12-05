// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Every catalogue parses, covers every English message with the same variables and
//! references, uses only its language's plural categories, and says honestly who
//! wrote it.
use sex_l10n::catalogs::{status, SYSTEM};
use sex_l10n::plural::categories;
use sex_l10n::{language, Catalog, Review, Strings, LANGUAGES, TAGS};

fn parse(tag: &str, ftl: &str) -> Catalog {
    let mut c = Catalog::default();
    let problems = c.add_ftl(ftl);
    assert!(problems.is_empty(), "{tag}: {problems:?}");
    c
}

#[test]
fn tags_and_files_line_up() {
    let tags: Vec<&str> = LANGUAGES.iter().map(|l| l.tag).collect();
    assert_eq!(tags, TAGS, "TAGS must list LANGUAGES in order");
    for l in LANGUAGES {
        let has_file = SYSTEM.iter().any(|(t, _)| *t == l.tag);
        assert_eq!(has_file, l.tag != "sh-Cyrl", "{}: catalogue file", l.tag);
    }
    for (t, _) in SYSTEM { assert!(language(t).map(|l| l.tag) == Some(*t), "{t} is not in LANGUAGES"); }
}

#[test]
fn review_status_is_marked() {
    for (tag, ftl) in SYSTEM {
        let l = language(tag).unwrap();
        let want = match l.review { Review::Source => "source", Review::MachineDraft => "machine-draft", Review::Reviewed => "reviewed" };
        assert_eq!(status(ftl), Some(want), "{tag}: first lines must say # status: {want}");
    }
}

#[test]
fn every_catalogue_covers_english_exactly() {
    let en = parse("en", SYSTEM[0].1);
    let terms: Vec<&str> = en.ids().filter(|i| i.starts_with('-')).collect();
    for (tag, ftl) in &SYSTEM[1..] {
        let c = parse(tag, ftl);
        for id in en.ids().filter(|i| !i.starts_with('-')) {
            assert!(c.has(id), "{tag} lacks {id}");
            assert_eq!(c.variables(id), en.variables(id), "{tag} {id}: variables differ from English");
            for r in c.references(id) { assert!(terms.contains(&r.as_str()), "{tag} {id}: unknown reference {r}"); }
            assert_eq!(c.references(id), en.references(id), "{tag} {id}: names (terms) differ from English");
        }
        for id in c.ids() {
            assert!(!id.starts_with('-'), "{tag}: terms are names and live only in en.ftl ({id})");
            assert!(en.has(id), "{tag} has {id}, which English does not");
        }
    }
}

#[test]
fn plurals_use_the_languages_own_categories() {
    for (tag, ftl) in SYSTEM {
        let c = parse(tag, ftl);
        let cats = categories(tag);
        for id in c.ids() {
            let keys = c.variant_keys(id);
            if keys.is_empty() { continue; }
            for k in &keys {
                assert!(cats.contains(&k.as_str()) || k.parse::<f64>().is_ok(), "{tag} {id}: [{k}] is not a {tag} plural category ({cats:?})");
            }
            for cat in cats.iter().filter(|c| **c != "other") {
                assert!(keys.iter().any(|k| k == cat), "{tag} {id}: missing [{cat}]");
            }
        }
    }
}

#[test]
fn formatted_messages_in_several_languages() {
    let fmt = |tag: &str, n: usize| Strings::system(tag).format("language-count", &[("count", n.into())]);
    assert_eq!(fmt("en", 1), "One language");
    assert_eq!(fmt("en", 19), "19 languages");
    assert_eq!(fmt("ru", 2), "2 языка");
    assert_eq!(fmt("ru", 19), "19 языков");
    assert_eq!(fmt("ru", 21), "21 язык");
    assert_eq!(fmt("pl", 22), "22 języki");
    assert_eq!(fmt("uk", 3), "3 мови");
    assert_eq!(fmt("uk", 20), "20 мов");
    assert_eq!(fmt("he", 2), "שתי שפות");
    assert_eq!(fmt("ja", 19), "19 言語");
    assert_eq!(fmt("sh-Latn", 3), "3 jezika");
    assert_eq!(Strings::system("de").get("setup-welcome"), "Willkommen bei SexOS");
    assert_eq!(Strings::system("ko").get("setup-welcome"), "SexOS에 오신 것을 환영합니다");
    // A message the language lacks comes from English, then shows its id.
    assert_eq!(Strings::system("fr").get("no-such-message"), "no-such-message");
}

#[test]
fn serbo_croatian_cyrillic_is_the_latin_respelled() {
    let cyr = Strings::system("sh-Cyrl");
    assert_eq!(cyr.get("language-title"), "Језик");
    assert_eq!(cyr.get("setup-welcome"), "Добро дошли у SexOS");
    assert_eq!(cyr.get("app-loom"), "Управитељ датотека");
    assert_eq!(cyr.format("language-count", &[("count", 21usize.into())]), "21 језик");
    // The Latin catalogue is untouched.
    assert_eq!(Strings::system("sh-Latn").get("language-title"), "Jezik");
}

#[test]
fn chinese_variants_do_not_mix() {
    assert_eq!(Strings::system("zh-Hans-CN").get("app-loom"), "文件管理器");
    assert_eq!(Strings::system("zh-Hant-TW").get("app-loom"), "檔案管理員");
    assert_eq!(language("zh-TW").unwrap().tag, "zh-Hant-TW");
    assert_eq!(language("zh").unwrap().tag, "zh-Hans-CN");
    assert_eq!(language("sr").unwrap().tag, "sh-Latn");
    assert_eq!(language("sr-Cyrl").unwrap().tag, "sh-Cyrl");
    assert_eq!(language("pt").unwrap().tag, "pt-BR");
    assert_eq!(language("ko-KR").unwrap().tag, "ko");
}

#[test]
fn hebrew_runs_right_to_left() {
    assert_eq!(Strings::system("he").direction(), sex_l10n::Direction::Rtl);
    assert_eq!(Strings::system("ka").direction(), sex_l10n::Direction::Ltr);
}

#[test]
fn settings_choices_match_the_language_list() {
    assert_eq!(sex_config::LANGUAGES, TAGS);
    assert_eq!(sex_config::FORMATS[0], "same");
    assert_eq!(&sex_config::FORMATS[1..], TAGS);
    let k = sex_config::KEYS.iter().find(|k| k.id == sex_config::id::LANGUAGE).unwrap();
    assert_eq!(k.name, "locale.language");
    // The Shell's layout cycle: each language's first keyboard SexOS has, else US.
    let want: Vec<&str> = LANGUAGES.iter()
        .map(|l| l.keyboards.iter().copied().find(|k| sex_config::LAYOUTS.contains(k)).unwrap_or("us")).collect();
    assert_eq!(sex_config::LANGUAGE_KEYBOARDS, want.as_slice());
}
