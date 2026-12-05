// SPDX-License-Identifier: GPL-3.0-only
//! The person's keyboard layouts. Shell sees every key edge before any program, so
//! it keeps the one `sex_keymap::Keyboard` (modifiers, Caps Lock, dead keys,
//! Compose) and hands the focused program the character each press typed, with the
//! key code as before. Programs never keep a layout table of their own.
//! Super+Ctrl+Space steps to the next chosen layout.
use sex_pdx::app_key::Key;

/// The layouts Super+Ctrl+Space steps through until Settings chooses them (B1):
/// US first, then the common European ones, Russian and Chinese (Pinyin).
pub const DEFAULT_CHOSEN: [&str; 7] = ["us", "de", "fr", "es", "gb", "ru", "zh-pinyin"];

pub static mut KEYBOARD: sex_keymap::Keyboard = sex_keymap::Keyboard::new();
/// The Pinyin input method, used while the `zh-pinyin` layout is active.
static mut PINYIN: sex_ime::Pinyin = sex_ime::Pinyin::new();
#[allow(static_mut_refs)]
fn pinyin() -> &'static mut sex_ime::Pinyin { unsafe { &mut *core::ptr::addr_of_mut!(PINYIN) } }
/// Korean 2-set, used while the `ko-2set` layout is active.
static mut HANGUL: sex_ime::hangul::Hangul = sex_ime::hangul::Hangul::new();
#[allow(static_mut_refs)]
fn hangul() -> &'static mut sex_ime::hangul::Hangul { unsafe { &mut *core::ptr::addr_of_mut!(HANGUL) } }
/// Vietnamese Telex, used while the `vi-telex` layout is active.
static mut TELEX: sex_ime::telex::Telex = sex_ime::telex::Telex::new();
#[allow(static_mut_refs)]
fn telex() -> &'static mut sex_ime::telex::Telex { unsafe { &mut *core::ptr::addr_of_mut!(TELEX) } }

/// Gives a committed text to the program, one character at a time.
fn commit_text(text: &str, push: &mut impl FnMut(Key)) {
    for c in text.chars() {
        push(Key { code: sex_pdx::app_key::KEY_TEXT, shift: false, control: false, alt: false, keypad: false, text: sex_pdx::app_key::Text::Char(c) });
    }
}

/// Korean and Vietnamese: a letter builds the syllable or word, Backspace takes one
/// back, any other key commits it and then goes to the program as usual.
fn compose_syllables(name: &str, key: Key, raw: u8, push: &mut impl FnMut(Key)) -> Option<bool> {
    use sex_ime::hangul::Outcome;
    let letter = match keyboard().sym(raw) {
        sex_keymap::Sym::Char(c) if c.is_ascii_alphabetic() => Some(c.to_ascii_lowercase() as u8),
        _ => None,
    };
    let (outcome, committed): (Outcome, &str) = if name == "ko-2set" {
        let ime = hangul();
        let o = match (raw, letter) {
            (0x0E, _) => ime.backspace(),
            (_, Some(l)) => ime.letter(l, key.shift),
            _ => ime.other(),
        };
        (o, ime.committed())
    } else {
        let ime = telex();
        let o = match (raw, letter) {
            (0x0E, _) => ime.backspace(),
            (_, Some(l)) => ime.letter(if key.shift { l.to_ascii_uppercase() } else { l }),
            _ => ime.other(),
        };
        (o, ime.committed())
    };
    match outcome {
        Outcome::Pass => None,
        Outcome::Changed => Some(true),
        Outcome::Commit => { commit_text(committed, push); Some(true) }
        Outcome::CommitAndPass => { commit_text(committed, push); unsafe { PREEDIT_CLEARED = true; } None }
    }
}

/// A key committed the pre-edit and went on to the program: the panel line must go.
static mut PREEDIT_CLEARED: bool = false;
/// True once after [`compose`] committed a pre-edit and passed its key on.
pub fn preedit_cleared() -> bool { unsafe { core::mem::take(&mut *core::ptr::addr_of_mut!(PREEDIT_CLEARED)) } }
/// The `keyboard.layout` and `locale.language` (<< 16) settings last applied (-1: none yet).
static mut CHOSEN: i32 = -1;

#[allow(static_mut_refs)]
fn keyboard() -> &'static mut sex_keymap::Keyboard {
    let k = unsafe { &mut *core::ptr::addr_of_mut!(KEYBOARD) };
    // The person's layout (setup assistant, Tatami) comes first; the defaults follow
    // for Super+Ctrl+Space. Before the settings walk ends, the defaults alone.
    // The language's own keyboard (Korean 2-set for Korean) comes right after it.
    let (want, language) = if crate::config_watch::current() {
        (crate::config_watch::value(sex_config::id::LAYOUT).max(0), crate::config_watch::value(sex_config::id::LANGUAGE).max(0))
    } else { (0, 0) };
    let key = want | language << 16;
    unsafe {
        if CHOSEN != key {
            CHOSEN = key;
            let first = sex_config::LAYOUTS.get(want as usize).copied().unwrap_or("us");
            let spoken = sex_config::LANGUAGE_KEYBOARDS.get(language as usize).copied().unwrap_or("us");
            k.choose([first, spoken].into_iter().chain(DEFAULT_CHOSEN));
        }
    }
    k
}

/// Every key edge. True for keys that only change what later keys type
/// (AltGr, Caps Lock, Compose): programs do not get those.
pub fn observe(code: u8, value: u64) -> bool {
    let k = keyboard();
    let held = k.observe(code, value);
    // Shift, Ctrl and Alt stay keys of their own for Shell's other users.
    held && matches!(code, sex_keymap::code::ALT_GR | sex_keymap::code::CAPS_LOCK | sex_keymap::code::MENU)
}

/// The code a Ctrl shortcut on `raw` stands for: the US key of the Latin
/// letter the active layout puts there (Ctrl+Z on a German keyboard is undo).
pub fn shortcut_code(raw: u8) -> u8 { keyboard().shortcut_code(raw) }

/// The key a program gets for a press of `raw` (the code before any per-program
/// renumbering), carrying what it typed under the active layout.
pub fn typing(key: Key, raw: u8) -> Key {
    let typed = match keyboard().press(raw) {
        sex_keymap::Typed::Char(c) => Some(c),
        _ => None,
    };
    key.typing(typed)
}

/// Character typed by `raw` under the active keyboard layout (US, European, Shift, AltGr).
pub fn typed_char(raw: u8) -> Option<char> {
    match keyboard().press(raw) {
        sex_keymap::Typed::Char(c) => Some(c),
        _ => None,
    }
}

/// While the Pinyin layout is active, offers the press to the input method.
/// `None`: not the method's, deliver the key as usual. `Some(changed)`: the
/// method took it; each committed character went to `push` as a
/// [`sex_pdx::app_key::KEY_TEXT`] key, and `changed` says the pre-edit or its
/// candidates changed (Shell shows them, see [`preedit_line`]).
pub fn compose(key: Key, raw: u8, mut push: impl FnMut(Key)) -> Option<bool> {
    use sex_ime::{Input, Outcome};
    let name = keyboard().layout().name;
    if key.control { return None; }
    if name == "ko-2set" || name == "vi-telex" { return compose_syllables(name, key, raw, &mut push); }
    if name != "zh-pinyin" { return None; }
    let input = match raw {
        0x01 => Input::Escape, 0x0E => Input::Backspace, 0x1C => Input::Enter, 0x39 => Input::Space,
        0x0C => Input::PrevPage, 0x0D => Input::NextPage,
        0x02..=0x0A if !key.shift => Input::Digit(raw - 1),
        _ => match keyboard().sym(raw) {
            sex_keymap::Sym::Char(c) if c.is_ascii_lowercase() && !key.shift => Input::Letter(c as u8),
            _ => Input::Other,
        },
    };
    let ime = pinyin();
    match ime.key(input) {
        Outcome::Pass => None,
        Outcome::Changed => Some(true),
        Outcome::Commit => {
            for c in ime.committed().chars() {
                push(Key { code: sex_pdx::app_key::KEY_TEXT, shift: false, control: false, alt: false, keypad: false, text: sex_pdx::app_key::Text::Char(c) });
            }
            Some(true)
        }
    }
}

/// What the panel shows while composing: `nihao  1 你好 2 ...`, or empty.
pub fn preedit_line(out: &mut [u8]) -> usize {
    let ime = pinyin();
    let mut n = 0;
    let mut put = |s: &str, n: &mut usize| { let b = s.as_bytes(); if *n + b.len() <= out.len() { out[*n..*n + b.len()].copy_from_slice(b); *n += b.len(); } };
    if hangul().active() { put(hangul().preedit(), &mut n); return n; }
    if telex().active() { put(telex().preedit(), &mut n); return n; }
    if !ime.active() { return 0; }
    put(ime.preedit(), &mut n);
    for (i, word) in ime.candidates().enumerate() {
        let digit = [b' ', b' ', b'1' + i as u8, b' '];
        put(core::str::from_utf8(&digit).unwrap_or(" "), &mut n);
        put(word, &mut n);
    }
    n
}

/// Steps to the next chosen layout; returns its panel label and title.
pub fn next() -> (&'static str, &'static str) {
    pinyin().key(sex_ime::Input::Escape);
    *hangul() = sex_ime::hangul::Hangul::new();
    *telex() = sex_ime::telex::Telex::new();
    let def = keyboard().next_layout();
    (def.label, def.title)
}

pub fn active_label() -> &'static str { keyboard().layout().label }

/// Back to the state at boot: nothing held, the first chosen layout.
#[allow(dead_code)]
pub fn reset() {
    unsafe { *core::ptr::addr_of_mut!(KEYBOARD) = sex_keymap::Keyboard::new(); CHOSEN = -1; }
    *pinyin() = sex_ime::Pinyin::new();
    *hangul() = sex_ime::hangul::Hangul::new();
    *telex() = sex_ime::telex::Telex::new();
}
