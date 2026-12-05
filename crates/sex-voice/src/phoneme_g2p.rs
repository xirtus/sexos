// SPDX-License-Identifier: GPL-3.0-only
//! Deterministic `#![no_std]` + `alloc` English text normalizer and
//! lexicon + rule-based Grapheme-to-Phoneme (G2P) converter.
//!
//! Emits ARPAbet [`Phoneme`] tokens with lexical stress (`0`, `1`, `2`)
//! and punctuation pause markers for on-device SexOS TTS synthesis.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Lexical stress levels matching CMUdict / ARPAbet conventions.
pub const STRESS_NONE: u8 = 0;
pub const STRESS_PRIMARY: u8 = 1;
pub const STRESS_SECONDARY: u8 = 2;

/// Punctuation-driven pause and clause-boundary categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseKind {
    /// Comma, semicolon, colon, or dash pause.
    Short,
    /// Declarative sentence-ending pause (`.`).
    Period,
    /// Interrogative sentence-ending pause (`?`).
    Question,
    /// Exclamatory sentence-ending pause (`!`).
    Exclamation,
}

/// ARPAbet phoneme inventory (39 English phonemes) plus punctuation pauses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phoneme {
    // Vowels (15)
    AA, // odd
    AE, // at
    AH, // hut
    AO, // ought
    AW, // cow
    AY, // hide
    EH, // Ed
    ER, // hurt
    EY, // ate
    IH, // it
    IY, // eat
    OW, // oat
    OY, // toy
    UH, // hood
    UW, // two
    // Stops (6)
    P,
    B,
    T,
    D,
    K,
    G,
    // Affricates (2)
    CH,
    JH,
    // Fricatives (9)
    F,
    V,
    TH,
    DH,
    S,
    Z,
    SH,
    ZH,
    HH,
    // Nasals (3)
    M,
    N,
    NG,
    // Liquids & Glides (4)
    L,
    R,
    W,
    Y,
    // Punctuation pause marker
    Pause(PauseKind),
}

impl Phoneme {
    /// Returns `true` for the 15 ARPAbet vowels.
    pub const fn is_vowel(self) -> bool {
        matches!(
            self,
            Self::AA
                | Self::AE
                | Self::AH
                | Self::AO
                | Self::AW
                | Self::AY
                | Self::EH
                | Self::ER
                | Self::EY
                | Self::IH
                | Self::IY
                | Self::OW
                | Self::OY
                | Self::UH
                | Self::UW
        )
    }

    /// Returns `true` if the phoneme is a diphthong.
    pub const fn is_diphthong(self) -> bool {
        matches!(self, Self::AW | Self::AY | Self::EY | Self::OW | Self::OY)
    }

    /// Returns `true` if the phoneme is a voiced speech sound.
    pub const fn is_voiced(self) -> bool {
        self.is_vowel()
            || matches!(
                self,
                Self::B
                    | Self::D
                    | Self::G
                    | Self::JH
                    | Self::V
                    | Self::DH
                    | Self::Z
                    | Self::ZH
                    | Self::M
                    | Self::N
                    | Self::NG
                    | Self::L
                    | Self::R
                    | Self::W
                    | Self::Y
            )
    }

    /// Returns `true` if this token is a pause marker.
    pub const fn is_pause(self) -> bool {
        matches!(self, Self::Pause(_))
    }
}

/// A single phoneme emitted by [`text_to_phonemes`] with lexical stress (`0`, `1`, `2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhonemeToken {
    pub phoneme: Phoneme,
    /// Lexical stress: `0` = none/unstressed, `1` = primary, `2` = secondary.
    pub stress: u8,
}

impl PhonemeToken {
    pub const fn new(phoneme: Phoneme, stress: u8) -> Self {
        Self { phoneme, stress }
    }

    pub const fn pause(kind: PauseKind) -> Self {
        Self {
            phoneme: Phoneme::Pause(kind),
            stress: STRESS_NONE,
        }
    }
}

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];

const TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

fn push_under_thousand(n: u32, out: &mut String) {
    let hundreds = n / 100;
    let rem = n % 100;
    if hundreds > 0 {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(ONES[hundreds as usize]);
        out.push_str(" hundred");
    }
    if rem > 0 {
        if !out.is_empty() {
            out.push(' ');
        }
        if rem < 20 {
            out.push_str(ONES[rem as usize]);
        } else {
            let t = rem / 10;
            let o = rem % 10;
            out.push_str(TENS[t as usize]);
            if o > 0 {
                out.push(' ');
                out.push_str(ONES[o as usize]);
            }
        }
    }
}

/// Expands an integer in `0..=999_999` into English words.
pub fn expand_integer(n: u32) -> String {
    if n == 0 {
        return String::from("zero");
    }
    if n > 999_999 {
        // Fallback: spell digits individually for integers above 999,999.
        let s = format!("{n}");
        let mut out = String::new();
        for (i, b) in s.bytes().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let d = (b - b'0') as usize;
            out.push_str(ONES[d]);
        }
        return out;
    }
    let mut out = String::new();
    let thousands = n / 1000;
    let rem = n % 1000;
    if thousands > 0 {
        push_under_thousand(thousands, &mut out);
        out.push_str(" thousand");
    }
    if rem > 0 {
        push_under_thousand(rem, &mut out);
    }
    out
}

fn expand_digits_individually(digits: &str) -> String {
    let mut out = String::new();
    for (i, b) in digits.bytes().enumerate() {
        if b.is_ascii_digit() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(ONES[(b - b'0') as usize]);
        }
    }
    out
}

fn parse_u32_with_commas(s: &str) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut val: u32 = 0;
    let mut saw_digit = false;
    for b in s.bytes() {
        if b == b',' {
            continue;
        }
        if !b.is_ascii_digit() {
            return None;
        }
        saw_digit = true;
        val = val.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    saw_digit.then_some(val)
}

fn expand_decimal(num_str: &str) -> Option<String> {
    if let Some((int_part, frac_part)) = num_str.split_once('.') {
        let int_val = parse_u32_with_commas(int_part)?;
        if frac_part.is_empty() || !frac_part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut out = expand_integer(int_val);
        out.push_str(" point ");
        out.push_str(&expand_digits_individually(frac_part));
        Some(out)
    } else {
        parse_u32_with_commas(num_str).map(expand_integer)
    }
}

fn expand_currency(body: &str) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    if let Some((dollars_str, cents_str)) = body.split_once('.') {
        let dollars = parse_u32_with_commas(dollars_str)?;
        if cents_str.is_empty() || !cents_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        // Normalize 1- or 2-digit cents ("$1.5" -> 50 cents, "$1.05" -> 5 cents).
        let cents: u32 = match cents_str.len() {
            1 => ((cents_str.as_bytes()[0] - b'0') as u32) * 10,
            2 => cents_str.parse::<u32>().ok()?,
            _ => cents_str[..2].parse::<u32>().ok()?,
        };
        let mut out = String::new();
        if dollars > 0 || cents == 0 {
            out.push_str(&expand_integer(dollars));
            out.push_str(if dollars == 1 { " dollar" } else { " dollars" });
        }
        if cents > 0 {
            if !out.is_empty() {
                out.push_str(" and ");
            }
            out.push_str(&expand_integer(cents));
            out.push_str(if cents == 1 { " cent" } else { " cents" });
        }
        Some(out)
    } else {
        let dollars = parse_u32_with_commas(body)?;
        let mut out = expand_integer(dollars);
        out.push_str(if dollars == 1 { " dollar" } else { " dollars" });
        Some(out)
    }
}

fn expand_unit_suffix(unit: &str, plural: bool) -> Option<&'static str> {
    match unit {
        "ms" => Some(if plural { "milliseconds" } else { "millisecond" }),
        "Hz" | "hz" => Some("hertz"),
        "kHz" | "khz" => Some("kilohertz"),
        "MHz" | "mhz" => Some("megahertz"),
        "GHz" | "ghz" => Some("gigahertz"),
        "dB" | "db" => Some(if plural { "decibels" } else { "decibel" }),
        "km" => Some(if plural { "kilometers" } else { "kilometer" }),
        "cm" => Some(if plural { "centimeters" } else { "centimeter" }),
        "mm" => Some(if plural { "millimeters" } else { "millimeter" }),
        "kg" => Some(if plural { "kilograms" } else { "kilogram" }),
        "fps" => Some("frames per second"),
        _ => None,
    }
}

fn expand_abbreviation(token: &str) -> Option<&'static str> {
    match token {
        "Dr." | "dr." => Some("doctor"),
        "Mr." | "mr." => Some("mister"),
        "Mrs." | "mrs." => Some("missus"),
        "Ms." | "ms." => Some("miz"),
        "Prof." | "prof." => Some("professor"),
        "St." | "st." => Some("street"),
        "Ave." | "ave." => Some("avenue"),
        "vs." | "Vs." => Some("versus"),
        "etc." => Some("et cetera"),
        "ms" => Some("milliseconds"),
        "Hz" | "hz" => Some("hertz"),
        "kHz" | "khz" => Some("kilohertz"),
        "MHz" | "mhz" => Some("megahertz"),
        "GHz" | "ghz" => Some("gigahertz"),
        "dB" | "db" => Some("decibels"),
        "fps" => Some("frames per second"),
        _ => None,
    }
}

fn is_trailing_punct(c: char) -> bool {
    matches!(c, '.' | ',' | '?' | '!' | ';' | ':')
}

/// Normalizes raw English text into speakable words for TTS.
///
/// Expands:
/// - Integers `0..=999_999` (and decimal values)
/// - Currency amounts (`$42`, `$1.50`, `$0.25`)
/// - Percentages (`50%`, `12.5%`)
/// - Common abbreviations & units (`Dr.`, `St.`, `ms`, `Hz`, `kHz`, `240Hz`, `16ms`)
pub fn normalize_text_for_tts(input: &str) -> String {
    let mut out = String::new();

    for raw in input.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }

        // 1. Check exact abbreviation match first (so "Dr." and "St." keep their period).
        if let Some(expanded) = expand_abbreviation(raw) {
            out.push_str(expanded);
            continue;
        }

        // Also check abbreviation followed by extra punctuation like "Dr.," or "St.?".
        let mut trimmed_end = raw.len();
        while trimmed_end > 0 {
            let last_ch = raw[..trimmed_end].chars().next_back().unwrap();
            if is_trailing_punct(last_ch) {
                trimmed_end -= last_ch.len_utf8();
            } else {
                break;
            }
        }
        let core = &raw[..trimmed_end];
        let trail = &raw[trimmed_end..];

        // Check if `core` + '.' is an abbreviation (e.g. "Dr.," where trail starts with '.').
        if trail.starts_with('.') {
            let with_dot = &raw[..trimmed_end + 1];
            if let Some(expanded) = expand_abbreviation(with_dot) {
                out.push_str(expanded);
                out.push_str(&trail[1..]);
                continue;
            }
        }

        // 2. Standalone abbreviation without trailing period (e.g. "Hz," or "ms.").
        if let Some(expanded) = expand_abbreviation(core) {
            out.push_str(expanded);
            out.push_str(trail);
            continue;
        }

        // 3. Currency: "$..."
        if let Some(rest) = core.strip_prefix('$') {
            if let Some(expanded) = expand_currency(rest) {
                out.push_str(&expanded);
                out.push_str(trail);
                continue;
            }
        }

        // 4. Percentage: "...%"
        if let Some(rest) = core.strip_suffix('%') {
            if let Some(expanded) = expand_decimal(rest) {
                out.push_str(&expanded);
                out.push_str(" percent");
                out.push_str(trail);
                continue;
            }
        }

        // 5. Number + unit attached (e.g. "440Hz", "16ms", "24kHz").
        if let Some(split_idx) = core.bytes().position(|b| b.is_ascii_alphabetic()) {
            if split_idx > 0 {
                let num_part = &core[..split_idx];
                let unit_part = &core[split_idx..];
                if let Some(expanded_num) = expand_decimal(num_part) {
                    let is_singular = num_part == "1";
                    if let Some(expanded_unit) = expand_unit_suffix(unit_part, !is_singular) {
                        out.push_str(&expanded_num);
                        out.push(' ');
                        out.push_str(expanded_unit);
                        out.push_str(trail);
                        continue;
                    }
                }
            }
        }

        // 6. Plain integer or decimal number.
        if let Some(expanded) = expand_decimal(core) {
            out.push_str(&expanded);
            out.push_str(trail);
            continue;
        }

        // 7. Default: keep token verbatim.
        out.push_str(raw);
    }

    out
}

/// Compact built-in English pronunciation lexicon for high-frequency words,
/// numbers, units, and SexOS UI / screen-reader vocabulary.
const fn p(ph: Phoneme) -> PhonemeToken {
    PhonemeToken::new(ph, STRESS_NONE)
}
const fn p1(ph: Phoneme) -> PhonemeToken {
    PhonemeToken::new(ph, STRESS_PRIMARY)
}
const fn p2(ph: Phoneme) -> PhonemeToken {
    PhonemeToken::new(ph, STRESS_SECONDARY)
}

const LEXICON: &[(&str, &[PhonemeToken])] = {
    use Phoneme::*;
    &[
        // Articles, pronouns, conjunctions, prepositions
        ("a", &[p(AH)]),
        ("an", &[p(AE), p(N)]),
        ("the", &[p(DH), p(AH)]),
        ("and", &[p(AE), p(N), p(D)]),
        ("or", &[p1(AO), p(R)]),
        ("but", &[p(B), p1(AH), p(T)]),
        ("of", &[p(AH), p(V)]),
        ("to", &[p(T), p(UW)]),
        ("in", &[p(IH), p(N)]),
        ("on", &[p1(AA), p(N)]),
        ("at", &[p(AE), p(T)]),
        ("for", &[p(F), p(AO), p(R)]),
        ("with", &[p(W), p(IH), p(DH)]),
        ("from", &[p(F), p(R), p(AH), p(M)]),
        ("by", &[p(B), p1(AY)]),
        ("is", &[p(IH), p(Z)]),
        ("are", &[p1(AA), p(R)]),
        ("was", &[p(W), p(AH), p(Z)]),
        ("were", &[p(W), p1(ER)]),
        ("be", &[p(B), p1(IY)]),
        ("have", &[p(HH), p1(AE), p(V)]),
        ("has", &[p(HH), p1(AE), p(Z)]),
        ("do", &[p(D), p1(UW)]),
        ("does", &[p(D), p1(AH), p(Z)]),
        ("not", &[p(N), p1(AA), p(T)]),
        ("no", &[p(N), p1(OW)]),
        ("yes", &[p(Y), p1(EH), p(S)]),
        ("i", &[p1(AY)]),
        ("you", &[p(Y), p1(UW)]),
        ("your", &[p(Y), p1(AO), p(R)]),
        ("we", &[p(W), p1(IY)]),
        ("they", &[p(DH), p1(EY)]),
        ("it", &[p(IH), p(T)]),
        ("this", &[p(DH), p1(IH), p(S)]),
        ("that", &[p(DH), p1(AE), p(T)]),
        ("what", &[p(W), p1(AH), p(T)]),
        ("where", &[p(W), p1(EH), p(R)]),
        ("when", &[p(W), p1(EH), p(N)]),
        ("who", &[p(HH), p1(UW)]),
        ("why", &[p(W), p1(AY)]),
        ("how", &[p(HH), p1(AW)]),
        ("can", &[p(K), p1(AE), p(N)]),
        ("will", &[p(W), p1(IH), p(L)]),
        ("all", &[p1(AO), p(L)]),
        ("new", &[p(N), p1(UW)]),
        ("now", &[p(N), p1(AW)]),
        ("out", &[p1(AW), p(T)]),
        ("up", &[p1(AH), p(P)]),
        ("down", &[p(D), p1(AW), p(N)]),
        // Numbers
        ("zero", &[p(Z), p1(IH), p(R), p(OW)]),
        ("one", &[p(W), p1(AH), p(N)]),
        ("two", &[p(T), p1(UW)]),
        ("three", &[p(TH), p(R), p1(IY)]),
        ("four", &[p(F), p1(AO), p(R)]),
        ("five", &[p(F), p1(AY), p(V)]),
        ("six", &[p(S), p1(IH), p(K), p(S)]),
        ("seven", &[p(S), p1(EH), p(V), p(AH), p(N)]),
        ("eight", &[p1(EY), p(T)]),
        ("nine", &[p(N), p1(AY), p(N)]),
        ("ten", &[p(T), p1(EH), p(N)]),
        ("eleven", &[p(IH), p(L), p1(EH), p(V), p(AH), p(N)]),
        ("twelve", &[p(T), p(W), p1(EH), p(L), p(V)]),
        ("thirteen", &[p(TH), p1(ER), p(T), p2(IY), p(N)]),
        ("fourteen", &[p(F), p1(AO), p(R), p(T), p2(IY), p(N)]),
        ("fifteen", &[p(F), p1(IH), p(F), p(T), p2(IY), p(N)]),
        ("sixteen", &[p(S), p1(IH), p(K), p(S), p(T), p2(IY), p(N)]),
        (
            "seventeen",
            &[p(S), p1(EH), p(V), p(AH), p(N), p(T), p2(IY), p(N)],
        ),
        ("eighteen", &[p1(EY), p(T), p2(IY), p(N)]),
        ("nineteen", &[p(N), p1(AY), p(N), p(T), p2(IY), p(N)]),
        ("twenty", &[p(T), p(W), p1(EH), p(N), p(T), p(IY)]),
        ("thirty", &[p(TH), p1(ER), p(T), p(IY)]),
        ("forty", &[p(F), p1(AO), p(R), p(T), p(IY)]),
        ("fifty", &[p(F), p1(IH), p(F), p(T), p(IY)]),
        ("sixty", &[p(S), p1(IH), p(K), p(S), p(T), p(IY)]),
        ("seventy", &[p(S), p1(EH), p(V), p(AH), p(N), p(T), p(IY)]),
        ("eighty", &[p1(EY), p(T), p(IY)]),
        ("ninety", &[p(N), p1(AY), p(N), p(T), p(IY)]),
        ("hundred", &[p(HH), p1(AH), p(N), p(D), p(R), p(AH), p(D)]),
        ("thousand", &[p(TH), p1(AW), p(Z), p(AH), p(N), p(D)]),
        ("point", &[p(P), p1(OY), p(N), p(T)]),
        // Currency, percent, abbreviations, units
        ("dollar", &[p(D), p1(AA), p(L), p(ER)]),
        ("dollars", &[p(D), p1(AA), p(L), p(ER), p(Z)]),
        ("cent", &[p(S), p1(EH), p(N), p(T)]),
        ("cents", &[p(S), p1(EH), p(N), p(T), p(S)]),
        ("percent", &[p(P), p(ER), p(S), p1(EH), p(N), p(T)]),
        ("doctor", &[p(D), p1(AA), p(K), p(T), p(ER)]),
        ("mister", &[p(M), p1(IH), p(S), p(T), p(ER)]),
        ("street", &[p(S), p(T), p(R), p1(IY), p(T)]),
        ("avenue", &[p1(AE), p(V), p(AH), p(N), p(UW)]),
        ("hertz", &[p(HH), p1(ER), p(T), p(S)]),
        (
            "kilohertz",
            &[p(K), p1(IH), p(L), p(AH), p(HH), p2(ER), p(T), p(S)],
        ),
        (
            "millisecond",
            &[
                p(M),
                p1(IH),
                p(L),
                p(AH),
                p(S),
                p2(EH),
                p(K),
                p(AH),
                p(N),
                p(D),
            ],
        ),
        (
            "milliseconds",
            &[
                p(M),
                p1(IH),
                p(L),
                p(AH),
                p(S),
                p2(EH),
                p(K),
                p(AH),
                p(N),
                p(D),
                p(Z),
            ],
        ),
        ("decibel", &[p(D), p1(EH), p(S), p(AH), p(B), p(EH), p(L)]),
        (
            "decibels",
            &[p(D), p1(EH), p(S), p(AH), p(B), p(EH), p(L), p(Z)],
        ),
        // Common speech & SexOS / Splicy words
        ("hello", &[p(HH), p(AH), p(L), p1(OW)]),
        ("world", &[p(W), p1(ER), p(L), p(D)]),
        ("welcome", &[p(W), p1(EH), p(L), p(K), p(AH), p(M)]),
        ("good", &[p(G), p1(UH), p(D)]),
        ("morning", &[p(M), p1(AO), p(R), p(N), p(IH), p(NG)]),
        ("please", &[p(P), p(L), p1(IY), p(Z)]),
        ("thank", &[p(TH), p1(AE), p(NG), p(K)]),
        ("ready", &[p(R), p1(EH), p(D), p(IY)]),
        ("voice", &[p(V), p1(OY), p(S)]),
        ("audio", &[p1(AO), p(D), p(IY), p(OW)]),
        ("speech", &[p(S), p(P), p1(IY), p(CH)]),
        ("sound", &[p(S), p1(AW), p(N), p(D)]),
        ("screen", &[p(S), p(K), p(R), p1(IY), p(N)]),
        ("reader", &[p(R), p1(IY), p(D), p(ER)]),
        ("system", &[p(S), p1(IH), p(S), p(T), p(AH), p(M)]),
        ("button", &[p(B), p1(AH), p(T), p(AH), p(N)]),
        ("window", &[p(W), p1(IH), p(N), p(D), p(OW)]),
        ("open", &[p1(OW), p(P), p(AH), p(N)]),
        ("close", &[p(K), p(L), p1(OW), p(Z)]),
        ("play", &[p(P), p(L), p1(EY)]),
        ("pause", &[p(P), p1(AO), p(Z)]),
        ("stop", &[p(S), p(T), p1(AA), p(P)]),
        ("file", &[p(F), p1(AY), p(L)]),
        ("save", &[p(S), p1(EY), p(V)]),
        ("time", &[p(T), p1(AY), p(M)]),
        ("test", &[p(T), p1(EH), p(S), p(T)]),
        ("sexos", &[p(S), p1(EH), p(K), p(S), p2(OW), p(EH), p(S)]),
        ("splicy", &[p(S), p(P), p(L), p1(AY), p(S), p(IY)]),
    ]
};

fn lookup_lexicon(word: &str) -> Option<&'static [PhonemeToken]> {
    for &(entry, phonemes) in LEXICON {
        if entry == word {
            return Some(phonemes);
        }
    }
    None
}

fn is_ascii_vowel(b: u8) -> bool {
    matches!(b, b'a' | b'e' | b'i' | b'o' | b'u')
}

/// Rule-based English letter-to-sound fallback for out-of-vocabulary words.
fn g2p_rules(word: &str, out: &mut Vec<PhonemeToken>) {
    use Phoneme::*;
    let bytes = word.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return;
    }

    let start_len = out.len();
    // Detect silent final 'e' (e.g., "make", "note", "line") when preceded by C + V.
    let has_silent_e = len >= 3
        && bytes[len - 1] == b'e'
        && !is_ascii_vowel(bytes[len - 2])
        && bytes[..len - 2].iter().any(|&b| is_ascii_vowel(b));
    let effective_len = if has_silent_e { len - 1 } else { len };

    let mut i = 0;
    while i < effective_len {
        let rem = &bytes[i..effective_len];

        // 4-letter suffixes
        if rem.starts_with(b"tion") {
            out.push(PhonemeToken::new(SH, STRESS_NONE));
            out.push(PhonemeToken::new(AH, STRESS_NONE));
            out.push(PhonemeToken::new(N, STRESS_NONE));
            i += 4;
            continue;
        }
        if rem.starts_with(b"sion") {
            out.push(PhonemeToken::new(ZH, STRESS_NONE));
            out.push(PhonemeToken::new(AH, STRESS_NONE));
            out.push(PhonemeToken::new(N, STRESS_NONE));
            i += 4;
            continue;
        }

        // 3-letter sequences
        if rem.starts_with(b"igh") {
            out.push(PhonemeToken::new(AY, STRESS_NONE));
            i += 3;
            continue;
        }
        if rem.starts_with(b"tch") {
            out.push(PhonemeToken::new(CH, STRESS_NONE));
            i += 3;
            continue;
        }
        if rem.starts_with(b"ing") && i + 3 == effective_len {
            out.push(PhonemeToken::new(IH, STRESS_NONE));
            out.push(PhonemeToken::new(NG, STRESS_NONE));
            i += 3;
            continue;
        }

        // 2-letter digraphs
        if rem.len() >= 2 {
            let pair = (rem[0], rem[1]);
            let matched = match pair {
                (b'c', b'h') => Some(&[CH][..]),
                (b's', b'h') => Some(&[SH][..]),
                (b't', b'h') => Some(&[TH][..]),
                (b'p', b'h') => Some(&[F][..]),
                (b'w', b'h') => Some(&[W][..]),
                (b'n', b'g') => Some(&[NG][..]),
                (b'c', b'k') => Some(&[K][..]),
                (b'q', b'u') => Some(&[K, W][..]),
                (b'e', b'e') | (b'e', b'a') => Some(&[IY][..]),
                (b'o', b'o') => Some(&[UW][..]),
                (b'o', b'u') | (b'o', b'w') => Some(&[AW][..]),
                (b'o', b'i') | (b'o', b'y') => Some(&[OY][..]),
                (b'a', b'i') | (b'a', b'y') => Some(&[EY][..]),
                (b'a', b'u') | (b'a', b'w') => Some(&[AO][..]),
                (b'o', b'a') => Some(&[OW][..]),
                (b'a', b'r') => Some(&[AA, R][..]),
                (b'e', b'r') | (b'i', b'r') | (b'u', b'r') => Some(&[ER][..]),
                (b'o', b'r') => Some(&[AO, R][..]),
                _ => None,
            };
            if let Some(phs) = matched {
                for &ph in phs {
                    out.push(PhonemeToken::new(ph, STRESS_NONE));
                }
                i += 2;
                continue;
            }
            // Deduplicate identical double consonants (e.g., "tt", "ll", "ss").
            if rem[0] == rem[1] && !is_ascii_vowel(rem[0]) {
                i += 1;
                continue;
            }
        }

        // Single-letter rules (with silent-e vowel lengthening on the vowel just before final C).
        let is_lengthened = has_silent_e && i + 2 == effective_len;
        let next = if i + 1 < len { Some(bytes[i + 1]) } else { None };

        match bytes[i] {
            b'a' => out.push(PhonemeToken::new(if is_lengthened { EY } else { AE }, 0)),
            b'e' => out.push(PhonemeToken::new(if is_lengthened { IY } else { EH }, 0)),
            b'i' => out.push(PhonemeToken::new(if is_lengthened { AY } else { IH }, 0)),
            b'o' => out.push(PhonemeToken::new(if is_lengthened { OW } else { AA }, 0)),
            b'u' => out.push(PhonemeToken::new(if is_lengthened { UW } else { AH }, 0)),
            b'y' => {
                if i == 0 {
                    out.push(PhonemeToken::new(Y, 0));
                } else if i + 1 == effective_len {
                    out.push(PhonemeToken::new(IY, 0));
                } else {
                    out.push(PhonemeToken::new(IH, 0));
                }
            }
            b'b' => out.push(PhonemeToken::new(B, 0)),
            b'c' => {
                let soft = matches!(next, Some(b'e' | b'i' | b'y'));
                out.push(PhonemeToken::new(if soft { S } else { K }, 0));
            }
            b'd' => out.push(PhonemeToken::new(D, 0)),
            b'f' => out.push(PhonemeToken::new(F, 0)),
            b'g' => {
                let soft = matches!(next, Some(b'e' | b'i' | b'y'));
                out.push(PhonemeToken::new(if soft { JH } else { G }, 0));
            }
            b'h' => out.push(PhonemeToken::new(HH, 0)),
            b'j' => out.push(PhonemeToken::new(JH, 0)),
            b'k' => out.push(PhonemeToken::new(K, 0)),
            b'l' => out.push(PhonemeToken::new(L, 0)),
            b'm' => out.push(PhonemeToken::new(M, 0)),
            b'n' => out.push(PhonemeToken::new(N, 0)),
            b'p' => out.push(PhonemeToken::new(P, 0)),
            b'q' => out.push(PhonemeToken::new(K, 0)),
            b'r' => out.push(PhonemeToken::new(R, 0)),
            b's' => out.push(PhonemeToken::new(S, 0)),
            b't' => out.push(PhonemeToken::new(T, 0)),
            b'v' => out.push(PhonemeToken::new(V, 0)),
            b'w' => out.push(PhonemeToken::new(W, 0)),
            b'x' => {
                out.push(PhonemeToken::new(K, 0));
                out.push(PhonemeToken::new(S, 0));
            }
            b'z' => out.push(PhonemeToken::new(Z, 0)),
            _ => {}
        }
        i += 1;
    }

    // Assign lexical stress: primary stress (1) on the first vowel,
    // secondary stress (2) on the third vowel of 3+ syllable words.
    let mut vowel_count = 0usize;
    for tok in &mut out[start_len..] {
        if tok.phoneme.is_vowel() {
            vowel_count += 1;
            tok.stress = match vowel_count {
                1 => STRESS_PRIMARY,
                3 => STRESS_SECONDARY,
                _ => STRESS_NONE,
            };
        }
    }
}

/// Converts English text into a sequence of ARPAbet [`PhonemeToken`]s with
/// lexical stress (`0`/`1`/`2`) and punctuation pause markers.
pub fn text_to_phonemes(text: &str) -> Vec<PhonemeToken> {
    let normalized = normalize_text_for_tts(text);
    let mut out = Vec::new();
    let mut word_buf = String::new();

    let flush_word = |buf: &mut String, dst: &mut Vec<PhonemeToken>| {
        if buf.is_empty() {
            return;
        }
        if let Some(entry) = lookup_lexicon(buf.as_str()) {
            dst.extend_from_slice(entry);
        } else {
            g2p_rules(buf.as_str(), dst);
        }
        buf.clear();
    };

    for ch in normalized.chars() {
        if ch.is_ascii_alphabetic() {
            word_buf.push(ch.to_ascii_lowercase());
        } else if ch == '\'' {
            // Keep apostrophes out of word_buf without splitting contractions prematurely
            // unless empty; simple contraction handling (e.g., "don't" -> "dont").
        } else {
            flush_word(&mut word_buf, &mut out);
            let pause = match ch {
                ',' | ';' | ':' => Some(PauseKind::Short),
                '.' => Some(PauseKind::Period),
                '?' => Some(PauseKind::Question),
                '!' => Some(PauseKind::Exclamation),
                _ => None,
            };
            if let Some(kind) = pause {
                // Avoid duplicate consecutive identical pauses.
                if out.last().map(|t| t.phoneme) != Some(Phoneme::Pause(kind)) {
                    out.push(PhonemeToken::pause(kind));
                }
            }
        }
    }
    flush_word(&mut word_buf, &mut out);

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_integers_zero_to_999_999() {
        assert_eq!(expand_integer(0), "zero");
        assert_eq!(expand_integer(19), "nineteen");
        assert_eq!(expand_integer(42), "forty two");
        assert_eq!(expand_integer(105), "one hundred five");
        assert_eq!(expand_integer(1_234), "one thousand two hundred thirty four");
        assert_eq!(
            expand_integer(999_999),
            "nine hundred ninety nine thousand nine hundred ninety nine"
        );
        assert_eq!(
            normalize_text_for_tts("Count 0 to 1,234."),
            "Count zero to one thousand two hundred thirty four."
        );
    }

    #[test]
    fn normalizes_currency_percent_and_abbreviations() {
        assert_eq!(
            normalize_text_for_tts("Dr. Smith lives on St. John, paying $42.50."),
            "doctor Smith lives on street John, paying forty two dollars and fifty cents."
        );
        assert_eq!(
            normalize_text_for_tts("$1 is 100% of $1.00!"),
            "one dollar is one hundred percent of one dollar!"
        );
        assert_eq!(
            normalize_text_for_tts("Latency is 16ms at 440Hz and 24 kHz."),
            "Latency is sixteen milliseconds at four hundred forty hertz and twenty four kilohertz."
        );
        assert_eq!(
            normalize_text_for_tts("Rate 12.5% in 1ms."),
            "Rate twelve point five percent in one millisecond."
        );
    }

    #[test]
    fn g2p_emits_lexicon_rules_stress_and_pauses() {
        let tokens = text_to_phonemes("Hello, Dr. Watson?");
        // "hello" -> HH AH L OW1
        assert_eq!(tokens[0], PhonemeToken::new(Phoneme::HH, 0));
        assert_eq!(tokens[1], PhonemeToken::new(Phoneme::AH, 0));
        assert_eq!(tokens[2], PhonemeToken::new(Phoneme::L, 0));
        assert_eq!(tokens[3], PhonemeToken::new(Phoneme::OW, 1));
        // ',' -> Short pause
        assert_eq!(tokens[4], PhonemeToken::pause(PauseKind::Short));
        // Ends with Question pause
        assert_eq!(tokens.last(), Some(&PhonemeToken::pause(PauseKind::Question)));

        // Out-of-vocabulary word ("brightening" -> rules: B R AY1 T EH0 N IH0 NG)
        let oov = text_to_phonemes("make ship!");
        assert!(oov.iter().any(|t| t.phoneme == Phoneme::EY && t.stress == 1));
        assert!(oov.iter().any(|t| t.phoneme == Phoneme::SH));
        assert_eq!(oov.last(), Some(&PhonemeToken::pause(PauseKind::Exclamation)));
    }
}
