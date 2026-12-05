// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! App names in every language.
//!
//! The policy (docs/LOCALIZATION.md): an app's name is a brand and is never
//! translated or respelled, in any script, like Finder or Dolphin. Under it the
//! launcher, the Super panel and search show what the app is, in the person's
//! language (`app-loom = File manager`, `ファイルマネージャー`, `מנהל קבצים`), and search
//! also matches what people type for it: the brand's reading in their script
//! (`ルーム`, `룸`, `לום`), romanizations such as Pinyin, and the English words, so
//! "files", "ファイル" and "wenjian" all find Loom.
use crate::Strings;
use alloc::string::String;
use alloc::vec::Vec;

/// An app: its brand (shown as is everywhere) and its catalogue id. The catalogue
/// holds `app-<id>` (what it is) and may hold `app-<id>-search` (other words people
/// type for it, comma separated).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct App { pub brand: &'static str, pub id: &'static str }

/// The apps the system catalogue describes.
pub const APPS: &[App] = &[
    App { brand: "Loom", id: "loom" },
    App { brand: "Spindle", id: "spindle" },
    App { brand: "Tatami", id: "tatami" },
    App { brand: "Kaleidoscope", id: "kaleidoscope" },
    App { brand: "Quil", id: "quil" },
    App { brand: "Jot", id: "jot" },
    App { brand: "Qupid", id: "qupid" },
    App { brand: "Patchwork", id: "patchwork" },
    App { brand: "Dreamroot", id: "dreamroot" },
    App { brand: "Abacus", id: "abacus" },
    App { brand: "Moan", id: "moan" },
    App { brand: "Splicy", id: "splicy" },
    App { brand: "Polyamour", id: "polyamour" },
    App { brand: "Assuit", id: "assuit" },
    App { brand: "Spreadeagle", id: "spreadeagle" },
    App { brand: "Mirror", id: "mirror" },
    App { brand: "Vegavis", id: "vegavis" },
    App { brand: "Sexport", id: "sexport" },
    App { brand: "Valentine", id: "valentine" },
    App { brand: "Mesh", id: "mesh" },
    App { brand: "Whorl", id: "whorl" },
];

/// The app with brand or id `name` (any case).
pub fn app(name: &str) -> Option<&'static App> {
    APPS.iter().find(|a| a.brand.eq_ignore_ascii_case(name) || a.id.eq_ignore_ascii_case(name))
}

/// What `app` is, in the person's language ("File manager"), for the line under its name.
pub fn describe(s: &Strings, app: &App) -> String {
    let mut id = String::from("app-");
    id.push_str(app.id);
    s.get(&id)
}

/// Every word search should match for `app`: the brand, what it is in the person's
/// language and in English, and the catalogue's other words.
pub fn search_words(s: &Strings, app: &App, english: &Strings) -> Vec<String> {
    let mut out = Vec::new();
    out.push(String::from(app.brand));
    let mut id = String::from("app-");
    id.push_str(app.id);
    out.push(s.get(&id));
    out.push(english.get(&id));
    id.push_str("-search");
    for set in [s, english] {
        if set.has_local(&id) || core::ptr::eq(set, english) {
            let words = set.get(&id);
            if words != id { out.extend(words.split([',', '、', '，']).map(|w| String::from(w.trim())).filter(|w| !w.is_empty())); }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// True when `query` is the start of any search word of `app`, or of any word in one,
/// ignoring case.
pub fn matches(s: &Strings, app: &App, english: &Strings, query: &str) -> bool {
    let q = fold(query.trim());
    if q.is_empty() { return true; }
    search_words(s, app, english).iter().any(|w| {
        let w = fold(w);
        w.starts_with(&q) || w.split([' ', '-']).any(|part| part.starts_with(&q))
    })
}

/// Lower case for comparison (Latin, Greek, Cyrillic, Georgian have case; the rest
/// pass through).
fn fold(s: &str) -> String { s.chars().flat_map(|c| c.to_lowercase()).collect() }
