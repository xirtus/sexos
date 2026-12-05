// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The waiting languages (`sex_l10n::MORE`, `catalogs/more/*.ftl`): every row has a
//! catalogue and every catalogue a row; each parses, says it is a machine draft, uses
//! only English's ids with the same variables and names, its own plural categories,
//! and fits the short slots. A catalogue may lack messages (English shows); the
//! coverage table this prints says how many.
use sex_l10n::catalogs::{status, SYSTEM};
use sex_l10n::plural::categories;
use sex_l10n::{format, Catalog, Direction, Strings, LANGUAGES, MORE};
use std::collections::BTreeMap;

fn files() -> BTreeMap<String, String> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("catalogs/more");
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().and_then(|x| x.to_str()) != Some("ftl") { continue; }
        out.insert(p.file_stem().unwrap().to_str().unwrap().to_string(), std::fs::read_to_string(&p).unwrap());
    }
    out
}

fn english() -> Catalog {
    let mut c = Catalog::default();
    assert!(c.add_ftl(SYSTEM[0].1).is_empty());
    c
}

/// The strings a program would show in waiting language `tag`.
fn strings(tag: &str, ftl: &str) -> Strings {
    let mut s = Strings::new(tag);
    s.add_set(SYSTEM);
    assert!(s.add(tag, ftl).is_empty(), "{tag}: catalogue has problems");
    s
}

#[test]
fn rows_and_files_line_up() {
    let files = files();
    let mut seen = Vec::new();
    for l in MORE {
        assert!(!seen.contains(&l.tag), "{} is listed twice", l.tag);
        seen.push(l.tag);
        assert!(!LANGUAGES.iter().any(|k| k.tag == l.tag), "{} is already offered", l.tag);
        assert!(!l.native.is_empty() && !l.english.is_empty() && !l.keyboards.is_empty() && l.zone.contains('/'), "{}", l.tag);
        assert!(l.conventions.digits.is_empty() || l.conventions.digits.chars().count() == 10, "{}: ten digits", l.tag);
    }
    for tag in files.keys() { assert!(sex_l10n::more(tag).is_some(), "catalogs/more/{tag}.ftl has no row in MORE"); }
    let missing: Vec<&str> = MORE.iter().map(|l| l.tag).filter(|t| !files.contains_key(*t)).collect();
    // Rows may be written ahead of their catalogue while the 70 are being filled in.
    println!("waiting languages: {} rows, {} catalogues; still to write: {missing:?}", MORE.len(), files.len());
}

#[test]
fn catalogues_are_honest_and_well_formed() {
    let en = english();
    let total = en.ids().filter(|i| !i.starts_with('-')).count();
    let mut findings = Vec::new();
    for (tag, ftl) in files() {
        if status(&ftl) != Some("machine-draft") { findings.push(format!("{tag}: first lines must say # status: machine-draft")); }
        let mut c = Catalog::default();
        let problems = c.add_ftl(&ftl);
        if !problems.is_empty() { findings.push(format!("{tag}: {problems:?}")); continue; }
        let cats = categories(&tag);
        for id in c.ids() {
            if id.starts_with('-') { findings.push(format!("{tag}: names (terms) live only in en.ftl ({id})")); continue; }
            if !en.has(id) { findings.push(format!("{tag} has {id}, which English does not")); continue; }
            if c.variables(id) != en.variables(id) { findings.push(format!("{tag} {id}: variables differ from English")); }
            if c.references(id) != en.references(id) { findings.push(format!("{tag} {id}: names (terms) differ from English")); }
            let keys = c.variant_keys(id);
            if keys.is_empty() { if !en.variant_keys(id).is_empty() && cats.len() > 1 { findings.push(format!("{tag} {id}: needs plural forms {cats:?}")); } continue; }
            for k in &keys { if !cats.contains(&k.as_str()) && k.parse::<f64>().is_err() { findings.push(format!("{tag} {id}: [{k}] is not one of {cats:?}")); } }
            for cat in cats.iter().filter(|c| **c != "other") { if !keys.iter().any(|k| k == cat) { findings.push(format!("{tag} {id}: missing [{cat}]")); } }
        }
        println!("{tag}: {} of {total} messages", c.len());
    }
    assert!(findings.is_empty(), "{} finding(s)\n{}", findings.len(), findings.join("\n"));
}

#[test]
fn text_is_tidy_and_fits_short_slots() {
    let en = english();
    let ids: Vec<String> = en.ids().filter(|i| !i.starts_with('-')).map(String::from).collect();
    let mut findings = Vec::new();
    for (tag, ftl) in files() {
        let s = strings(&tag, &ftl);
        let english = Strings::system("en");
        for id in &ids {
            if !s.has_local(id) { continue; }
            let t = s.format(id, &[("count", 5usize.into()), ("layout", "X".into()), ("language", "X".into())]);
            if t.trim() != t || t.contains("  ") { findings.push(format!("{tag} {id}: stray spaces: \"{t}\"")); }
            if t.contains("...") || t.contains('\'') || t.contains('"') { findings.push(format!("{tag} {id}: typewriter punctuation: \"{t}\"")); }
            if t.contains("{ ") || t.contains("{$") || t.contains("{b}") || t.contains("{t}") || t.contains("{l}") { findings.push(format!("{tag} {id}: unfilled placeholder: \"{t}\"")); }
            // Budgets are in columns of the English slot; allow what English itself uses.
            let (w, e) = (width(&t), width(&english.get(id)));
            if let Some(max) = budget(id) { if w > max.max(e) { findings.push(format!("{tag} {id}: {w} columns, budget {max}: \"{t}\"")); } }
        }
    }
    assert!(findings.is_empty(), "{} finding(s)\n{}", findings.len(), findings.join("\n"));
}

#[test]
fn the_same_english_gets_the_same_translation() {
    let en = Strings::system("en");
    let cat = english();
    let mut same: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in cat.ids().filter(|i| !i.starts_with('-') && !(i.starts_with("app-") && i.ends_with("-search"))) {
        same.entry(en.get(id).to_lowercase()).or_default().push(id.to_string());
    }
    let mut findings = Vec::new();
    for (tag, ftl) in files() {
        let s = strings(&tag, &ftl);
        for (english, group) in same.iter().filter(|(_, g)| g.len() > 1) {
            let texts: Vec<String> = group.iter().filter(|i| s.has_local(i)).map(|i| s.get(i).to_lowercase()).collect();
            if texts.windows(2).any(|w| w[0] != w[1]) { findings.push(format!("{tag}: \"{english}\" differs across {group:?}: {texts:?}")); }
        }
    }
    assert!(findings.is_empty(), "{} finding(s)\n{}", findings.len(), findings.join("\n"));
}

#[test]
fn right_to_left_languages_say_so() {
    for tag in ["ar", "fa", "ur", "ps", "ckb", "ug"] {
        assert_eq!(sex_l10n::more(tag).unwrap().direction, Direction::Rtl, "{tag}");
        assert_eq!(Strings::new(tag).direction(), Direction::Rtl, "{tag}");
    }
    assert_eq!(sex_l10n::more("hi").unwrap().direction, Direction::Ltr);
}

#[test]
fn formats_follow_each_culture() {
    let c = |t: &str| sex_l10n::more(t).unwrap().conventions;
    assert_eq!(format::time(&c("fi"), 14, 5), "14.05");
    assert_eq!(format::date(&c("fi"), 2026, 12, 5), "5.12.2026");
    assert_eq!(format::date(&c("nl"), 2026, 12, 5), "05-12-2026");
    assert_eq!(format::date(&c("sv"), 2026, 12, 5), "2026-12-05");
    assert_eq!(format::date(&c("hu"), 2026, 12, 5), "2026. 12. 05.");
    assert_eq!(format::date(&c("bg"), 2026, 12, 5), "05.12.2026 г.");
    assert_eq!(format::date(&c("cs"), 2026, 12, 5), "5. 12. 2026");
    assert_eq!(format::integer(&c("hi"), 1234567), "12,34,567");
    assert_eq!(format::integer(&c("hi"), 123456), "1,23,456");
    assert_eq!(format::integer(&c("kn"), 1234567), "1,234,567");
    assert_eq!(format::integer(&c("bn"), 1234567), "১২,৩৪,৫৬৭");
    assert_eq!(format::number(&c("fa"), 1234.5, 1), "۱٬۲۳۴٫۵");
    assert_eq!(format::date(&c("fa"), 2026, 12, 5), "۲۰۲۶/۱۲/۵");
    assert_eq!(format::time(&c("mr"), 14, 5), "२:०५ PM");
    assert_eq!(format::time(&c("ar"), 14, 5), "2:05 م");
    assert_eq!(format::time(&c("ms"), 9, 30), "9:30 PG");
    assert_eq!(format::time(&c("zh-Hant-HK"), 14, 5), "下午2:05");
    assert_eq!(format::percent(&c("eu"), 0.5, 0), "%\u{a0}50");
    assert_eq!(format::percent(&c("sv"), 0.5, 0), "50\u{a0}%");
    // Turkish, a key language, writes the sign first too.
    assert_eq!(format::percent(&sex_l10n::language("tr").unwrap().conventions, 0.5, 0), "%50");
    assert_eq!(format::integer(&c("pt-PT"), 1234), "1234");
    assert_eq!(format::integer(&c("pt-PT"), 12345), "12\u{a0}345");
}

#[test]
fn plurals_of_the_waiting_languages() {
    use sex_l10n::plural;
    let cat = |l: &str, n: u32| plural(l, n as f64);
    assert_eq!([cat("lt", 1), cat("lt", 2), cat("lt", 10), cat("lt", 21), cat("lt", 11)], ["one", "few", "other", "one", "other"]);
    assert_eq!([cat("lv", 0), cat("lv", 1), cat("lv", 2), cat("lv", 11), cat("lv", 21)], ["zero", "one", "other", "zero", "one"]);
    assert_eq!([cat("sl", 1), cat("sl", 2), cat("sl", 3), cat("sl", 5), cat("sl", 101)], ["one", "two", "few", "other", "one"]);
    assert_eq!([cat("ro", 1), cat("ro", 2), cat("ro", 19), cat("ro", 20), cat("ro", 119)], ["one", "few", "few", "other", "few"]);
    assert_eq!([cat("ga", 1), cat("ga", 2), cat("ga", 3), cat("ga", 7), cat("ga", 11)], ["one", "two", "few", "many", "other"]);
    assert_eq!([cat("cy", 0), cat("cy", 1), cat("cy", 2), cat("cy", 3), cat("cy", 6), cat("cy", 4)], ["zero", "one", "two", "few", "many", "other"]);
    assert_eq!([cat("mt", 1), cat("mt", 2), cat("mt", 0), cat("mt", 10), cat("mt", 11), cat("mt", 20)], ["one", "two", "few", "few", "many", "other"]);
    assert_eq!([cat("ar", 0), cat("ar", 1), cat("ar", 2), cat("ar", 3), cat("ar", 11), cat("ar", 100)], ["zero", "one", "two", "few", "many", "other"]);
    assert_eq!([cat("hi", 0), cat("hi", 1), cat("hi", 2)], ["one", "one", "other"]);
    assert_eq!([cat("is", 21), cat("is", 11), cat("mk", 31)], ["one", "other", "one"]);
    assert_eq!([cat("cs", 1), cat("cs", 3), cat("cs", 5)], ["one", "few", "other"]);
    assert_eq!([cat("fil", 3), cat("fil", 4), cat("fil", 5), cat("fil", 14)], ["one", "other", "one", "other"]);
    assert_eq!([cat("th", 1), cat("yo", 1), cat("km", 2), cat("id", 1)], ["other"; 4]);
}

// The same measures as tests/quality.rs (a test file cannot import another).
fn width(s: &str) -> usize {
    s.chars().map(|c| match c as u32 {
        0x300..=0x36f | 0x591..=0x5c7 | 0x610..=0x61a | 0x64b..=0x65f | 0x670 | 0x6d6..=0x6dc | 0x200b..=0x200f | 0x202a..=0x202e | 0x2066..=0x2069 => 0,
        // Indic and South-East Asian vowel signs, viramas and tone marks stack on their base.
        0x900..=0x903 | 0x93a..=0x94f | 0x951..=0x957 | 0x962..=0x963 | 0x981..=0x983 | 0x9bc..=0x9cd | 0xa01..=0xa03 | 0xa3c..=0xa4d | 0xa70..=0xa71
        | 0xa81..=0xa83 | 0xabc..=0xacd | 0xb01..=0xb03 | 0xb3c..=0xb4d | 0xb82 | 0xbbe..=0xbcd | 0xc00..=0xc04 | 0xc3e..=0xc56 | 0xc81..=0xc83
        | 0xcbc..=0xccd | 0xd00..=0xd03 | 0xd3e..=0xd4d | 0xd82..=0xd83 | 0xdca..=0xddf | 0xe31 | 0xe34..=0xe3a | 0xe47..=0xe4e | 0xeb1
        | 0xeb4..=0xebc | 0xec8..=0xecd | 0x102b..=0x103e | 0x1056..=0x1059 | 0x17b4..=0x17d3 => 0,
        0x1100..=0x115f | 0x2e80..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xff60 | 0xffe0..=0xffe6 => 2,
        _ => 1,
    }).sum()
}

fn budget(id: &str) -> Option<usize> {
    Some(match id {
        _ if id.starts_with("setup-step-") => 24,
        _ if id.starts_with("common-") => 20,
        "setup-continue" | "setup-back" | "setup-finish-button" | "setup-phone-add" => 24,
        "setup-later" | "setup-banner-button" | "setup-continue-no-password" => 34,
        "language-suggested" | "language-in-use" => 18,
        _ if id.starts_with("setup-done-") && !id.ends_with("-title") && !id.ends_with("-sub") && !id.ends_with("-opening") => 22,
        _ if id.starts_with("app-") && !id.ends_with("-search") => 34,
        _ if id.starts_with("language-sample-") => 14,
        _ => return None,
    })
}
