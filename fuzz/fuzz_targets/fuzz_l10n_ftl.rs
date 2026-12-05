// SPDX-License-Identifier: GPL-3.0-only
//! sex-l10n Fluent catalogues (crates/sex-l10n/src/fluent.rs) as a downloaded
//! language pack hands them over: any text as the person's language and as
//! English, then every message and attribute formatted with string and number
//! arguments. Formatting must neither panic nor blow up: the text a message
//! formats to stays near `MAX_FORMATTED` whatever the catalogue says, so a pack
//! cannot freeze an app with references that multiply (`a = {b}{b}`, `b = {c}{c}` ...).
#![no_main]
use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use sex_l10n::{fluent::{Catalog, MAX_FORMATTED}, format, language, plural, serves, translit, Arg, Strings};

#[derive(Arbitrary, Debug)]
struct Input { tag: u8, local: String, english: String, s: String, n: f64, conventions: u8, y: i32, m: u8, d: u8, h: u8, min: u8 }

const TAGS: &[&str] = &["de", "sh-Cyrl", "ar", "zh-Hant-TW", "pt-BR", "ru", "pl", "ja", "he", "ka"];
/// Most output per input byte formatting may produce: real catalogues stay far below.
const FACTOR: usize = 64;

fuzz_target!(|inp: Input| {
    let tag = TAGS[inp.tag as usize % TAGS.len()];
    let local_tag = if tag == "sh-Cyrl" { "sh-Latn" } else { tag };
    let mut s = Strings::new(tag);
    let _ = s.add("en", &inp.english);
    let _ = s.add(local_tag, &inp.local);
    let _ = s.direction();
    // One message stops at MAX_FORMATTED; the last piece written may run past it by
    // at most one text part or argument.
    let budget = MAX_FORMATTED + (inp.local.len() + inp.english.len() + inp.s.len() + 64) * FACTOR;
    let mut cat = Catalog::default();
    let _ = cat.add_ftl(&inp.local);
    let _ = cat.add_ftl(&inp.english);
    let ids: Vec<String> = cat.ids().map(str::to_string).collect();
    for id in ids.iter().take(64) {
        let _ = (cat.variables(id), cat.references(id), cat.variant_keys(id));
        let mut names = vec![id.clone()];
        names.extend(cat.attributes(id).into_iter().map(|a| format!("{id}.{a}")));
        for name in names.iter().take(8) {
            for args in [vec![], vec![("count", Arg::Num(inp.n)), ("name", Arg::Str(&inp.s))], vec![("count", Arg::Str(&inp.s))]] {
                let out = s.format(name, &args);
                assert!(out.len() <= budget, "{name} formatted to {} bytes", out.len());
            }
        }
    }
    cat.map_text(&translit::latin_to_cyrillic);
    let _ = serves(&inp.s, tag);
    let _ = plural(tag, inp.n);
    if let Some(l) = language(TAGS[inp.conventions as usize % TAGS.len()]) {
        let c = &l.conventions;
        let _ = format::number(c, inp.n, inp.m % 20);
        let _ = format::integer(c, inp.y as i64);
        let _ = format::percent(c, inp.n, inp.d % 20);
        let _ = format::date(c, inp.y, inp.m, inp.d);
        let _ = format::time(c, inp.h, inp.min);
        let _ = format::quote(c, &inp.s);
    }
});
