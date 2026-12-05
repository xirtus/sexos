// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The languages SexOS speaks, and how each culture likes its numbers, dates, times,
//! weeks and quotation marks written (CLDR's defaults for the main country of each
//! language, which is what native speakers expect to see).
//!
//! The list only grows at its end: `sex_config`'s `locale.language` stores the tag,
//! and the file stores names, so an older settings file keeps its meaning.

/// Which way a line of text runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction { Ltr, Rtl }

/// The writing system, which decides the fonts and the input method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    Latin, Cyrillic, Greek, Georgian, Hebrew, Han, HanTraditional, Japanese, Hangul,
    // Scripts of the languages in `crate::more` (written, not offered until drawn well).
    Arabic, Armenian, Devanagari, Bengali, Gurmukhi, Gujarati, Odia, Tamil, Telugu, Kannada, Malayalam, Sinhala,
    Thai, Lao, Khmer, Myanmar, Ethiopic,
}

/// How the language is typed beyond a plain keyboard layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// The keyboard layout is enough.
    Keys,
    /// Telex/VNI tone marks composed from Latin keys.
    Vietnamese,
    /// Hanyu Pinyin to simplified characters (crates/sex-ime).
    Pinyin,
    /// Zhuyin (Bopomofo) to traditional characters, Taiwan's standard.
    Zhuyin,
    /// Romaji or kana to kana and kanji.
    Japanese,
    /// Dubeolsik (2-set) jamo composed into Hangul syllables.
    Hangul,
}

/// Who wrote a language's translations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Review {
    /// The source language.
    Source,
    /// Drafted by a machine; every catalogue says so in its first lines and the
    /// Languages page shows a "translation in review" note until a native speaker
    /// signs it off.
    MachineDraft,
    /// Checked by a native speaker.
    Reviewed,
}

/// Day the week starts on in calendars.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weekday { Sunday, Monday, Saturday }

/// Order of day, month and year in a short date.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateOrder { Mdy, Dmy, Ymd }

/// How a culture writes numbers, dates and times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conventions {
    /// Decimal separator.
    pub decimal: char,
    /// Thousands separator.
    pub group: char,
    /// Digits before the first separator is used: 1 groups 1,234; 2 writes 1234 but 12 345.
    pub group_min: u8,
    pub date_order: DateOrder,
    /// Text between day, month and year (`/`, `.`, `. `).
    pub date_sep: &'static str,
    /// Text after the last field (`.` in Serbo-Croatian and Korean dates).
    pub date_end: &'static str,
    /// Day and month written with two digits (`05.03.` rather than `5.3.`).
    pub pad_day_month: bool,
    /// 24-hour clock (false: 12-hour with `am`/`pm`).
    pub clock24: bool,
    pub am: &'static str,
    pub pm: &'static str,
    /// The `am`/`pm` marker goes before the time (Chinese, Korean).
    pub ampm_first: bool,
    pub first_weekday: Weekday,
    /// Opening and closing quotation marks.
    pub quotes: (&'static str, &'static str),
    /// A space before `%` (French, German... written with a no-break space).
    pub percent_space: bool,
    /// `%` goes before the number (Turkish `%50`, Basque `% 50` with `percent_space`).
    pub percent_first: bool,
    /// Text between hours and minutes (`:`; Finnish and Danish write `14.05`).
    pub time_sep: &'static str,
    /// South Asian grouping: the last three digits, then twos (`12,34,567`).
    pub group_lakh: bool,
    /// The ten digits the culture writes, `0` first (Persian `۰۱۲۳۴۵۶۷۸۹`); empty for 0-9.
    pub digits: &'static str,
}

/// One language SexOS speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Language {
    /// BCP 47 tag; catalogues are named by it.
    pub tag: &'static str,
    /// Name in English.
    pub english: &'static str,
    /// Name in the language itself, as its speakers write it.
    pub native: &'static str,
    pub script: Script,
    pub direction: Direction,
    pub input: Input,
    /// Keyboard layouts (sex-keymap names) the setup assistant suggests first.
    pub keyboards: &'static [&'static str],
    /// The time zone the setup assistant suggests first (never chosen for the person).
    pub zone: &'static str,
    pub conventions: Conventions,
    pub review: Review,
}


pub(crate) const fn c(decimal: char, group: char, group_min: u8, date_order: DateOrder, date_sep: &'static str, date_end: &'static str, pad: bool, clock24: bool, first_weekday: Weekday, quotes: (&'static str, &'static str), percent_space: bool) -> Conventions {
    Conventions { decimal, group, group_min, date_order, date_sep, date_end, pad_day_month: pad, clock24, am: "AM", pm: "PM", ampm_first: false, first_weekday, quotes, percent_space, percent_first: false, time_sep: ":", group_lakh: false, digits: "" }
}

use DateOrder::*;
use Weekday::*;

/// Every language, in the order the language list shows them before sorting by the
/// person's own language. Append only.
pub const LANGUAGES: &[Language] = &[
    Language { tag: "en", english: "English", native: "English", script: Script::Latin, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["us", "gb", "us-intl"], zone: "America/New_York",
        conventions: c('.', ',', 1, Mdy, "/", "", false, false, Sunday, ("\u{201c}", "\u{201d}"), false), review: Review::Source },
    Language { tag: "es", english: "Spanish", native: "Español", script: Script::Latin, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["es", "us-intl"], zone: "Europe/Madrid",
        conventions: c(',', '.', 2, Dmy, "/", "", false, true, Monday, ("\u{ab}", "\u{bb}"), true), review: Review::MachineDraft },
    Language { tag: "pt-BR", english: "Portuguese (Brazil)", native: "Português (Brasil)", script: Script::Latin, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["br", "pt", "us-intl"], zone: "America/Sao_Paulo",
        conventions: c(',', '.', 1, Dmy, "/", "", true, true, Sunday, ("\u{201c}", "\u{201d}"), false), review: Review::MachineDraft },
    Language { tag: "fr", english: "French", native: "Français", script: Script::Latin, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["fr", "ca-fr", "ch-fr"], zone: "Europe/Paris",
        conventions: c(',', '\u{202f}', 1, Dmy, "/", "", true, true, Monday, ("\u{ab}\u{202f}", "\u{202f}\u{bb}"), true), review: Review::MachineDraft },
    Language { tag: "de", english: "German", native: "Deutsch", script: Script::Latin, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["de", "ch-de", "at"], zone: "Europe/Berlin",
        conventions: c(',', '.', 1, Dmy, ".", "", true, true, Monday, ("\u{201e}", "\u{201c}"), true), review: Review::MachineDraft },
    Language { tag: "it", english: "Italian", native: "Italiano", script: Script::Latin, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["it"], zone: "Europe/Rome",
        conventions: c(',', '.', 1, Dmy, "/", "", true, true, Monday, ("\u{ab}", "\u{bb}"), false), review: Review::MachineDraft },
    Language { tag: "sh-Latn", english: "Serbo-Croatian (Latin)", native: "Srpskohrvatski (latinica)", script: Script::Latin, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["hr", "rs-latin", "ba"], zone: "Europe/Belgrade",
        conventions: c(',', '.', 1, Dmy, ". ", ".", false, true, Monday, ("\u{201e}", "\u{201d}"), false), review: Review::MachineDraft },
    Language { tag: "sh-Cyrl", english: "Serbo-Croatian (Cyrillic)", native: "Српскохрватски (ћирилица)", script: Script::Cyrillic, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["rs", "ba-cyrillic"], zone: "Europe/Belgrade",
        conventions: c(',', '.', 1, Dmy, ". ", ".", false, true, Monday, ("\u{201e}", "\u{201c}"), false), review: Review::MachineDraft },
    Language { tag: "ru", english: "Russian", native: "Русский", script: Script::Cyrillic, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["ru", "us"], zone: "Europe/Moscow",
        conventions: c(',', '\u{a0}', 1, Dmy, ".", "", true, true, Monday, ("\u{ab}", "\u{bb}"), true), review: Review::MachineDraft },
    Language { tag: "ka", english: "Georgian", native: "ქართული", script: Script::Georgian, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["ge", "us"], zone: "Asia/Tbilisi",
        conventions: c(',', '\u{a0}', 1, Dmy, ".", "", true, true, Monday, ("\u{201e}", "\u{201c}"), false), review: Review::MachineDraft },
    Language { tag: "el", english: "Greek", native: "Ελληνικά", script: Script::Greek, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["gr", "us"], zone: "Europe/Athens",
        conventions: Conventions { am: "π.μ.", pm: "μ.μ.", ..c(',', '.', 1, Dmy, "/", "", false, false, Monday, ("\u{ab}", "\u{bb}"), false) }, review: Review::MachineDraft },
    Language { tag: "he", english: "Hebrew", native: "עברית", script: Script::Hebrew, direction: Direction::Rtl, input: Input::Keys,
        keyboards: &["il", "us"], zone: "Asia/Jerusalem",
        conventions: c('.', ',', 1, Dmy, ".", "", false, true, Sunday, ("\u{201d}", "\u{201d}"), false), review: Review::MachineDraft },
    Language { tag: "pl", english: "Polish", native: "Polski", script: Script::Latin, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["pl", "us"], zone: "Europe/Warsaw",
        conventions: c(',', '\u{a0}', 2, Dmy, ".", "", true, true, Monday, ("\u{201e}", "\u{201d}"), false), review: Review::MachineDraft },
    Language { tag: "tr", english: "Turkish", native: "Türkçe", script: Script::Latin, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["tr", "tr-f"], zone: "Europe/Istanbul",
        conventions: Conventions { percent_first: true, ..c(',', '.', 1, Dmy, ".", "", true, true, Monday, ("\u{201c}", "\u{201d}"), false) }, review: Review::MachineDraft },
    Language { tag: "ja", english: "Japanese", native: "日本語", script: Script::Japanese, direction: Direction::Ltr, input: Input::Japanese,
        keyboards: &["jp", "us"], zone: "Asia/Tokyo",
        conventions: c('.', ',', 1, Ymd, "/", "", true, true, Sunday, ("\u{300c}", "\u{300d}"), false), review: Review::MachineDraft },
    Language { tag: "vi", english: "Vietnamese", native: "Tiếng Việt", script: Script::Latin, direction: Direction::Ltr, input: Input::Vietnamese,
        keyboards: &["vi-telex", "us"], zone: "Asia/Ho_Chi_Minh",
        conventions: c(',', '.', 1, Dmy, "/", "", true, true, Monday, ("\u{201c}", "\u{201d}"), false), review: Review::MachineDraft },
    Language { tag: "zh-Hans-CN", english: "Chinese (PRC, Simplified)", native: "简体中文（中国大陆）", script: Script::Han, direction: Direction::Ltr, input: Input::Pinyin,
        keyboards: &["zh-pinyin", "us"], zone: "Asia/Shanghai",
        conventions: c('.', ',', 1, Ymd, "/", "", false, true, Monday, ("\u{201c}", "\u{201d}"), false), review: Review::MachineDraft },
    Language { tag: "zh-Hant-TW", english: "Chinese (Taiwan, Traditional)", native: "繁體中文（台灣）", script: Script::HanTraditional, direction: Direction::Ltr, input: Input::Zhuyin,
        keyboards: &["zh-zhuyin", "us"], zone: "Asia/Taipei",
        conventions: Conventions { am: "上午", pm: "下午", ampm_first: true, ..c('.', ',', 1, Ymd, "/", "", false, false, Sunday, ("\u{300c}", "\u{300d}"), false) }, review: Review::MachineDraft },
    Language { tag: "ko", english: "Korean", native: "한국어", script: Script::Hangul, direction: Direction::Ltr, input: Input::Hangul,
        keyboards: &["ko-2set", "us"], zone: "Asia/Seoul",
        conventions: Conventions { am: "오전", pm: "오후", ampm_first: true, ..c('.', ',', 1, Ymd, ". ", ".", false, false, Sunday, ("\u{201c}", "\u{201d}"), false) }, review: Review::MachineDraft },
    Language { tag: "uk", english: "Ukrainian", native: "Українська", script: Script::Cyrillic, direction: Direction::Ltr, input: Input::Keys,
        keyboards: &["ua", "us"], zone: "Europe/Kyiv",
        conventions: c(',', '\u{a0}', 1, Dmy, ".", "", true, true, Monday, ("\u{ab}", "\u{bb}"), false), review: Review::MachineDraft },
];

/// Every tag, in [`LANGUAGES`] order: the choice list of `locale.language`.
pub const TAGS: &[&str] = &[
    "en", "es", "pt-BR", "fr", "de", "it", "sh-Latn", "sh-Cyrl", "ru", "ka", "el", "he", "pl", "tr", "ja", "vi", "zh-Hans-CN", "zh-Hant-TW", "ko", "uk",
];

/// The language with tag `tag`, or the closest one (`pt` finds `pt-BR`, `zh-TW` finds
/// Taiwan Chinese, `sr` finds Serbo-Croatian Latin).
pub fn language(tag: &str) -> Option<&'static Language> {
    let t = tag.replace('_', "-");
    if let Some(l) = LANGUAGES.iter().find(|l| l.tag.eq_ignore_ascii_case(&t)) { return Some(l); }
    let lower = t.to_ascii_lowercase();
    let alias = match lower.as_str() {
        "zh" | "zh-cn" | "zh-sg" | "zh-hans" => "zh-Hans-CN",
        "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant" => "zh-Hant-TW",
        "sr-cyrl" | "sr-rs" | "sh-cyrl" => "sh-Cyrl",
        "sh" | "sr" | "hr" | "bs" | "cnr" | "sr-latn" | "hr-hr" | "bs-ba" => "sh-Latn",
        "iw" => "he",
        "pt" | "pt-pt" => "pt-BR",
        _ => "",
    };
    if !alias.is_empty() { return LANGUAGES.iter().find(|l| l.tag == alias); }
    let base = lower.split('-').next().unwrap_or("");
    LANGUAGES.iter().find(|l| l.tag.split('-').next().map_or(false, |b| b.eq_ignore_ascii_case(base)))
}

