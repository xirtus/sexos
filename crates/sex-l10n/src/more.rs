// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The next languages: translated and tested, not offered yet.
//!
//! [`crate::LANGUAGES`] is the list people choose from, and settings store an index
//! into it. A language moves there (appended, never inserted) once the system can
//! draw and shape its script well and it has a keyboard; until then its row and its
//! catalogue (`catalogs/more/<tag>.ftl`) live here. The catalogues are not built into
//! programs, so they cost a program nothing: a program that wants one loads the file
//! and hands it to [`crate::Strings::add`]. They may lack messages English gained
//! since they were written (English shows instead); the tests report how complete
//! each one is. Conventions are CLDR's for the language's main country.
use crate::languages::{c, Conventions, DateOrder::*, Direction, Input, Language, Review, Script, Weekday::*};

const fn l(tag: &'static str, english: &'static str, native: &'static str, script: Script, keyboards: &'static [&'static str], zone: &'static str, conventions: Conventions) -> Language {
    let direction = match script { Script::Arabic | Script::Hebrew => Direction::Rtl, _ => Direction::Ltr };
    Language { tag, english, native, script, direction, input: Input::Keys, keyboards, zone, conventions, review: Review::MachineDraft }
}

const NB: char = '\u{a0}';
const Q66: (&str, &str) = ("\u{201c}", "\u{201d}"); // “ ”
const Q99L: (&str, &str) = ("\u{201e}", "\u{201c}"); // „ “
const Q99R: (&str, &str) = ("\u{201e}", "\u{201d}"); // „ ”
const GUIL: (&str, &str) = ("\u{ab}", "\u{bb}"); // « »
const DEVA: &str = "०१२३४५६७८९";
const BENG: &str = "০১২৩৪৫৬৭৮৯";
const ARAB: &str = "٠١٢٣٤٥٦٧٨٩";
const PERS: &str = "۰۱۲۳۴۵۶۷۸۹";

/// India's way with numbers and dates: lakh grouping, d/M/y, a 12-hour clock, Sunday first.
const fn india(sep: &'static str, order: crate::DateOrder) -> Conventions {
    Conventions { group_lakh: true, ..c('.', ',', 1, order, sep, "", false, false, Sunday, Q66, false) }
}

/// The languages written and waiting, in the order they were added. Append only.
pub const MORE: &[Language] = &[
    // Europe, Latin script.
    l("nl", "Dutch", "Nederlands", Script::Latin, &["us-intl", "nl"], "Europe/Amsterdam", c(',', '.', 1, Dmy, "-", "", true, true, Monday, ("\u{2018}", "\u{2019}"), false)),
    l("sv", "Swedish", "Svenska", Script::Latin, &["se"], "Europe/Stockholm", c(',', NB, 1, Ymd, "-", "", true, true, Monday, ("\u{201d}", "\u{201d}"), true)),
    l("da", "Danish", "Dansk", Script::Latin, &["dk"], "Europe/Copenhagen", Conventions { time_sep: ".", ..c(',', '.', 1, Dmy, ".", "", true, true, Monday, Q66, true) }),
    l("nb", "Norwegian Bokmål", "Norsk bokmål", Script::Latin, &["no"], "Europe/Oslo", c(',', NB, 1, Dmy, ".", "", true, true, Monday, GUIL, true)),
    l("fi", "Finnish", "Suomi", Script::Latin, &["fi"], "Europe/Helsinki", Conventions { time_sep: ".", ..c(',', NB, 1, Dmy, ".", "", false, true, Monday, ("\u{201d}", "\u{201d}"), true) }),
    l("is", "Icelandic", "Íslenska", Script::Latin, &["is"], "Atlantic/Reykjavik", c(',', '.', 1, Dmy, ".", "", false, true, Monday, Q99L, false)),
    l("cs", "Czech", "Čeština", Script::Latin, &["cz", "cz-qwerty"], "Europe/Prague", c(',', NB, 1, Dmy, ". ", "", false, true, Monday, Q99L, true)),
    l("sk", "Slovak", "Slovenčina", Script::Latin, &["sk", "sk-qwerty"], "Europe/Bratislava", c(',', NB, 1, Dmy, ". ", "", false, true, Monday, Q99L, true)),
    l("hu", "Hungarian", "Magyar", Script::Latin, &["hu"], "Europe/Budapest", c(',', NB, 1, Ymd, ". ", ".", true, true, Monday, Q99R, false)),
    l("ro", "Romanian", "Română", Script::Latin, &["ro"], "Europe/Bucharest", c(',', '.', 1, Dmy, ".", "", true, true, Monday, Q99R, true)),
    l("sl", "Slovenian", "Slovenščina", Script::Latin, &["si"], "Europe/Ljubljana", c(',', '.', 1, Dmy, ". ", "", false, true, Monday, Q99L, true)),
    l("lt", "Lithuanian", "Lietuvių", Script::Latin, &["lt"], "Europe/Vilnius", c(',', NB, 1, Ymd, "-", "", true, true, Monday, Q99L, true)),
    l("lv", "Latvian", "Latviešu", Script::Latin, &["lv"], "Europe/Riga", c(',', NB, 2, Dmy, ".", ".", true, true, Monday, Q66, false)),
    l("et", "Estonian", "Eesti", Script::Latin, &["ee"], "Europe/Tallinn", c(',', NB, 2, Dmy, ".", "", true, true, Monday, Q99L, false)),
    l("ca", "Catalan", "Català", Script::Latin, &["es", "us-intl"], "Europe/Madrid", c(',', '.', 2, Dmy, "/", "", false, true, Monday, GUIL, true)),
    l("gl", "Galician", "Galego", Script::Latin, &["es", "us-intl"], "Europe/Madrid", c(',', '.', 1, Dmy, "/", "", true, true, Monday, GUIL, true)),
    l("eu", "Basque", "Euskara", Script::Latin, &["es", "fr"], "Europe/Madrid", Conventions { percent_first: true, ..c(',', '.', 1, Ymd, "/", "", false, true, Monday, GUIL, true) }),
    l("ga", "Irish", "Gaeilge", Script::Latin, &["ie", "gb"], "Europe/Dublin", c('.', ',', 1, Dmy, "/", "", true, true, Monday, Q66, false)),
    l("cy", "Welsh", "Cymraeg", Script::Latin, &["gb"], "Europe/London", c('.', ',', 1, Dmy, "/", "", true, true, Monday, ("\u{2018}", "\u{2019}"), false)),
    l("mt", "Maltese", "Malti", Script::Latin, &["mt", "gb"], "Europe/Malta", c('.', ',', 1, Dmy, "/", "", true, true, Sunday, Q66, false)),
    l("sq", "Albanian", "Shqip", Script::Latin, &["al"], "Europe/Tirane", c(',', NB, 1, Dmy, ".", "", false, true, Monday, GUIL, false)),
    l("af", "Afrikaans", "Afrikaans", Script::Latin, &["us", "us-intl"], "Africa/Johannesburg", c(',', NB, 1, Ymd, "-", "", true, true, Sunday, Q66, false)),
    l("pt-PT", "Portuguese (Portugal)", "Português (Portugal)", Script::Latin, &["pt"], "Europe/Lisbon", c(',', NB, 2, Dmy, "/", "", true, true, Monday, GUIL, false)),
    l("es-419", "Spanish (Latin America)", "Español (Latinoamérica)", Script::Latin, &["latam", "us-intl"], "America/Mexico_City", c('.', ',', 1, Dmy, "/", "", false, true, Monday, Q66, true)),
    l("fr-CA", "French (Canada)", "Français (Canada)", Script::Latin, &["ca-fr", "ca-multix"], "America/Toronto", c(',', NB, 1, Ymd, "-", "", true, true, Sunday, ("\u{ab}\u{a0}", "\u{a0}\u{bb}"), true)),
    l("en-GB", "English (United Kingdom)", "English (United Kingdom)", Script::Latin, &["gb"], "Europe/London", c('.', ',', 1, Dmy, "/", "", true, true, Monday, ("\u{2018}", "\u{2019}"), false)),
    // Cyrillic script.
    l("bg", "Bulgarian", "Български", Script::Cyrillic, &["bg", "bg-phonetic"], "Europe/Sofia", c(',', NB, 2, Dmy, ".", " г.", true, true, Monday, Q99L, false)),
    l("mk", "Macedonian", "Македонски", Script::Cyrillic, &["mk"], "Europe/Skopje", c(',', '.', 1, Dmy, ".", "", false, true, Monday, Q99L, true)),
    l("be", "Belarusian", "Беларуская", Script::Cyrillic, &["by"], "Europe/Minsk", c(',', NB, 2, Dmy, ".", "", true, true, Monday, GUIL, true)),
    l("kk", "Kazakh", "Қазақ тілі", Script::Cyrillic, &["kz"], "Asia/Almaty", c(',', NB, 1, Dmy, ".", "", true, true, Monday, GUIL, false)),
    l("ky", "Kyrgyz", "Кыргызча", Script::Cyrillic, &["kg"], "Asia/Bishkek", c(',', NB, 1, Dmy, ".", "", true, true, Monday, GUIL, false)),
    l("mn", "Mongolian", "Монгол", Script::Cyrillic, &["mn"], "Asia/Ulaanbaatar", c('.', ',', 1, Ymd, ".", "", true, true, Monday, Q66, false)),
    l("tg", "Tajik", "Тоҷикӣ", Script::Cyrillic, &["tj"], "Asia/Dushanbe", c(',', NB, 1, Dmy, ".", "", true, true, Monday, GUIL, false)),
    // Latin script, Asia and Africa.
    l("id", "Indonesian", "Bahasa Indonesia", Script::Latin, &["us"], "Asia/Jakarta", Conventions { time_sep: ".", ..c(',', '.', 1, Dmy, "/", "", true, true, Sunday, Q66, false) }),
    l("ms", "Malay", "Bahasa Melayu", Script::Latin, &["us"], "Asia/Kuala_Lumpur", Conventions { am: "PG", pm: "PTG", ..c('.', ',', 1, Dmy, "/", "", true, false, Monday, Q66, false) }),
    l("fil", "Filipino", "Filipino", Script::Latin, &["us"], "Asia/Manila", c('.', ',', 1, Mdy, "/", "", false, false, Sunday, Q66, false)),
    l("sw", "Swahili", "Kiswahili", Script::Latin, &["us"], "Africa/Nairobi", c('.', ',', 1, Dmy, "/", "", true, true, Monday, Q66, false)),
    l("uz", "Uzbek", "Oʻzbekcha", Script::Latin, &["uz", "us"], "Asia/Tashkent", c(',', NB, 1, Dmy, "/", "", true, true, Monday, Q66, false)),
    l("az", "Azerbaijani", "Azərbaycan dili", Script::Latin, &["az"], "Asia/Baku", c(',', '.', 1, Dmy, ".", "", true, true, Monday, Q66, false)),
    l("ha", "Hausa", "Hausa", Script::Latin, &["ng", "us"], "Africa/Lagos", c('.', ',', 1, Dmy, "/", "", false, true, Monday, Q66, false)),
    l("yo", "Yoruba", "Yorùbá", Script::Latin, &["ng", "us"], "Africa/Lagos", c('.', ',', 1, Dmy, "/", "", false, true, Monday, Q66, false)),
    l("ig", "Igbo", "Igbo", Script::Latin, &["ng", "us"], "Africa/Lagos", c('.', ',', 1, Dmy, "/", "", false, true, Monday, Q66, false)),
    l("zu", "Zulu", "isiZulu", Script::Latin, &["us"], "Africa/Johannesburg", c('.', ',', 1, Mdy, "/", "", false, true, Sunday, Q66, false)),
    l("so", "Somali", "Soomaali", Script::Latin, &["us"], "Africa/Mogadishu", Conventions { am: "GH", pm: "GD", ..c('.', ',', 1, Dmy, "/", "", true, false, Monday, Q66, false) }),
    // Armenian.
    l("hy", "Armenian", "Հայերեն", Script::Armenian, &["am", "us"], "Asia/Yerevan", c(',', NB, 1, Dmy, ".", "", true, true, Monday, GUIL, false)),
    // Arabic script, right to left.
    l("ar", "Arabic", "العربية", Script::Arabic, &["ara", "us"], "Africa/Cairo", Conventions { am: "ص", pm: "م", ..c('.', ',', 1, Dmy, "/", "", false, false, Saturday, ("\u{201d}", "\u{201c}"), false) }),
    l("fa", "Persian", "فارسی", Script::Arabic, &["ir", "us"], "Asia/Tehran", Conventions { digits: PERS, ..c('\u{66b}', '\u{66c}', 1, Ymd, "/", "", false, true, Saturday, GUIL, false) }),
    l("ur", "Urdu", "اردو", Script::Arabic, &["pk", "us"], "Asia/Karachi", c('.', ',', 1, Dmy, "/", "", false, false, Sunday, ("\u{201d}", "\u{201c}"), false)),
    l("ps", "Pashto", "پښتو", Script::Arabic, &["af", "us"], "Asia/Kabul", Conventions { digits: PERS, ..c('\u{66b}', '\u{66c}', 1, Ymd, "/", "", false, true, Saturday, Q66, false) }),
    l("ckb", "Central Kurdish (Sorani)", "کوردیی ناوەندی", Script::Arabic, &["iq-ku", "us"], "Asia/Baghdad", Conventions { digits: ARAB, am: "ب.ن", pm: "د.ن", ..c('\u{66b}', '\u{66c}', 1, Ymd, "-", "", true, false, Saturday, Q66, false) }),
    l("ug", "Uyghur", "ئۇيغۇرچە", Script::Arabic, &["ug", "us"], "Asia/Urumqi", c('.', ',', 1, Ymd, "-", "", true, true, Sunday, GUIL, false)),
    // South Asia.
    l("hi", "Hindi", "हिन्दी", Script::Devanagari, &["in", "us"], "Asia/Kolkata", Conventions { am: "am", pm: "pm", ..india("/", Dmy) }),
    l("bn", "Bengali", "বাংলা", Script::Bengali, &["bd", "in-ben", "us"], "Asia/Dhaka", Conventions { digits: BENG, ..india("/", Dmy) }),
    l("pa", "Punjabi", "ਪੰਜਾਬੀ", Script::Gurmukhi, &["in-guru", "us"], "Asia/Kolkata", Conventions { am: "ਪੂ.ਦੁ.", pm: "ਬਾ.ਦੁ.", ..india("/", Dmy) }),
    l("gu", "Gujarati", "ગુજરાતી", Script::Gujarati, &["in-guj", "us"], "Asia/Kolkata", india("/", Dmy)),
    l("mr", "Marathi", "मराठी", Script::Devanagari, &["in-mar", "us"], "Asia/Kolkata", Conventions { digits: DEVA, ..india("/", Dmy) }),
    l("ne", "Nepali", "नेपाली", Script::Devanagari, &["np", "us"], "Asia/Kathmandu", Conventions { digits: DEVA, clock24: true, ..india("/", Ymd) }),
    l("ta", "Tamil", "தமிழ்", Script::Tamil, &["in-tam", "us"], "Asia/Kolkata", Conventions { am: "முற்பகல்", pm: "பிற்பகல்", ampm_first: true, ..india("/", Dmy) }),
    l("te", "Telugu", "తెలుగు", Script::Telugu, &["in-tel", "us"], "Asia/Kolkata", Conventions { pad_day_month: true, ..india("-", Dmy) }),
    l("kn", "Kannada", "ಕನ್ನಡ", Script::Kannada, &["in-kan", "us"], "Asia/Kolkata", Conventions { group_lakh: false, am: "ಪೂರ್ವಾಹ್ನ", pm: "ಅಪರಾಹ್ನ", ..india("/", Dmy) }),
    l("ml", "Malayalam", "മലയാളം", Script::Malayalam, &["in-mal", "us"], "Asia/Kolkata", india("/", Dmy)),
    l("si", "Sinhala", "සිංහල", Script::Sinhala, &["lk", "us"], "Asia/Colombo", Conventions { time_sep: ".", ..c('.', ',', 1, Ymd, "-", "", true, true, Monday, Q66, false) }),
    l("or", "Odia", "ଓଡ଼ିଆ", Script::Odia, &["in-ori", "us"], "Asia/Kolkata", india("/", Mdy)),
    l("as", "Assamese", "অসমীয়া", Script::Bengali, &["in-asm", "us"], "Asia/Kolkata", Conventions { digits: BENG, am: "পূৰ্বাহ্ন", pm: "অপৰাহ্ন", ampm_first: true, time_sep: ".", ..india("-", Dmy) }),
    // South-East Asia.
    l("th", "Thai", "ไทย", Script::Thai, &["th", "us"], "Asia/Bangkok", c('.', ',', 1, Dmy, "/", "", false, true, Sunday, Q66, false)),
    l("lo", "Lao", "ລາວ", Script::Lao, &["la", "us"], "Asia/Vientiane", c(',', '.', 1, Dmy, "/", "", false, true, Sunday, Q66, false)),
    l("km", "Khmer", "ខ្មែរ", Script::Khmer, &["kh", "us"], "Asia/Phnom_Penh", c(',', '.', 1, Dmy, "/", "", false, false, Sunday, Q66, false)),
    l("my", "Burmese", "မြန်မာ", Script::Myanmar, &["mm", "us"], "Asia/Yangon", Conventions { digits: "၀၁၂၃၄၅၆၇၈၉", ..c('.', ',', 1, Dmy, "/", "", false, true, Sunday, Q66, false) }),
    // Ethiopic.
    l("am", "Amharic", "አማርኛ", Script::Ethiopic, &["et", "us"], "Africa/Addis_Ababa", Conventions { am: "ጥዋት", pm: "ከሰዓት", ..c('.', ',', 1, Dmy, "/", "", true, false, Sunday, GUIL, false) }),
    // Hong Kong writes Traditional Chinese with its own words and Cantonese habits.
    l("zh-Hant-HK", "Chinese (Hong Kong, Traditional)", "繁體中文（香港）", Script::HanTraditional, &["us"], "Asia/Hong_Kong", Conventions { am: "上午", pm: "下午", ampm_first: true, ..c('.', ',', 1, Dmy, "/", "", false, false, Sunday, ("\u{300c}", "\u{300d}"), false) }),
];

/// The waiting language with exactly tag `tag` (case ignored, `_` for `-` accepted).
pub fn more(tag: &str) -> Option<&'static Language> {
    let t = tag.replace('_', "-");
    MORE.iter().find(|l| l.tag.eq_ignore_ascii_case(&t))
}
