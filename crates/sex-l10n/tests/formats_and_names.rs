// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_l10n::{format, language, names, Strings};

fn c(tag: &str) -> sex_l10n::Conventions { language(tag).unwrap().conventions }

#[test]
fn numbers_as_each_culture_writes_them() {
    assert_eq!(format::number(&c("en"), 1234567.891, 2), "1,234,567.89");
    assert_eq!(format::number(&c("de"), 1234567.891, 2), "1.234.567,89");
    assert_eq!(format::number(&c("fr"), 1234567.5, 1), "1\u{202f}234\u{202f}567,5");
    assert_eq!(format::number(&c("ru"), 1234.0, 0), "1\u{a0}234");
    // Spanish and Polish leave four-digit numbers ungrouped.
    assert_eq!(format::integer(&c("es"), 1234), "1234");
    assert_eq!(format::integer(&c("es"), 12345), "12.345");
    assert_eq!(format::integer(&c("pl"), 1234), "1234");
    assert_eq!(format::integer(&c("ja"), -98765), "-98,765");
    assert_eq!(format::percent(&c("de"), 0.5, 0), "50\u{a0}%");
    assert_eq!(format::percent(&c("en"), 0.5, 0), "50%");
}

#[test]
fn dates_and_times_as_each_culture_writes_them() {
    let d = |t: &str| format::date(&c(t), 2026, 12, 5);
    assert_eq!(d("en"), "12/5/2026");
    assert_eq!(d("de"), "05.12.2026");
    assert_eq!(d("fr"), "05/12/2026");
    assert_eq!(d("sh-Latn"), "5. 12. 2026.");
    assert_eq!(d("ja"), "2026/12/05");
    assert_eq!(d("zh-Hans-CN"), "2026/12/5");
    assert_eq!(d("ko"), "2026. 12. 5.");
    assert_eq!(d("he"), "5.12.2026");
    let t = |l: &str| format::time(&c(l), 14, 5);
    assert_eq!(t("en"), "2:05 PM");
    assert_eq!(t("de"), "14:05");
    assert_eq!(t("el"), "2:05 μ.μ.");
    assert_eq!(t("zh-Hant-TW"), "下午2:05");
    assert_eq!(t("ko"), "오후 2:05");
    assert_eq!(format::time(&c("en"), 0, 30), "12:30 AM");
    assert_eq!(format::quote(&c("de"), "Hallo"), "\u{201e}Hallo\u{201c}");
    assert_eq!(format::quote(&c("ja"), "こんにちは"), "「こんにちは」");
}

#[test]
fn app_names_stay_brands_and_search_finds_them_in_any_script() {
    let en = Strings::system("en");
    let loom = names::app("Loom").unwrap();
    for tag in sex_l10n::TAGS {
        let s = Strings::system(tag);
        // The brand is the same everywhere; the line under it is translated.
        assert!(names::search_words(&s, loom, &en).iter().any(|w| w == "Loom"), "{tag}");
        assert!(names::matches(&s, loom, &en, "loo"), "{tag}: brand prefix");
        assert!(names::matches(&s, loom, &en, "file"), "{tag}: English words always match");
        if *tag != "en" { assert_ne!(names::describe(&s, loom), "File manager", "{tag}: describe is translated"); }
    }
    assert!(names::matches(&Strings::system("ja"), loom, &en, "ファイル"));
    assert!(names::matches(&Strings::system("ja"), loom, &en, "ルーム"));
    assert!(names::matches(&Strings::system("ko"), loom, &en, "룸"));
    assert!(names::matches(&Strings::system("zh-Hans-CN"), loom, &en, "wenjian"));
    assert!(names::matches(&Strings::system("he"), loom, &en, "לום"));
    assert!(names::matches(&Strings::system("ru"), loom, &en, "файл"));
    assert!(names::matches(&Strings::system("el"), loom, &en, "αρχεία"));
    assert!(!names::matches(&Strings::system("de"), loom, &en, "Kalender"));
    let spindle = names::app("spindle").unwrap();
    assert!(names::matches(&Strings::system("de"), spindle, &en, "konsole"));
}

#[test]
fn every_app_is_described_in_every_language() {
    let en = Strings::system("en");
    for app in names::APPS {
        let id = format!("app-{}", app.id);
        assert!(en.has_local(&id) || en.get(&id) != id, "English lacks {id}");
        for tag in sex_l10n::TAGS { assert_ne!(Strings::system(tag).get(&id), id, "{tag} lacks {id}"); }
    }
}
