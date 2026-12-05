// SPDX-License-Identifier: GPL-3.0-only
//! Vietnamese by Telex, the way most Vietnamese type: the word builds in the pre-edit
//! from plain letters. `aa` `ee` `oo` give â ê ô, `w` gives ă ơ ư (and ươ after `uo`,
//! ư on its own), `dd` gives đ; the tone keys `s` `f` `r` `x` `j` put sắc, huyền, hỏi,
//! ngã or nặng on the right vowel wherever they are typed, `z` takes the tone off, and
//! a tone key pressed twice types the letter instead. Tones sit where the traditional
//! spelling puts them (hòa, thủy, toán, người). Space, Enter, digits and punctuation
//! commit the word and then do what they always do; Backspace takes back the last key.
//! The keys typed are kept and the word is worked out again from them on every key,
//! so Backspace is exact. No allocation; Shell owns one [`Telex`].

pub use crate::hangul::Outcome;

/// Keys a word may hold.
const KEYS_MAX: usize = 24;
/// Characters a word may hold.
const WORD_MAX: usize = 24;

/// Base vowels and their five toned forms (sắc, huyền, hỏi, ngã, nặng).
const TONED: &[(char, [char; 5])] = &[
    ('a', ['á', 'à', 'ả', 'ã', 'ạ']), ('ă', ['ắ', 'ằ', 'ẳ', 'ẵ', 'ặ']), ('â', ['ấ', 'ầ', 'ẩ', 'ẫ', 'ậ']),
    ('e', ['é', 'è', 'ẻ', 'ẽ', 'ẹ']), ('ê', ['ế', 'ề', 'ể', 'ễ', 'ệ']), ('i', ['í', 'ì', 'ỉ', 'ĩ', 'ị']),
    ('o', ['ó', 'ò', 'ỏ', 'õ', 'ọ']), ('ô', ['ố', 'ồ', 'ổ', 'ỗ', 'ộ']), ('ơ', ['ớ', 'ờ', 'ở', 'ỡ', 'ợ']),
    ('u', ['ú', 'ù', 'ủ', 'ũ', 'ụ']), ('ư', ['ứ', 'ừ', 'ử', 'ữ', 'ự']), ('y', ['ý', 'ỳ', 'ỷ', 'ỹ', 'ỵ']),
    ('A', ['Á', 'À', 'Ả', 'Ã', 'Ạ']), ('Ă', ['Ắ', 'Ằ', 'Ẳ', 'Ẵ', 'Ặ']), ('Â', ['Ấ', 'Ầ', 'Ẩ', 'Ẫ', 'Ậ']),
    ('E', ['É', 'È', 'Ẻ', 'Ẽ', 'Ẹ']), ('Ê', ['Ế', 'Ề', 'Ể', 'Ễ', 'Ệ']), ('I', ['Í', 'Ì', 'Ỉ', 'Ĩ', 'Ị']),
    ('O', ['Ó', 'Ò', 'Ỏ', 'Õ', 'Ọ']), ('Ô', ['Ố', 'Ồ', 'Ổ', 'Ỗ', 'Ộ']), ('Ơ', ['Ớ', 'Ờ', 'Ở', 'Ỡ', 'Ợ']),
    ('U', ['Ú', 'Ù', 'Ủ', 'Ũ', 'Ụ']), ('Ư', ['Ứ', 'Ừ', 'Ử', 'Ữ', 'Ự']), ('Y', ['Ý', 'Ỳ', 'Ỷ', 'Ỹ', 'Ỵ']),
];

fn is_vowel(c: char) -> bool { TONED.iter().any(|t| t.0 == c) }
fn lower(c: char) -> char { if c.is_ascii() { c.to_ascii_lowercase() } else { match c { 'Ă' => 'ă', 'Â' => 'â', 'Ê' => 'ê', 'Ô' => 'ô', 'Ơ' => 'ơ', 'Ư' => 'ư', 'Đ' => 'đ', c => c } } }
fn upper_if(c: char, up: bool) -> char {
    if !up { return c; }
    match c { 'ă' => 'Ă', 'â' => 'Â', 'ê' => 'Ê', 'ô' => 'Ô', 'ơ' => 'Ơ', 'ư' => 'Ư', 'đ' => 'Đ', c => c.to_ascii_uppercase() }
}
fn modified(c: char) -> bool { matches!(lower(c), 'ă' | 'â' | 'ê' | 'ô' | 'ơ' | 'ư') }

fn tone_of(key: u8) -> Option<u8> {
    match key.to_ascii_lowercase() { b's' => Some(1), b'f' => Some(2), b'r' => Some(3), b'x' => Some(4), b'j' => Some(5), _ => None }
}

/// A word worked out from its keys: plain characters and the tone (0 none, 1-5).
struct Word { chars: [char; WORD_MAX], len: usize, tone: u8 }

impl Word {
    fn push(&mut self, c: char) { if self.len < WORD_MAX { self.chars[self.len] = c; self.len += 1; } }
    fn has_vowel(&self) -> bool { self.chars[..self.len].iter().any(|&c| is_vowel(c)) }
    fn last_plain(&self, base: char) -> Option<usize> { (0..self.len).rev().find(|&i| lower(self.chars[i]) == base) }

    /// Which vowel takes the tone (traditional placement).
    fn tone_at(&self) -> Option<usize> {
        let c = &self.chars[..self.len];
        // The vowels, skipping the u of qu and the i of gi before another vowel.
        let mut first = None;
        let mut last = 0;
        for i in 0..c.len() {
            if !is_vowel(c[i]) { if first.is_some() { break; } continue; }
            let glide = i > 0 && i + 1 < c.len() && is_vowel(c[i + 1])
                && ((lower(c[i]) == 'u' && lower(c[i - 1]) == 'q') || (lower(c[i]) == 'i' && lower(c[i - 1]) == 'g'));
            if glide && first.is_none() { continue; }
            if first.is_none() { first = Some(i); }
            last = i;
        }
        let first = first?;
        // ươ: on ơ. Otherwise the vowel with a mark, the last one if two have marks.
        if let Some(i) = (first..=last).rev().find(|&i| modified(c[i])) { return Some(i); }
        let n = last - first + 1;
        let closed = last + 1 < c.len();
        Some(match n { 1 => first, _ if closed => last, 2 => first, _ => first + 1 })
    }

    fn write(&self, out: &mut [u8]) -> usize {
        let at = if self.tone > 0 { self.tone_at() } else { None };
        let mut n = 0;
        for (i, &c) in self.chars[..self.len].iter().enumerate() {
            let c = match at {
                Some(t) if t == i => TONED.iter().find(|v| v.0 == c).map_or(c, |v| v.1[self.tone as usize - 1]),
                _ => c,
            };
            let mut b = [0u8; 4];
            let s = c.encode_utf8(&mut b).as_bytes();
            if n + s.len() > out.len() { break; }
            out[n..n + s.len()].copy_from_slice(s);
            n += s.len();
        }
        n
    }
}

pub struct Telex {
    keys: [u8; KEYS_MAX],
    len: usize,
    text: [u8; WORD_MAX * 4],
    text_len: usize,
    commit: [u8; WORD_MAX * 4],
    commit_len: usize,
}

impl Default for Telex {
    fn default() -> Self { Self::new() }
}

impl Telex {
    pub const fn new() -> Self { Self { keys: [0; KEYS_MAX], len: 0, text: [0; WORD_MAX * 4], text_len: 0, commit: [0; WORD_MAX * 4], commit_len: 0 } }
    pub fn active(&self) -> bool { self.len != 0 }
    pub fn preedit(&self) -> &str { core::str::from_utf8(&self.text[..self.text_len]).unwrap_or("") }
    pub fn committed(&self) -> &str { core::str::from_utf8(&self.commit[..self.commit_len]).unwrap_or("") }

    /// The word the keys typed so far spell.
    fn word(&self) -> Word {
        let mut w = Word { chars: ['\0'; WORD_MAX], len: 0, tone: 0 };
        for &k in &self.keys[..self.len] {
            let up = k.is_ascii_uppercase();
            let lk = k.to_ascii_lowercase();
            if let Some(t) = tone_of(k).filter(|_| w.has_vowel()) {
                if w.tone == t { w.tone = 0; w.push(k as char); } else { w.tone = t; }
                continue;
            }
            match lk {
                b'z' if w.tone != 0 => { w.tone = 0; continue; }
                b'a' | b'e' | b'o' => {
                    if let Some(i) = w.last_plain(lk as char) {
                        let hat = match lk { b'a' => 'â', b'e' => 'ê', _ => 'ô' };
                        w.chars[i] = upper_if(hat, w.chars[i].is_ascii_uppercase());
                        continue;
                    }
                }
                b'w' => {
                    let c = &w.chars[..w.len];
                    let uo = (1..c.len()).rev().find(|&i| lower(c[i - 1]) == 'u' && lower(c[i]) == 'o');
                    if let Some(i) = uo {
                        w.chars[i - 1] = upper_if('ư', w.chars[i - 1].is_ascii_uppercase());
                        w.chars[i] = upper_if('ơ', w.chars[i].is_ascii_uppercase());
                        continue;
                    }
                    if let Some(i) = (0..w.len).rev().find(|&i| matches!(w.chars[i], 'a' | 'o' | 'u' | 'A' | 'O' | 'U')) {
                        let to = match lower(w.chars[i]) { 'a' => 'ă', 'o' => 'ơ', _ => 'ư' };
                        w.chars[i] = upper_if(to, w.chars[i].is_ascii_uppercase());
                        continue;
                    }
                    w.push(upper_if('ư', up));
                    continue;
                }
                b'd' if w.len == 1 && lower(w.chars[0]) == 'd' => {
                    w.chars[0] = upper_if('đ', w.chars[0].is_ascii_uppercase());
                    continue;
                }
                _ => {}
            }
            w.push(k as char);
        }
        w
    }
    fn refresh(&mut self) { let w = self.word(); self.text_len = w.write(&mut self.text); }

    /// A letter key (`a`-`z` or `A`-`Z`).
    pub fn letter(&mut self, letter: u8) -> Outcome {
        self.commit_len = 0;
        if !letter.is_ascii_alphabetic() { return self.other(); }
        if self.len == KEYS_MAX {
            // A very long run: commit it and start over.
            self.other();
            let committed = self.commit_len;
            self.keys[0] = letter; self.len = 1; self.refresh();
            self.commit_len = committed;
            return Outcome::Commit;
        }
        self.keys[self.len] = letter;
        self.len += 1;
        self.refresh();
        Outcome::Changed
    }
    pub fn backspace(&mut self) -> Outcome {
        self.commit_len = 0;
        if self.len == 0 { return Outcome::Pass; }
        self.len -= 1;
        self.refresh();
        Outcome::Changed
    }
    /// Any other key: commits the word, then the key does what it always does.
    pub fn other(&mut self) -> Outcome {
        self.commit_len = 0;
        if self.len == 0 { return Outcome::Pass; }
        self.refresh();
        self.commit[..self.text_len].copy_from_slice(&self.text[..self.text_len]);
        self.commit_len = self.text_len;
        self.len = 0;
        self.text_len = 0;
        Outcome::CommitAndPass
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::string::String;

    fn typed(keys: &str) -> String {
        let mut t = Telex::new();
        let mut out = String::new();
        for k in keys.bytes() {
            let r = if k == b' ' { t.other() } else if k == b'<' { t.backspace() } else { t.letter(k) };
            if matches!(r, Outcome::Commit | Outcome::CommitAndPass) { out.push_str(t.committed()); }
            if k == b' ' { out.push(' '); }
        }
        out.push_str(t.preedit());
        out
    }

    #[test]
    fn words() {
        assert_eq!(typed("Vieetj Nam"), "Việt Nam");
        assert_eq!(typed("tieengs Vieetj"), "tiếng Việt");
        assert_eq!(typed("xin chaof"), "xin chào");
        assert_eq!(typed("nguwowif"), "người");
        assert_eq!(typed("ddaats nuwowcs"), "đất nước");
        assert_eq!(typed("hoaf"), "hòa", "traditional placement");
        assert_eq!(typed("toans"), "toán", "a closed syllable takes it on the last vowel");
        assert_eq!(typed("quyeenf"), "quyền", "the u of qu is not the vowel");
        assert_eq!(typed("gias"), "giá", "the i of gi is not the vowel");
        assert_eq!(typed("mias"), "mía");
        assert_eq!(typed("ngoaif"), "ngoài");
        assert_eq!(typed("Ddoongf"), "Đồng");
    }

    #[test]
    fn tone_keys_anywhere_twice_and_off() {
        assert_eq!(typed("vieejt"), "việt", "the tone can come before the last letters");
        assert_eq!(typed("ass"), "as", "a tone key twice types the letter");
        assert_eq!(typed("asz"), "a", "z takes the tone off");
        assert_eq!(typed("s"), "s", "no vowel: a tone key is a letter");
        assert_eq!(typed("w"), "ư");
        assert_eq!(typed("vieetj<"), "viêt", "Backspace takes back the last key");
        let mut t = Telex::new();
        assert_eq!(t.other(), Outcome::Pass);
        assert_eq!(t.backspace(), Outcome::Pass);
    }
}
