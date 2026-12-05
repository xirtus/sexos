// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Serbo-Croatian Latin (Gajica) to Cyrillic (Vukovica), letter for letter: the two
//! alphabets map one to one, so the Cyrillic catalogue is the Latin one respelled and
//! never drifts from it.
//!
//! A word stays Latin when it is not Serbo-Croatian: it has a letter outside Gajica
//! (q, w, x, y), it is an abbreviation in capitals (USB, SSD) or it has a capital
//! inside it (SexOS, iPhone). Names belong in terms (`-brand`), which are never
//! respelled anyway.
use alloc::string::String;
use alloc::vec::Vec;

fn single(c: char) -> Option<char> {
    Some(match c {
        'a' => 'а', 'b' => 'б', 'c' => 'ц', 'č' => 'ч', 'ć' => 'ћ', 'd' => 'д', 'đ' => 'ђ',
        'e' => 'е', 'f' => 'ф', 'g' => 'г', 'h' => 'х', 'i' => 'и', 'j' => 'ј', 'k' => 'к',
        'l' => 'л', 'm' => 'м', 'n' => 'н', 'o' => 'о', 'p' => 'п', 'r' => 'р', 's' => 'с',
        'š' => 'ш', 't' => 'т', 'u' => 'у', 'v' => 'в', 'z' => 'з', 'ž' => 'ж',
        'A' => 'А', 'B' => 'Б', 'C' => 'Ц', 'Č' => 'Ч', 'Ć' => 'Ћ', 'D' => 'Д', 'Đ' => 'Ђ',
        'E' => 'Е', 'F' => 'Ф', 'G' => 'Г', 'H' => 'Х', 'I' => 'И', 'J' => 'Ј', 'K' => 'К',
        'L' => 'Л', 'M' => 'М', 'N' => 'Н', 'O' => 'О', 'P' => 'П', 'R' => 'Р', 'S' => 'С',
        'Š' => 'Ш', 'T' => 'Т', 'U' => 'У', 'V' => 'В', 'Z' => 'З', 'Ž' => 'Ж',
        _ => return None,
    })
}

fn respell(word: &[char], out: &mut String) {
    let mut i = 0;
    while i < word.len() {
        let (a, b) = (word[i], word.get(i + 1).copied());
        let pair = match (a, b) {
            ('l', Some('j')) => Some('љ'), ('n', Some('j')) => Some('њ'), ('d', Some('ž')) => Some('џ'),
            ('L', Some('j' | 'J')) => Some('Љ'), ('N', Some('j' | 'J')) => Some('Њ'), ('D', Some('ž' | 'Ž')) => Some('Џ'),
            _ => None,
        };
        if let Some(p) = pair { out.push(p); i += 2; continue; }
        out.push(single(a).unwrap_or(a));
        i += 1;
    }
}

fn stays_latin(word: &[char]) -> bool {
    let letters: Vec<char> = word.iter().copied().filter(|c| c.is_alphabetic()).collect();
    if letters.iter().any(|c| single(*c).is_none()) { return true; }
    let caps = letters.iter().filter(|c| c.is_uppercase()).count();
    if letters.len() >= 2 && caps == letters.len() && !matches!(letters.as_slice(), ['L' | 'N', 'J'] | ['D', 'Ž']) { return true; }
    // A capital after the first letter, other than the second half of Lj, Nj, Dž.
    letters.iter().enumerate().skip(1).any(|(k, c)| c.is_uppercase() && !(k == 1 && caps == letters.len()))
}

/// `text` respelled in Cyrillic, word by word.
pub fn latin_to_cyrillic(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let mut word: Vec<char> = Vec::new();
    let flush = |word: &mut Vec<char>, out: &mut String| {
        if word.is_empty() { return; }
        if stays_latin(word) { out.extend(word.iter()); } else { respell(word, out); }
        word.clear();
    };
    let chars: Vec<char> = text.chars().collect();
    for (k, &c) in chars.iter().enumerate() {
        // A hyphen between letters joins one word (Wi-Fi stays Latin as a whole).
        let joins = c == '-' && k > 0 && chars[k - 1].is_alphabetic() && chars.get(k + 1).map_or(false, |n| n.is_alphabetic());
        if c.is_alphabetic() || joins { word.push(c); } else { flush(&mut word, &mut out); out.push(c); }
    }
    flush(&mut word, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::latin_to_cyrillic as t;
    #[test]
    fn letters_digraphs_and_foreign_words() {
        assert_eq!(t("Jezik sustava"), "Језик сустава");
        assert_eq!(t("Ljubav, njega, džep, đak, ćup"), "Љубав, њега, џеп, ђак, ћуп");
        assert_eq!(t("Ljiljan LJUBAV"), "Љиљан LJUBAV");
        assert_eq!(t("Spoji Wi-Fi i USB na SexOS"), "Споји Wi-Fi и USB на SexOS");
        assert_eq!(t("Lj"), "Љ");
        assert_eq!(t("e-pošta"), "е-пошта");
    }
}
