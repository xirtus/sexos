// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_pdx::wink_lock::*;

#[test]
fn a_url_and_an_answer_come_back_whole_in_any_order() {
    let url: Vec<u8> = (0..183u32).map(|i| b'0' + (i % 10) as u8).collect();
    let msgs: Vec<_> = parts(CODE, &url).collect();
    assert_eq!(msgs.len(), 12);
    let mut a = Assembler::<URL_MAX>::new();
    for m in msgs.iter().rev().skip(1) { assert!(a.push(m.0, m.1, m.2).is_none()); }
    let last = msgs[msgs.len() - 1];
    assert_eq!(a.push(last.0, last.1, last.2), Some(url.as_slice()));

    let answer: Vec<u8> = (0..1024u32).map(|i| (i * 7) as u8).collect();
    let mut b = Assembler::<ANSWER_MAX>::new();
    let mut out = None;
    for m in parts(ANSWER, &answer) { if let Some(x) = b.push(m.0, m.1, m.2) { out = Some(x.to_vec()); } }
    assert_eq!(out.as_deref(), Some(answer.as_slice()));
}

#[test]
fn a_new_length_starts_over_and_bad_words_are_refused() {
    let mut a = Assembler::<URL_MAX>::new();
    let one: Vec<_> = parts(CODE, &[1u8; 40]).collect();
    a.push(one[0].0, one[0].1, one[0].2);
    // A fresh code of another length: the half-taken old one is dropped.
    let two: Vec<_> = parts(CODE, &[2u8; 20]).collect();
    assert!(a.push(two[0].0, two[0].1, two[0].2).is_none());
    assert_eq!(a.push(two[1].0, two[1].1, two[1].2), Some([2u8; 20].as_slice()));
    assert!(a.push(word(CODE, 0, 300), 0, 0).is_none(), "longer than the buffer");
    assert!(a.push(word(CODE, 5, 20), 0, 0).is_none(), "a part past the end");
    assert!(a.push(1 << 40, 0, 0).is_none());
}

#[test]
fn begin_carries_the_hash() {
    let hash: [u8; 32] = core::array::from_fn(|i| i as u8 * 3);
    let mut a = Assembler::<32>::new();
    let [p, q] = begin(&hash);
    assert_eq!(decode(p.0), Some((BEGIN, 0, 32)));
    assert!(a.push(p.0, p.1, p.2).is_none());
    assert_eq!(a.push(q.0, q.1, q.2), Some(hash.as_slice()));
}

#[test]
fn the_sheet_word_round_trips_and_rejects_nonsense() {
    let s = Sheet { phone: true, focus: true, phase: phase::CODE, why: why::NONE, seconds: 117 };
    assert_eq!(Sheet::unpack(s.pack()), Some(s));
    assert!(s.open());
    assert!(!Sheet { phone: true, ..Sheet::default() }.open());
    assert_eq!(Sheet::unpack(0xFF << 8), None);
    assert_eq!(Sheet::unpack(0x80), None);
    assert_eq!(Sheet::unpack(1 << 50), None);
}

#[test]
fn the_card_fits_and_the_button_sits_under_the_field() {
    // The scales the Shell picks for each size (`chrome::fit_scale`): up to 1 at 720p,
    // 2 at 1080p and 1600p, 3 at 4K.
    for &(w, h, top) in &[(800usize, 600usize, 1u32), (1280, 720, 1), (1920, 1080, 2), (2560, 1600, 2), (3840, 2160, 3)] {
        for scale in 1..=top {
            let l = layout(w, h, scale, true);
            assert!(l.button.y0 > l.field.y1 && l.button.y1 <= h, "{w}x{h}@{scale}: {l:?}");
            assert!(l.button.x0 >= l.field.x0 && l.button.x1 <= l.field.x1);
            assert!(l.sheet.x1 <= w && l.sheet.y1 <= h);
            assert!(l.qr.width() == l.qr.height() && l.qr.width() >= 120);
            assert!(l.qr.y0 > l.sheet.y0 && l.qr.y1 < l.status_y && l.status_y < l.back.y0);
            assert!(l.back.x1 <= l.again.x0 && l.back.y1 <= l.sheet.y1);
            // The buttons stay clear of the lower band (its top is 1.75 units up).
            assert!(l.back.y1 + l.unit * 7 / 4 <= l.sheet.y1, "{w}x{h}@{scale}: {l:?}");
            assert!(l.back_alone.x0 >= l.sheet.x0 && l.back_alone.x1 <= l.sheet.x1 && l.again.x1 <= l.sheet.x1);
            assert_eq!(l.use_password(true), l.back);
            assert_eq!(l.use_password(false), l.back_alone);
            assert!(l.sheet.x0 <= l.qr.x0 && l.qr.x1 <= l.sheet.x1);
            // The password card without a phone keeps its old place.
            let p = layout(w, h, scale, false);
            assert_eq!(p.button, Rect::default());
            assert!(p.top >= l.top);
        }
    }
    let l = layout(1920, 1080, 1, true);
    let (cx, cy) = ((l.button.x0 + l.button.x1) as i64 / 2, (l.button.y0 + l.button.y1) as i64 / 2);
    assert!(l.button.contains(cx, cy) && !l.field.contains(cx, cy));
}

#[test]
fn every_failure_and_step_has_words() {
    for w in 1..=why::LAST { assert!(why_text(w).len() > 10); }
    for p in phase::STARTING..=phase::DONE { assert!(!phase_text(p).is_empty()); }
}

#[test]
fn modules_pack_and_paint() {
    let dark = |x: usize, y: usize| (x * 7 + y * 3) % 5 == 0;
    let mut out = [0u8; MODULES_MAX];
    let n = pack_modules(37, dark, &mut out);
    assert_eq!(n, 1 + (37 * 37 + 7) / 8);
    let m = Modules(&out[..n]);
    assert_eq!(m.size(), 37);
    for y in 0..37 { for x in 0..37 { assert_eq!(m.dark(x, y), dark(x, y)); } }
    assert!(!m.dark(37, 0));
    // Carried to Display and back whole.
    let mut a = Assembler::<MODULES_MAX>::new();
    let mut got = None;
    for p in parts(MODULES, &out[..n]) { if let Some(b) = a.push(p.0, p.1, p.2) { got = Some(b.to_vec()); } }
    assert_eq!(got.as_deref(), Some(&out[..n]));
    // One pixel a module: the quiet zone is blank and the modules are full ink.
    let px = 37 + 2 * QUIET;
    assert_eq!(panel_ink(m, px, 0, 0), 0);
    assert_eq!(panel_ink(m, px, QUIET, QUIET), 255);
    assert_eq!(panel_ink(m, px, QUIET + 1, QUIET), if dark(1, 0) { 255 } else { 0 });
    assert_eq!(pack_modules(200, dark, &mut out), 0, "too big to carry");
    assert_eq!(Modules(&[37, 0]).size(), 0, "a short packet reads as nothing");
}
