// SPDX-License-Identifier: GPL-3.0-only
//! Korean by the standard 2-set (Dubeolsik, KS X 5002) keyboard: consonant and vowel
//! keys build one syllable at a time in the pre-edit; a key that cannot join it
//! commits the syllable and starts the next. `gksrmf` types 한글. A final consonant
//! followed by a vowel moves to the next syllable (`dkssud` → 안녕), double finals
//! split (`dlfrdj` → 읽어). Backspace takes back the last jamo; Space, Enter,
//! digits and punctuation commit the syllable and then do what they always do.
//! No allocation; Shell owns one [`Hangul`].

/// What a key did (see [`Hangul::key`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Not the method's: the program gets the key as usual.
    Pass,
    /// The pre-edit changed.
    Changed,
    /// Text to commit ([`Hangul::committed`]); the pre-edit may hold the next syllable.
    Commit,
    /// Commit the text, then give the program the key as usual.
    CommitAndPass,
}

/// Compatibility jamo: consonants U+3131..=U+314E, vowels U+314F..=U+3163.
const CONSONANTS: &[char] = &['ㄱ', 'ㄲ', 'ㄳ', 'ㄴ', 'ㄵ', 'ㄶ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㄺ', 'ㄻ', 'ㄼ', 'ㄽ', 'ㄾ', 'ㄿ', 'ㅀ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅄ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ', 'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ'];
const INITIALS: &[char] = &['ㄱ', 'ㄲ', 'ㄴ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ', 'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ'];
const VOWELS: &[char] = &['ㅏ', 'ㅐ', 'ㅑ', 'ㅒ', 'ㅓ', 'ㅔ', 'ㅕ', 'ㅖ', 'ㅗ', 'ㅘ', 'ㅙ', 'ㅚ', 'ㅛ', 'ㅜ', 'ㅝ', 'ㅞ', 'ㅟ', 'ㅠ', 'ㅡ', 'ㅢ', 'ㅣ'];
/// Finals (index 0 is "none").
const FINALS: &[char] = &['\0', 'ㄱ', 'ㄲ', 'ㄳ', 'ㄴ', 'ㄵ', 'ㄶ', 'ㄷ', 'ㄹ', 'ㄺ', 'ㄻ', 'ㄼ', 'ㄽ', 'ㄾ', 'ㄿ', 'ㅀ', 'ㅁ', 'ㅂ', 'ㅄ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅊ', 'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ'];
const DOUBLE_FINALS: &[(char, char, char)] = &[
    ('ㄱ', 'ㅅ', 'ㄳ'), ('ㄴ', 'ㅈ', 'ㄵ'), ('ㄴ', 'ㅎ', 'ㄶ'), ('ㄹ', 'ㄱ', 'ㄺ'), ('ㄹ', 'ㅁ', 'ㄻ'), ('ㄹ', 'ㅂ', 'ㄼ'),
    ('ㄹ', 'ㅅ', 'ㄽ'), ('ㄹ', 'ㅌ', 'ㄾ'), ('ㄹ', 'ㅍ', 'ㄿ'), ('ㄹ', 'ㅎ', 'ㅀ'), ('ㅂ', 'ㅅ', 'ㅄ'),
];
const DOUBLE_VOWELS: &[(char, char, char)] = &[
    ('ㅗ', 'ㅏ', 'ㅘ'), ('ㅗ', 'ㅐ', 'ㅙ'), ('ㅗ', 'ㅣ', 'ㅚ'), ('ㅜ', 'ㅓ', 'ㅝ'), ('ㅜ', 'ㅔ', 'ㅞ'), ('ㅜ', 'ㅣ', 'ㅟ'), ('ㅡ', 'ㅣ', 'ㅢ'),
];

/// The jamo a key types on the 2-set layout (`shift` for the five doubled ones).
pub fn jamo(letter: u8, shift: bool) -> Option<char> {
    let c = letter.to_ascii_lowercase();
    if shift {
        match c { b'q' => return Some('ㅃ'), b'w' => return Some('ㅉ'), b'e' => return Some('ㄸ'), b'r' => return Some('ㄲ'), b't' => return Some('ㅆ'), b'o' => return Some('ㅒ'), b'p' => return Some('ㅖ'), _ => {} }
    }
    Some(match c {
        b'q' => 'ㅂ', b'w' => 'ㅈ', b'e' => 'ㄷ', b'r' => 'ㄱ', b't' => 'ㅅ', b'y' => 'ㅛ', b'u' => 'ㅕ', b'i' => 'ㅑ', b'o' => 'ㅐ', b'p' => 'ㅔ',
        b'a' => 'ㅁ', b's' => 'ㄴ', b'd' => 'ㅇ', b'f' => 'ㄹ', b'g' => 'ㅎ', b'h' => 'ㅗ', b'j' => 'ㅓ', b'k' => 'ㅏ', b'l' => 'ㅣ',
        b'z' => 'ㅋ', b'x' => 'ㅌ', b'c' => 'ㅊ', b'v' => 'ㅍ', b'b' => 'ㅠ', b'n' => 'ㅜ', b'm' => 'ㅡ',
        _ => return None,
    })
}

fn is_vowel(c: char) -> bool { VOWELS.contains(&c) }
fn pos(list: &[char], c: char) -> Option<usize> { list.iter().position(|&x| x == c) }
fn join(table: &[(char, char, char)], a: char, b: char) -> Option<char> { table.iter().find(|t| t.0 == a && t.1 == b).map(|t| t.2) }
fn split(table: &[(char, char, char)], c: char) -> Option<(char, char)> { table.iter().find(|t| t.2 == c).map(|t| (t.0, t.1)) }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
struct Syllable { initial: Option<char>, vowel: Option<char>, last: Option<char> }

impl Syllable {
    fn empty(&self) -> bool { self.initial.is_none() && self.vowel.is_none() }
    /// The syllable as one character: a full block, or a lone jamo.
    fn text(&self) -> Option<char> {
        match (self.initial, self.vowel) {
            (Some(l), Some(v)) => {
                let (l, v) = (pos(INITIALS, l)? as u32, pos(VOWELS, v)? as u32);
                let t = self.last.and_then(|t| pos(FINALS, t)).unwrap_or(0) as u32;
                char::from_u32(0xAC00 + (l * 21 + v) * 28 + t)
            }
            (Some(l), None) => Some(l),
            (None, Some(v)) => Some(v),
            (None, None) => None,
        }
    }
}

const HISTORY: usize = 8;

pub struct Hangul {
    now: Syllable,
    /// The syllable before each jamo of `now` was added (Backspace).
    back: [Syllable; HISTORY],
    depth: usize,
    commit: [u8; 16],
    commit_len: usize,
    preedit: [u8; 4],
    preedit_len: usize,
}

impl Default for Hangul {
    fn default() -> Self { Self::new() }
}

impl Hangul {
    pub const fn new() -> Self {
        const E: Syllable = Syllable { initial: None, vowel: None, last: None };
        Self { now: E, back: [E; HISTORY], depth: 0, commit: [0; 16], commit_len: 0, preedit: [0; 4], preedit_len: 0 }
    }
    pub fn active(&self) -> bool { !self.now.empty() }
    /// The syllable being composed.
    pub fn preedit(&self) -> &str { core::str::from_utf8(&self.preedit[..self.preedit_len]).unwrap_or("") }
    pub fn committed(&self) -> &str { core::str::from_utf8(&self.commit[..self.commit_len]).unwrap_or("") }

    fn refresh(&mut self) {
        self.preedit_len = self.now.text().map_or(0, |c| c.encode_utf8(&mut self.preedit).len());
    }
    fn push_commit(&mut self, c: char) {
        let mut b = [0u8; 4];
        let s = c.encode_utf8(&mut b).as_bytes();
        if self.commit_len + s.len() <= self.commit.len() {
            self.commit[self.commit_len..self.commit_len + s.len()].copy_from_slice(s);
            self.commit_len += s.len();
        }
    }
    /// Commits the current syllable and starts `next`.
    fn flush(&mut self, next: Syllable) {
        if let Some(c) = self.now.text() { self.push_commit(c); }
        self.now = next;
        self.depth = 0;
    }
    fn remember(&mut self) {
        if self.depth < HISTORY { self.back[self.depth] = self.now; self.depth += 1; }
    }

    fn add(&mut self, j: char) -> Outcome {
        let s = self.now;
        if is_vowel(j) {
            match (s.initial, s.vowel, s.last) {
                (_, None, _) => { self.remember(); self.now.vowel = Some(j); }
                (_, Some(v), None) => match join(DOUBLE_VOWELS, v, j) {
                    Some(d) => { self.remember(); self.now.vowel = Some(d); }
                    None => self.flush(Syllable { vowel: Some(j), ..Default::default() }),
                },
                (Some(_), Some(_), Some(t)) => {
                    // The final consonant starts the next syllable.
                    let (stay, moved) = match split(DOUBLE_FINALS, t) { Some((a, b)) => (Some(a), b), None => (None, t) };
                    self.now.last = stay;
                    self.flush(Syllable { initial: Some(moved), vowel: Some(j), last: None });
                    self.back[0] = Syllable { initial: Some(moved), ..Default::default() };
                    self.depth = 1;
                }
                (None, Some(_), Some(_)) => self.flush(Syllable { vowel: Some(j), ..Default::default() }),
            }
        } else {
            match (s.initial, s.vowel, s.last) {
                (None, None, _) => { self.remember(); self.now.initial = Some(j); }
                (Some(_), None, _) | (None, Some(_), _) => self.flush(Syllable { initial: Some(j), ..Default::default() }),
                (Some(_), Some(_), None) if pos(FINALS, j).is_some() => { self.remember(); self.now.last = Some(j); }
                (Some(_), Some(_), None) => self.flush(Syllable { initial: Some(j), ..Default::default() }),
                (Some(_), Some(_), Some(t)) => match join(DOUBLE_FINALS, t, j) {
                    Some(d) => { self.remember(); self.now.last = Some(d); }
                    None => self.flush(Syllable { initial: Some(j), ..Default::default() }),
                },
            }
        }
        self.refresh();
        if self.commit_len > 0 { Outcome::Commit } else { Outcome::Changed }
    }

    /// A letter key (`a`-`z`, with Shift for the doubled consonants and ㅒ ㅖ).
    pub fn letter(&mut self, letter: u8, shift: bool) -> Outcome {
        self.commit_len = 0;
        match jamo(letter, shift) { Some(j) => self.add(j), None => self.other() }
    }
    pub fn backspace(&mut self) -> Outcome {
        self.commit_len = 0;
        if !self.active() { return Outcome::Pass; }
        self.now = if self.depth > 0 { self.depth -= 1; self.back[self.depth] } else { Syllable::default() };
        self.refresh();
        Outcome::Changed
    }
    /// Any other key (Space, Enter, digits, punctuation, Escape): commits the
    /// syllable, then the key does what it always does.
    pub fn other(&mut self) -> Outcome {
        self.commit_len = 0;
        if !self.active() { return Outcome::Pass; }
        self.flush(Syllable::default());
        self.refresh();
        Outcome::CommitAndPass
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::string::String;

    /// Types `keys` (uppercase = Shift) and returns everything committed plus the pre-edit.
    fn typed(keys: &str) -> String {
        let mut h = Hangul::new();
        let mut out = String::new();
        for k in keys.bytes() {
            let r = if k == b' ' { h.other() } else if k == b'<' { h.backspace() } else { h.letter(k, k.is_ascii_uppercase()) };
            if matches!(r, Outcome::Commit | Outcome::CommitAndPass) { out.push_str(h.committed()); }
            if k == b' ' && r == Outcome::CommitAndPass || k == b' ' && r == Outcome::Pass { out.push(' '); }
        }
        out.push_str(h.preedit());
        out
    }

    #[test]
    fn words() {
        assert_eq!(typed("gksrmf"), "한글");
        assert_eq!(typed("dkssudgktpdy"), "안녕하세요");
        assert_eq!(typed("tkfkdgo"), "사랑해");
        assert_eq!(typed("dlfrdj"), "읽어");
        assert_eq!(typed("dlfrj"), "일거", "a double final splits before a vowel");
        assert_eq!(typed("rhkwp"), "과제", "ㅗ+ㅏ joins to ㅘ");
        assert_eq!(typed("Rk"), "까", "Shift doubles");
        assert_eq!(typed("gksrnr djwl"), "한국 어지");
    }

    #[test]
    fn lone_jamo_and_backspace() {
        assert_eq!(typed("rr"), "ㄱㄱ");
        assert_eq!(typed("k"), "ㅏ");
        assert_eq!(typed("gks<"), "하");
        assert_eq!(typed("gks<<"), "ㅎ");
        assert_eq!(typed("gks<<<"), "");
        let mut h = Hangul::new();
        assert_eq!(h.backspace(), Outcome::Pass, "nothing composing: Backspace is the program's");
        assert_eq!(h.other(), Outcome::Pass);
    }
}
