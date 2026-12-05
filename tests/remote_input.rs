// SPDX-License-Identifier: GPL-3.0-only
//! Host test for Tether's hands: the Shell -> Input wire and Input's key snapshots
//! and pointer steps (crates/sex-pdx/src/remote_input.rs), the new `silk_ctl`
//! requests, and the `silk key / type / click ...` words (silk_input.rs), built
//! against a `sex_pdx` of only those three modules.
use sex_pdx::remote_input::{self as ri, Event, Phase, Producer, Step, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_SUPER};
use sex_pdx::silk_ctl::Request;
use sex_pdx::silk_input;

fn steps(p: &mut Producer, ev: Event) -> Vec<Step> { let mut v = Vec::new(); p.plan(ev, |s| v.push(s)); v }

#[test]
fn chords_name_usb_keys() {
    assert_eq!(ri::chord(b"ctrl+t"), Ok((MOD_CTRL, 0x17)));
    assert_eq!(ri::chord(b"Ctrl+Shift+Esc"), Ok((MOD_CTRL | MOD_SHIFT, 0x29)));
    assert_eq!(ri::chord(b"f7"), Ok((0, 0x40)));
    assert_eq!(ri::chord(b"F12"), Ok((0, 0x45)));
    assert_eq!(ri::chord(b"super+enter"), Ok((MOD_SUPER, 0x28)));
    assert_eq!(ri::chord(b"super"), Ok((MOD_SUPER, 0)));
    assert_eq!(ri::chord(b"alt+tab"), Ok((MOD_ALT, 0x2B)));
    assert_eq!(ri::chord(b"ctrl++"), Ok((MOD_CTRL | MOD_SHIFT, 0x2E)));
    assert_eq!(ri::chord(b"T"), Ok((0, 0x17)));
    assert_eq!(ri::chord(b"?"), Ok((MOD_SHIFT, 0x38)));
    assert_eq!(ri::chord(b"7"), Ok((0, 0x24)));
    assert!(ri::chord(b"f13").is_err());
    assert!(ri::chord(b"t+ctrl").is_err());
    assert!(ri::chord(b"ctrl+banana").is_err());
    assert!(ri::chord(b"").is_err());
}

#[test]
fn events_round_trip_and_bad_words_are_refused() {
    let mut text = [0u8; 16];
    text[..5].copy_from_slice(b"Hi!\n\t");
    for ev in [
        Event::Keys { usages: 0x17, mods: MOD_CTRL, phase: Phase::Tap },
        Event::Keys { usages: 0x2928, mods: 0, phase: Phase::Up },
        Event::Text { len: 5, bytes: text },
        Event::Abs { x: 0, y: 32767 },
        Event::Button { button: 2, phase: Phase::Down },
        Event::Wheel { steps: -3 },
        Event::Release,
    ] {
        assert_eq!(Event::decode(ev.wire()), Some(ev), "{ev:?}");
    }
    assert_eq!(Event::decode([3, 32768, 0]), None);
    assert_eq!(Event::decode([4, 4, 0]), None);
    assert_eq!(Event::decode([5, 0, 0]), None);
    assert_eq!(Event::decode([2, 0, 0]), None);
    assert_eq!(Event::decode([2 | 1 << 8, 0x07, 0]), None); // a control byte
    assert_eq!(Event::decode([99, 0, 0]), None);
}

#[test]
fn a_chord_tap_presses_modifiers_first_and_lets_go_after() {
    let mut p = Producer::new();
    let s = steps(&mut p, Event::Keys { usages: 0x17, mods: MOD_CTRL, phase: Phase::Tap });
    assert_eq!(s, vec![
        Step::Keys { usages: 0, mods: MOD_CTRL },
        Step::Keys { usages: 0x17, mods: MOD_CTRL },
        Step::Keys { usages: 0, mods: MOD_CTRL },
        Step::Keys { usages: 0, mods: 0 },
    ]);
    assert_eq!(p, Producer::new());
    // Holding Alt, tapping Tab twice, then letting go: Alt+Tab switching.
    steps(&mut p, Event::Keys { usages: 0, mods: MOD_ALT, phase: Phase::Down });
    assert_eq!(p.mods, MOD_ALT);
    let s = steps(&mut p, Event::Keys { usages: 0x2B, mods: 0, phase: Phase::Tap });
    assert_eq!(s, vec![Step::Keys { usages: 0x2B, mods: MOD_ALT }, Step::Keys { usages: 0, mods: MOD_ALT }]);
    let s = steps(&mut p, Event::Keys { usages: 0, mods: MOD_ALT, phase: Phase::Up });
    assert_eq!(s.last(), Some(&Step::Keys { usages: 0, mods: 0 }));
    assert_eq!(p, Producer::new());
}

#[test]
fn text_is_typed_key_by_key_with_shift_for_capitals() {
    let mut p = Producer::new();
    let mut b = [0u8; 16];
    b[..3].copy_from_slice(b"aA\n");
    let s = steps(&mut p, Event::Text { len: 3, bytes: b });
    assert_eq!(s, vec![
        Step::Keys { usages: 0x04, mods: 0 }, Step::Keys { usages: 0, mods: 0 },
        Step::Keys { usages: 0x04, mods: MOD_SHIFT }, Step::Keys { usages: 0, mods: 0 },
        Step::Keys { usages: 0x28, mods: 0 }, Step::Keys { usages: 0, mods: 0 },
    ]);
    // Sixteen characters fit Input's per-event room.
    let s = steps(&mut p, Event::Text { len: 16, bytes: *b"ABCDEFGHIJKLMNOP" });
    assert!(s.len() <= 40);
}

#[test]
fn release_lets_go_of_everything_held() {
    let mut p = Producer::new();
    steps(&mut p, Event::Keys { usages: 0x04, mods: MOD_CTRL, phase: Phase::Down });
    steps(&mut p, Event::Button { button: 1, phase: Phase::Down });
    let s = steps(&mut p, Event::Release);
    assert_eq!(s, vec![Step::Keys { usages: 0, mods: 0 }, Step::Button { button: 1, down: false }]);
    assert!(steps(&mut p, Event::Release).is_empty());
}

#[test]
fn pointer_paths_never_jump_more_than_a_fifth_of_the_screen() {
    let screen = (1920, 1080);
    let (pts, n) = ri::path((1900, 1000), (10, 5), screen);
    assert_eq!(pts[n - 1], (10, 5));
    let mut at = (1900, 1000);
    for p in &pts[..n] {
        assert!((p.0 - at.0).abs() <= 1920 / 5 + 1 && (p.1 - at.1).abs() <= 1080 / 5 + 1, "{at:?} -> {p:?}");
        at = *p;
    }
    let (pts, n) = ri::path((100, 100), (110, 104), screen);
    assert_eq!((n, pts[0]), (1, (110, 104)));
    assert_eq!(ri::to_abs(0, 1920), 0);
    assert_eq!(ri::to_abs(1919, 1920), 32767);
    assert_eq!(ri::to_abs(5000, 1920), 32767);
}

#[test]
fn silk_hands_requests_round_trip() {
    let mut b = [0u8; 16];
    b[..2].copy_from_slice(b"o\n");
    for r in [
        Request::Drive { on: true, person: false },
        Request::Drive { on: false, person: true },
        Request::Keys { usages: 0x17, mods: MOD_CTRL, phase: 0 },
        Request::Keys { usages: 0, mods: MOD_SUPER, phase: 0 },
        Request::Text { len: 2, bytes: b },
        Request::Point { x: 1919, y: 1079 },
        Request::Button { button: 3, phase: 2 },
        Request::Scroll { steps: -5 },
    ] {
        assert_eq!(Request::decode(r.wire(42)), Some((42, r)), "{r:?}");
    }
    assert_eq!(Request::decode([12 | 1 << 8, 0, 0]), None); // no key at all
    assert_eq!(Request::decode([13 | 1 << 8, 0, 0]), None); // text with no length
    assert_eq!(Request::decode([15 | 1 << 8, 0, 0]), None); // button 0
    assert!(Request::Keys { usages: 4, mods: 0, phase: 0 }.is_input());
    assert!(!Request::Drive { on: true, person: false }.is_input());
}

fn list(words: &str) -> Vec<Request> { silk_input::parse(words.as_bytes()).map(|r| r.as_slice().to_vec()).unwrap() }

#[test]
fn silk_words_become_hands_requests() {
    assert!(silk_input::is_input_word(b"key ctrl+t"));
    assert!(silk_input::is_input_word(b"  click 3 4"));
    assert!(!silk_input::is_input_word(b"windows"));
    assert_eq!(list("key ctrl+t f7"), vec![
        Request::Keys { usages: 0x17, mods: MOD_CTRL, phase: 0 },
        Request::Keys { usages: 0x40, mods: 0, phase: 0 },
    ]);
    assert_eq!(list("key down alt tab tab up alt"), vec![
        Request::Keys { usages: 0, mods: MOD_ALT, phase: 1 },
        Request::Keys { usages: 0x2B, mods: 0, phase: 0 },
        Request::Keys { usages: 0x2B, mods: 0, phase: 0 },
        Request::Keys { usages: 0, mods: MOD_ALT, phase: 2 },
    ]);
    assert_eq!(list("click 640 400"), vec![Request::Point { x: 640, y: 400 }, Request::Button { button: 1, phase: 0 }]);
    assert_eq!(list("click right"), vec![Request::Button { button: 2, phase: 0 }]);
    assert_eq!(list("click 5 6 left double").len(), 3);
    assert_eq!(list("drag 10 20 300 400"), vec![
        Request::Point { x: 10, y: 20 }, Request::Button { button: 1, phase: 1 },
        Request::Point { x: 300, y: 400 }, Request::Button { button: 1, phase: 2 },
    ]);
    assert_eq!(list("scroll -3"), vec![Request::Scroll { steps: -3 }]);
    assert_eq!(list("button middle down"), vec![Request::Button { button: 3, phase: 1 }]);
    // `type` keeps the text as written, spaces too, in sixteen-byte pieces.
    let t = list("type  Hello, world! This is SexOS.\\n");
    assert_eq!(t.len(), 2);
    let mut all = Vec::new();
    for r in &t { if let Request::Text { len, bytes } = r { all.extend_from_slice(&bytes[..*len as usize]); } else { panic!() } }
    assert_eq!(all, b" Hello, world! This is SexOS.\n");
    for bad in ["key", "key down", "key ctrl+nope", "point 1", "click 1", "drag 1 2 3", "scroll 0", "scroll 500", "button left", "type", "type caf\u{e9}"] {
        assert!(silk_input::parse(bad.as_bytes()).is_err(), "{bad}");
    }
}
