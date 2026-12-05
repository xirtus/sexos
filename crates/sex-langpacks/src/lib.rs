// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! SexOS Language packs: one shared list of the spelling dictionaries a person can graft,
//! where grafted ones live, and what a pack may hold. Every app that checks spelling reads
//! the same packs (Assuit through WordCraft's checker, others through a Hunspell reader),
//! and Settings › Languages is the one place that grafts and prunes them.
//!
//! The packs are WordCraft's Language packs (storytold/craft-i18n release
//! `language-packs-2`) plus SexOS's own UK, Canadian and Australian English (SCOWL, built by
//! scripts/build_scowl_packs.py): each a `.tar.zst` holding one language's Hunspell
//! dictionary, its hyphenation patterns and its upstream licence texts, pinned here by
//! SHA-256, so a pack that does not match byte for byte is never unpacked.
//!
//! ```text
//! /Machine/LanguagePacks/<locale>/pack.toml        locale, name, licence, sources
//!                                /spelling.aff     Hunspell affix file      (optional)
//!                                /spelling.dic     Hunspell word list       (optional)
//!                                /hyphenation.pat  TeX patterns             (optional)
//!                                /LICENCES/<file>  upstream licence texts
//! ```
//!
//! Every program may read that folder (Files grants it read-only to all, spelled
//! [`SPELLED_DIR`]); only Settings may change it. American English is built into the apps
//! (SCOWL); the other Englishes are packs. Japanese and Chinese are written without spaces between words and
//! are typed through an input method, so they have no spelling list; they are listed with
//! that said instead of a checkbox.
//!
//! No allocation, no `unsafe`: Files, Settings and the apps all link it.

#![no_std]
#![forbid(unsafe_code)]

mod catalog;
#[cfg(feature = "unpack")]
pub mod unpack;
#[cfg(test)]
mod tests;

pub use catalog::{INDEX_SHA256, PACKS, RELEASE};

/// Where grafted packs live: machine-wide, one folder per locale.
pub const DIR: &str = "/Machine/LanguagePacks";
/// How a program spells [`DIR`] (a path outside its own folder, granted to every run).
pub const SPELLED_DIR: &str = "@/Machine/LanguagePacks";
/// Largest download accepted (the largest published pack is under 2 MB).
pub const MAX_DOWNLOAD: usize = 4 << 20;
/// Largest file unpacked from a pack (Korean's affix file is about 11 MB).
pub const MAX_MEMBER: u64 = 48 << 20;
/// Most bytes one pack may unpack to.
pub const MAX_UNPACKED: u64 = 96 << 20;
/// Most files one pack may hold.
pub const MAX_MEMBERS: usize = 64;

/// One downloadable pack, as the pinned index lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pack {
    /// Lowercase BCP 47 (`pt-br`, `sr-latn`): the pack's folder name.
    pub locale: &'static str,
    /// The language's own name for itself.
    pub name: &'static str,
    /// Its name in English.
    pub english: &'static str,
    /// Download size of the `.tar.zst`.
    pub bytes: u32,
    /// SHA-256 of the `.tar.zst`, lowercase hex.
    pub sha256: &'static str,
    /// SPDX licence expression covering everything in the pack.
    pub licence: &'static str,
    pub spelling: bool,
    pub hyphenation: bool,
    /// Where the dictionary comes from upstream (a pinned LibreOffice or project commit).
    pub source: &'static str,
    /// The folder the pack downloads from: `<base><locale>.tar.zst`. WordCraft's release
    /// for most; SexOS's own (UK, Canadian, Australian English) from the commit that added them.
    pub base: &'static str,
}

impl Pack {
    /// Writes the download address into `out`; its length, or `None` when it does not fit.
    pub fn url(&self, out: &mut [u8]) -> Option<usize> {
        let mut n = 0;
        for part in [self.base, self.locale, ".tar.zst"] {
            let b = part.as_bytes();
            out.get_mut(n..n + b.len())?.copy_from_slice(b);
            n += b.len();
        }
        Some(n)
    }

    /// The pinned digest as bytes.
    pub fn digest(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        let hex = self.sha256.as_bytes();
        for (i, o) in out.iter_mut().enumerate() {
            *o = (nibble(hex[2 * i]) << 4) | nibble(hex[2 * i + 1]);
        }
        out
    }

    /// Whether everything in the pack could be combined into a GPL-3 program. Packs are
    /// never combined: they are separate data files read at run time (mere aggregation),
    /// so every pack may be grafted; this says which ones could also be built in.
    pub fn gpl3_compatible(&self) -> bool { spdx_gpl3_compatible(self.licence) }
}

fn nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 0,
    }
}

/// The pack for `locale` (lowercase BCP 47).
pub fn find(locale: &str) -> Option<&'static Pack> { PACKS.iter().find(|p| p.locale == locale) }

/// How a language in Settings › Languages gets its spelling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Built into every app that checks spelling (English, SCOWL).
    BuiltIn,
    /// A pack to graft.
    Pack(&'static Pack),
    /// Written without spaces between words and typed through an input method: no
    /// spelling list applies.
    NoSpelling,
}

/// One line of the Languages list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Language {
    /// Lowercase BCP 47.
    pub locale: &'static str,
    pub name: &'static str,
    pub english: &'static str,
    pub source: Source,
}

const fn pack_row(i: usize) -> Language {
    let p = &PACKS[i];
    Language { locale: p.locale, name: p.name, english: p.english, source: Source::Pack(p) }
}

const fn pack_index(locale: &str) -> usize {
    let mut i = 0;
    while i < PACKS.len() {
        if eq(PACKS[i].locale.as_bytes(), locale.as_bytes()) { return i; }
        i += 1;
    }
    panic!("a key language has no pack");
}

const fn eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() { return false; }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] { return false; }
        i += 1;
    }
    true
}

macro_rules! key {
    ($loc:literal) => { pack_row(pack_index($loc)) };
}

/// The key languages, listed first (Andreas, 2026-12-05): English, Spanish, Portuguese,
/// French, German, Italian, Serbo-Croatian (Croatian, Serbian in both scripts, Bosnian),
/// Russian, Georgian, Greek, Hebrew, Polish, Turkish, Japanese, Korean, Vietnamese,
/// Chinese (PRC) and Chinese (Taiwan).
pub const KEY: &[Language] = &[
    Language { locale: "en", name: "English", english: "English", source: Source::BuiltIn },
    key!("en-gb"),
    key!("en-ca"),
    key!("en-au"),
    key!("es"),
    key!("es-mx"),
    key!("pt-br"),
    key!("pt-pt"),
    key!("fr"),
    key!("de"),
    key!("it"),
    key!("hr"),
    key!("sr-latn"),
    key!("sr"),
    key!("bs"),
    key!("ru"),
    key!("ka"),
    key!("el"),
    key!("he"),
    key!("pl"),
    key!("tr"),
    Language { locale: "ja", name: "日本語", english: "Japanese", source: Source::NoSpelling },
    key!("ko"),
    key!("vi"),
    Language { locale: "zh-cn", name: "简体中文", english: "Chinese (PRC)", source: Source::NoSpelling },
    Language { locale: "zh-tw", name: "繁體中文", english: "Chinese (Taiwan)", source: Source::NoSpelling },
];

/// The pack a time zone's region writes in, where it differs from built-in American
/// English: Settings marks it "Suggested" and never grafts it by itself.
const SUGGESTED: &[(&str, &str)] = &[
    ("Europe/London", "en-gb"), ("Europe/Dublin", "en-gb"), ("Pacific/Auckland", "en-gb"),
    ("America/Toronto", "en-ca"), ("America/Vancouver", "en-ca"),
    ("Europe/Lisbon", "pt-pt"), ("Europe/Paris", "fr"), ("Europe/Berlin", "de"),
    ("Europe/Madrid", "es"), ("Europe/Rome", "it"), ("Europe/Amsterdam", "nl"),
    ("Europe/Stockholm", "sv"), ("Europe/Oslo", "nb"), ("Europe/Copenhagen", "da"),
    ("Europe/Warsaw", "pl"), ("Europe/Prague", "cs"), ("Europe/Vienna", "de-at"),
    ("Europe/Zurich", "de-ch"), ("Europe/Athens", "el"), ("Europe/Istanbul", "tr"),
    ("Europe/Moscow", "ru"), ("America/Mexico_City", "es-mx"), ("America/Sao_Paulo", "pt-br"),
    ("America/Buenos_Aires", "es-ar"), ("America/Bogota", "es-co"), ("America/Santiago", "es-cl"),
    ("Asia/Seoul", "ko"), ("Asia/Jakarta", "id"), ("Asia/Tehran", "fa"),
    ("Asia/Jerusalem", "he"), ("Africa/Cairo", "ar"),
];

/// The pack suggested for a time zone (`Europe/London` gives `en-gb`; every `Australia/`
/// zone gives `en-au`), or `None`.
pub fn suggested_for_zone(zone: &str) -> Option<&'static str> {
    if zone.starts_with("Australia/") { return Some("en-au"); }
    SUGGESTED.iter().find(|(z, _)| *z == zone).map(|(_, l)| *l)
}

/// Every language: [`KEY`] first, then every other pack by locale.
pub fn languages() -> impl Iterator<Item = Language> {
    KEY.iter().copied().chain(
        PACKS
            .iter()
            .filter(|p| !KEY.iter().any(|k| k.locale == p.locale))
            .map(|p| Language { locale: p.locale, name: p.name, english: p.english, source: Source::Pack(p) }),
    )
}

/// How many lines [`languages`] gives.
pub fn language_count() -> usize { languages().count() }

/// The `n`th line of [`languages`].
pub fn language(n: usize) -> Option<Language> { languages().nth(n) }

/// Where an archive member may land inside a pack's folder: its name relative to the
/// folder, or `None` for anything else (folders, links, other names, `..`). A leading
/// `./` is dropped.
pub fn member_target(name: &str) -> Option<&str> {
    let name = name.strip_prefix("./").unwrap_or(name);
    match name {
        "pack.toml" | "spelling.aff" | "spelling.dic" | "hyphenation.pat" => Some(name),
        _ => {
            let file = name.strip_prefix("LICENCES/")?;
            let ok = !file.is_empty()
                && file.len() <= 96
                && file != "."
                && file != ".."
                && !file.starts_with('.')
                && file.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'));
            ok.then_some(name)
        }
    }
}

/// A pack folder's name is its locale; `true` when `name` is one of the catalog's.
pub fn is_pack_folder(name: &str) -> bool { find(name).is_some() }

/// SPDX identifiers whose terms allow combining into a GPL-3 program.
const GPL3_OK: &[&str] = &[
    "MIT",
    // SCOWL's licence (LICENCE-SCOWL.txt): copyright notices kept, otherwise free use; MIT-like.
    "LicenseRef-SCOWL",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "LicenseRef-BSD-Lebedev",
    "Apache-2.0",
    "GPL-1.0-or-later",
    "GPL-2.0-or-later",
    "GPL-3.0-only",
    "GPL-3.0-or-later",
    "LGPL-2.0-or-later",
    "LGPL-2.1-only",
    "LGPL-2.1-or-later",
    "LGPL-3.0-only",
    "LGPL-3.0-or-later",
    "AGPL-3.0-only",
    "AGPL-3.0-or-later",
    "MPL-2.0",
    "CC-BY-4.0",
    "CC-BY-SA-4.0",
    "CC0-1.0",
    "Unlicense",
    "FSFAP",
];

/// Evaluates an SPDX expression (`A AND (B OR C)`) for GPL-3 compatibility: an `OR` needs
/// one compatible side, an `AND` both. An unknown identifier counts as incompatible.
pub fn spdx_gpl3_compatible(expr: &str) -> bool {
    let mut p = Parser { s: expr.as_bytes(), i: 0 };
    let v = p.or();
    p.skip();
    v.unwrap_or(false) && p.i == p.s.len()
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn skip(&mut self) {
        while self.i < self.s.len() && self.s[self.i] == b' ' { self.i += 1; }
    }
    /// The next word's span, from the current position (after spaces).
    fn span(&self) -> (usize, usize) {
        let mut a = self.i;
        while a < self.s.len() && self.s[a] == b' ' { a += 1; }
        let mut b = a;
        while b < self.s.len() && !matches!(self.s[b], b' ' | b'(' | b')') { b += 1; }
        (a, b)
    }
    fn word(&mut self) -> &[u8] {
        let (a, b) = self.span();
        self.i = b;
        &self.s[a..b]
    }
    fn peek_word(&self) -> &[u8] {
        let (a, b) = self.span();
        &self.s[a..b]
    }
    fn or(&mut self) -> Option<bool> {
        let mut v = self.and()?;
        loop {
            self.skip();
            if self.peek_word() == b"OR" {
                self.word();
                let r = self.and()?;
                v = v || r;
            } else {
                return Some(v);
            }
        }
    }
    fn and(&mut self) -> Option<bool> {
        let mut v = self.atom()?;
        loop {
            self.skip();
            if self.peek_word() == b"AND" {
                self.word();
                let r = self.atom()?;
                v = v && r;
            } else {
                return Some(v);
            }
        }
    }
    fn atom(&mut self) -> Option<bool> {
        self.skip();
        if self.s.get(self.i) == Some(&b'(') {
            self.i += 1;
            let v = self.or()?;
            self.skip();
            if self.s.get(self.i) != Some(&b')') { return None; }
            self.i += 1;
            return Some(v);
        }
        let w = self.word();
        if w.is_empty() || w == b"AND" || w == b"OR" { return None; }
        Some(GPL3_OK.iter().any(|ok| ok.as_bytes() == w))
    }
}
