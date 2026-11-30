// SPDX-License-Identifier: GPL-3.0-only
use alloc::string::String;

pub(super) fn display(title: &str, code: &str, subtitles: bool, index: usize) -> String {
    let title = title.trim();
    let code = code.trim();
    let language = match code.to_ascii_lowercase().as_str() {
        "" | "und" => "",
        "ar" | "ara" => "Arabic",
        "bn" | "ben" => "Bengali",
        "bg" | "bul" => "Bulgarian",
        "ca" | "cat" => "Catalan",
        "cs" | "ces" | "cze" => "Czech",
        "da" | "dan" => "Danish",
        "de" | "deu" | "ger" => "German",
        "el" | "ell" | "gre" => "Greek",
        "en" | "eng" => "English",
        "es" | "spa" => "Spanish",
        "fa" | "fas" | "per" => "Persian",
        "fi" | "fin" => "Finnish",
        "fr" | "fra" | "fre" => "French",
        "he" | "heb" => "Hebrew",
        "hi" | "hin" => "Hindi",
        "hr" | "hrv" => "Croatian",
        "hu" | "hun" => "Hungarian",
        "id" | "ind" => "Indonesian",
        "it" | "ita" => "Italian",
        "ja" | "jpn" => "Japanese",
        "ko" | "kor" => "Korean",
        "ms" | "msa" | "may" => "Malay",
        "nl" | "nld" | "dut" => "Dutch",
        "no" | "nor" => "Norwegian",
        "pl" | "pol" => "Polish",
        "pt" | "por" => "Portuguese",
        "ro" | "ron" | "rum" => "Romanian",
        "ru" | "rus" => "Russian",
        "sk" | "slk" | "slo" => "Slovak",
        "sr" | "srp" => "Serbian",
        "sv" | "swe" => "Swedish",
        "ta" | "tam" => "Tamil",
        "te" | "tel" => "Telugu",
        "th" | "tha" => "Thai",
        "tr" | "tur" => "Turkish",
        "uk" | "ukr" => "Ukrainian",
        "vi" | "vie" => "Vietnamese",
        "zh" | "zho" | "chi" => "Chinese",
        _ => code,
    };
    if title.is_empty() && language.is_empty() {
        alloc::format!("{} {}", if subtitles { "Subtitle" } else { "Audio" }, index + 1)
    } else if title.is_empty() || (!language.is_empty() && title.eq_ignore_ascii_case(code)) {
        String::from(language)
    } else if language.is_empty() || title.eq_ignore_ascii_case(language) {
        String::from(title)
    } else {
        alloc::format!("{title} ({language})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn labels_keep_titles_and_unknown_languages() {
        for (code, expected) in [("eng", "English"), ("spa", "Spanish"), ("fre", "French"),
            ("FRA", "French"), ("ger", "German"), ("deu", "German"), ("qaa", "qaa")] {
            assert_eq!(display("", code, true, 1), expected);
        }
        assert_eq!(display("Commentary", "en", false, 0), "Commentary (English)");
        assert_eq!(display("English", "eng", true, 0), "English");
        assert_eq!(display("", "und", true, 1), "Subtitle 2");
        assert_eq!(display("", "", false, 1), "Audio 2");
    }
}
