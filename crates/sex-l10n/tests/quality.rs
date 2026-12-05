// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Translation quality gates that need no human: one thing keeps one name (the
//! glossary and "same English, same translation"), short slots stay short, and each
//! language's punctuation habits hold. Every check reports all its findings at once.
use sex_l10n::catalogs::SYSTEM;
use sex_l10n::Strings;
use std::collections::BTreeMap;

fn ids() -> Vec<String> {
    let mut c = sex_l10n::Catalog::default();
    c.add_ftl(SYSTEM[0].1);
    c.ids().filter(|i| !i.starts_with('-')).map(String::from).collect()
}

/// An app's search words (`app-<id>-search`): a comma list, not a sentence.
fn app_search(id: &str) -> bool { id.starts_with("app-") && id.ends_with("-search") }

/// Columns a string takes: wide East Asian characters count two, combining marks none.
pub fn width(s: &str) -> usize {
    s.chars().map(|c| match c as u32 {
        0x300..=0x36f | 0x591..=0x5c7 | 0x200b..=0x200f | 0x202a..=0x202e | 0x2066..=0x2069 => 0,
        0x1100..=0x115f | 0x2e80..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xff60 | 0xffe0..=0xffe6 => 2,
        _ => 1,
    }).sum()
}

fn report(what: &str, findings: Vec<String>) {
    assert!(findings.is_empty(), "{what}: {} finding(s)\n{}", findings.len(), findings.join("\n"));
}

#[test]
fn glossary_words_are_used() {
    let text = include_str!("../glossary.txt");
    let mut findings = Vec::new();
    let mut concept = ("", Vec::new());
    let known = ids();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(rest) = line.strip_prefix('[') {
            let (name, msgs) = rest.split_once(']').expect("[concept] ids");
            concept = (name, msgs.split_whitespace().collect());
            for m in &concept.1 { assert!(known.iter().any(|k| k == m), "glossary [{name}]: no message {m}"); }
            continue;
        }
        let (tag, forms) = line.split_once(' ').expect("tag word");
        assert!(SYSTEM.iter().any(|(t, _)| *t == tag), "glossary: no catalogue {tag}");
        let s = Strings::system(tag);
        for m in &concept.1 {
            if !s.has_local(m) { continue; }
            let got = s.format(m, &[("count", 5usize.into())]).to_lowercase();
            if !forms.split('|').any(|f| got.contains(&f.to_lowercase())) {
                findings.push(format!("{tag} {m}: [{}] wants \"{forms}\", text is \"{got}\"", concept.0));
            }
        }
    }
    report("glossary", findings);
}

#[test]
fn the_same_english_gets_the_same_translation() {
    let en = Strings::system("en");
    let mut same: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in ids() {
        if app_search(&id) { continue; }
        same.entry(en.get(&id).to_lowercase()).or_default().push(id);
    }
    let mut findings = Vec::new();
    for (tag, _) in &SYSTEM[1..] {
        let s = Strings::system(tag);
        for (english, group) in same.iter().filter(|(_, g)| g.len() > 1) {
            let texts: Vec<String> = group.iter().filter(|i| s.has_local(i)).map(|i| s.get(i).to_lowercase()).collect();
            if texts.windows(2).any(|w| w[0] != w[1]) {
                findings.push(format!("{tag}: \"{english}\" is translated differently in {group:?}: {texts:?}"));
            }
        }
    }
    report("same English, same translation", findings);
}

/// The widest a message may be, in columns, by the kind of slot it sits in: a rail
/// step, a button, the line under an app's name. English fits with room to spare;
/// a translation that does not would be cut or would push the layout.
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

#[test]
fn short_slots_stay_short() {
    let mut findings = Vec::new();
    for (tag, _) in SYSTEM {
        let s = Strings::system(tag);
        for id in ids() {
            let Some(max) = budget(&id) else { continue };
            let t = s.get(&id);
            if width(&t) > max { findings.push(format!("{tag} {id}: {} columns, budget {max}: \"{t}\"", width(&t))); }
        }
    }
    report("length budget", findings);
}

#[test]
fn punctuation_follows_each_language() {
    let mut findings = Vec::new();
    for (tag, _) in &SYSTEM[1..] {
        let s = Strings::system(tag);
        let base = tag.split('-').next().unwrap();
        for id in ids() {
            if !s.has_local(&id) { continue; }
            let t = s.format(&id, &[("count", 5usize.into()), ("layout", "X".into()), ("language", "X".into())]);
            let mut bad = |why: &str| findings.push(format!("{tag} {id}: {why}: \"{t}\""));
            if t.trim() != t || t.contains("  ") { bad("stray spaces"); }
            if t.contains("...") { bad("three dots instead of …"); }
            if t.contains('\'') || t.contains('"') { bad("typewriter quote or apostrophe"); }
            if app_search(&id) { continue; }
            match base {
                // French sets a narrow no-break space before two-part punctuation.
                "fr" => {
                    let c: Vec<char> = t.chars().collect();
                    for i in 0..c.len() {
                        if matches!(c[i], ':' | ';' | '?' | '!' | '»') && (i == 0 || !matches!(c[i - 1], '\u{202f}' | '\u{a0}')) { bad("no no-break space before : ; ? ! »"); }
                    }
                }
                // Chinese and Japanese sentences use full-width punctuation.
                "zh" | "ja" => {
                    let c: Vec<char> = t.chars().collect();
                    for i in 1..c.len() {
                        if matches!(c[i], ',' | ';' | ':' | '!' | '?' | '(' | ')') && (c[i - 1] as u32) >= 0x2e80 { bad("half-width punctuation after a full-width character"); }
                    }
                    if t.ends_with('.') { bad("ends with a Latin full stop"); }
                }
                // German, Polish and friends never end a label with a straight ASCII ellipsis; covered above.
                _ => {}
            }
        }
    }
    report("punctuation", findings);
}
