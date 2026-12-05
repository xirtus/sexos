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
        // English, German, Spanish, Italian, Greek, Georgian, Turkish and most others.
        _ => if int && i == 1 { "one" } else { "other" },
    }
}

/// The categories language `lang` uses, `other` last: what a translation must cover.
pub fn categories(lang: &str) -> &'static [&'static str] {
    match lang.split(['-', '_']).next().unwrap_or(lang) {
        "ja" | "zh" | "ko" | "th" | "vi" | "id" | "ms" | "lo" | "my" => &["other"],
        "ru" | "uk" | "be" | "pl" => &["one", "few", "many", "other"],
        "sh" | "sr" | "hr" | "bs" | "cnr" => &["one", "few", "other"],
        "cs" | "sk" => &["one", "few", "many", "other"],
        "ar" => &["zero", "one", "two", "few", "many", "other"],
        "he" => &["one", "two", "other"],
        _ => &["one", "other"],
    }
}
