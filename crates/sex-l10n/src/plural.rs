// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! CLDR cardinal plural categories (unicode.org/cldr, plurals.xml) for the languages
//! SexOS ships; any other language uses `one`/`other` like English.

/// The CLDR plural category of `n` in language `lang` (a BCP 47 tag).
pub fn plural(lang: &str, n: f64) -> &'static str {
    let int = (n - libm::trunc(n)) == 0.0 && n >= 0.0;
    let i = libm::fabs(n) as u64;
    let base = lang.split(['-', '_']).next().unwrap_or(lang);
    match base {
        // No plural forms.
        "ja" | "zh" | "ko" | "th" | "vi" | "id" | "ms" | "lo" | "my" => "other",
        // 0 and 1 are singular.
        "fr" => if i <= 1 { "one" } else { "other" },
        "pt" => if lang.contains("PT") { if int && i == 1 { "one" } else { "other" } } else if i <= 1 { "one" } else { "other" },
        // East Slavic: one / few / many (integers), other (fractions).
        "ru" | "uk" | "be" => {
            if !int { return "other"; }
            let (m10, m100) = (i % 10, i % 100);
            if m10 == 1 && m100 != 11 { "one" } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) { "few" } else { "many" }
        }
        // Serbo-Croatian (sh, sr, hr, bs): one / few / other, fractions by their digits;
        // integers are what the system counts.
        "sh" | "sr" | "hr" | "bs" | "cnr" => {
            if !int { return "other"; }
            let (m10, m100) = (i % 10, i % 100);
            if m10 == 1 && m100 != 11 { "one" } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) { "few" } else { "other" }
        }
        "pl" => {
            if !int { return "other"; }
            let (m10, m100) = (i % 10, i % 100);
            if i == 1 { "one" } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) { "few" } else { "many" }
        }
        "cs" | "sk" => if !int { "many" } else if i == 1 { "one" } else if (2..=4).contains(&i) { "few" } else { "other" },
        "ar" => {
            if !int { return "other"; }
            let m100 = i % 100;
            match i { 0 => "zero", 1 => "one", 2 => "two", _ if (3..=10).contains(&m100) => "few", _ if (11..=99).contains(&m100) => "many", _ => "other" }
        }
        "he" => if int && i == 1 { "one" } else if int && i == 2 { "two" } else { "other" },
        // The languages of `crate::more` (CLDR plurals.xml; integers are what the system counts).
        "yo" | "ig" | "km" | "jv" | "su" => "other",
        // 0 and 1 are singular.
        "hi" | "bn" | "gu" | "kn" | "as" | "fa" | "am" | "zu" | "hy" | "pa" | "si" | "ti" => if i <= 1 && (int || i == 0) { "one" } else { "other" },
        "fil" | "tl" => if int && ((1..=3).contains(&i) || !matches!(i % 10, 4 | 6 | 9)) { "one" } else { "other" },
        "is" | "mk" => if int && i % 10 == 1 && i % 100 != 11 { "one" } else { "other" },
        "ro" | "mo" => if int && i == 1 { "one" } else if !int || i == 0 || (2..=19).contains(&(i % 100)) { "few" } else { "other" },
        "lt" => {
            if !int { return "many"; }
            let (m10, m100) = (i % 10, i % 100);
            if m10 == 1 && !(11..=19).contains(&m100) { "one" } else if (2..=9).contains(&m10) && !(11..=19).contains(&m100) { "few" } else { "other" }
        }
        "lv" => {
            let (m10, m100) = (i % 10, i % 100);
            if int && (m10 == 0 || (11..=19).contains(&m100)) { "zero" } else if int && m10 == 1 && m100 != 11 { "one" } else { "other" }
        }
        "sl" => {
            if !int { return "few"; }
            match i % 100 { 1 => "one", 2 => "two", 3 | 4 => "few", _ => "other" }
        }
        "ga" => {
            if !int { return "other"; }
            match i { 1 => "one", 2 => "two", 3..=6 => "few", 7..=10 => "many", _ => "other" }
        }
        "cy" => {
            if !int { return "other"; }
            match i { 0 => "zero", 1 => "one", 2 => "two", 3 => "few", 6 => "many", _ => "other" }
        }
        "mt" => {
            if !int { return "other"; }
            let m100 = i % 100;
            if i == 1 { "one" } else if i == 2 { "two" } else if i == 0 || (3..=10).contains(&m100) { "few" } else if (11..=19).contains(&m100) { "many" } else { "other" }
        }
        // English, German, Spanish, Italian, Greek, Georgian, Turkish and most others.
        _ => if int && i == 1 { "one" } else { "other" },
    }
}

/// The categories language `lang` uses, `other` last: what a translation must cover.
pub fn categories(lang: &str) -> &'static [&'static str] {
    match lang.split(['-', '_']).next().unwrap_or(lang) {
        "ja" | "zh" | "ko" | "th" | "vi" | "id" | "ms" | "lo" | "my" | "yo" | "ig" | "km" | "jv" | "su" => &["other"],
        "ro" | "mo" => &["one", "few", "other"],
        "lt" => &["one", "few", "many", "other"],
        "lv" => &["zero", "one", "other"],
        "sl" => &["one", "two", "few", "other"],
        "ga" | "mt" => &["one", "two", "few", "many", "other"],
        "cy" => &["zero", "one", "two", "few", "many", "other"],
        "ru" | "uk" | "be" | "pl" => &["one", "few", "many", "other"],
        "sh" | "sr" | "hr" | "bs" | "cnr" => &["one", "few", "other"],
        "cs" | "sk" => &["one", "few", "many", "other"],
        "ar" => &["zero", "one", "two", "few", "many", "other"],
        "he" => &["one", "two", "other"],
        _ => &["one", "other"],
    }
}
