// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Ruffle, the shared context menu: `cargo test -p sex-pdx --test ruffle`.
use sex_pdx::ruffle::*;

fn screen() -> Screen { Screen { w: 1920, h: 1080, top: 32, scale: 1 } }

/// Loom's menu on a file: Open (default), Open With > (Quil, Vellum), Cut/Copy,
/// Rename, Move to Trash, and a Tags header with colour swatches.
fn files_menu() -> Menu {
    let mut m = Menu::new().token(77).accent(0x3366CC).at(Anchor::point(400, 300));
    m.item(1, "Open").icon(icon::FOLDER_OPEN).hint("Ctrl+O").default();
    let with = m.submenu(TOP, "Open With").index();
    m.child(with, 20, "Quil").icon(icon::EDIT);
    m.child(with, 21, "Vellum").icon(icon::FILE_TEXT);
    m.separator(TOP);
    m.item(2, "Cut").icon(icon::CUT).hint("Ctrl+X");
    m.item(3, "Copy").icon(icon::COPY).hint("Ctrl+C");
    m.item(4, "Paste").icon(icon::PASTE).hint("Ctrl+V").enabled(false);
    m.separator(TOP);
    m.separator(TOP);
    m.item(5, "Rename…").hint("F2");
    m.item(6, "Move to Trash").icon(icon::TRASH).danger();
    m.header(TOP, "Tags");
    m.item(7, "Rose").swatch(0xD6336C).checked(true);
    m.finish();
    m
}

#[test]
fn builder_marks_submenus_and_validates() {
    let m = files_menu();
    assert!(m.valid());
    assert!(m.items[1].has(SUBMENU));
    assert!(!m.items[0].has(SUBMENU));
    assert_eq!(m.depth(2), 1);
    assert_eq!(m.find(6), Some(11));
    // A menu of only separators and headers offers nothing to pick.
    let mut empty = Menu::new();
    empty.header(TOP, "Nothing");
    empty.separator(TOP);
    assert!(!empty.valid());
}

#[test]
fn text_is_cut_on_char_boundaries_and_cleaned() {
    let t: Text<8> = Text::new("ab\ncdéfgh");
    assert_eq!(t.as_str(), "ab cdéf");
    let t: Text<5> = Text::new("日本語");
    assert_eq!(t.as_str(), "日");
    assert_eq!(cells("日本a"), 5);
}

#[test]
fn wire_round_trip_through_receiver() {
    let m = files_menu();
    let mut rx = Receiver::new();
    let mut last = Received::Bad;
    let mut msgs = 0;
    assert!(calls(&m, |w| { last = rx.push(w); msgs += 1; last != Received::Bad }));
    assert_eq!(last, Received::Menu);
    assert_eq!(rx.menu, m);
    assert!(msgs < 80, "{msgs} messages");
    assert_eq!(rx.push(close_call(77)), Received::Close(77));
}

#[test]
fn receiver_rejects_tampering_and_disorder() {
    let m = files_menu();
    let mut words = Vec::new();
    calls(&m, |w| { words.push(w); true });
    // A changed byte fails the hash.
    let mut bad = words.clone();
    let t = bad.iter().position(|w| (w[0] >> 56) as u8 == TEXT).unwrap();
    bad[t][1] ^= 1;
    let mut rx = Receiver::new();
    let r: Vec<_> = bad.iter().map(|w| rx.push(*w)).collect();
    assert_eq!(*r.last().unwrap(), Received::Bad);
    // A row before BEGIN is refused.
    let mut rx = Receiver::new();
    assert_eq!(rx.push(words[1]), Received::Bad);
    // A text piece out of order is refused.
    let mut rx = Receiver::new();
    let mut long = Menu::new();
    long.item(1, "A label long enough for two pieces of text");
    long.finish();
    let mut w2 = Vec::new();
    calls(&long, |w| { w2.push(w); true });
    rx.push(w2[0]);
    rx.push(w2[1]);
    assert_eq!(rx.push(w2[3]), Received::Bad);
}

#[test]
fn events_and_view_round_trip() {
    for e in [Event::Chosen { token: 9, id: 513 }, Event::Dismissed { token: u32::MAX }, Event::Refused { token: 0 }] {
        assert_eq!(Event::decode(e.wire()), Some(e));
    }
    assert_eq!(Event::decode([9 << 56, 0, 0]), None);
    let v = View { nav: Nav { depth: 2, levels: [TOP, 1, TOP], hover: [1, 3, NONE] }, top: 32 };
    assert_eq!(View::decode(v.wire()), Some(v));
}

#[test]
fn separators_only_between_rows() {
    let m = files_menu();
    // Index 4 is the first separator (between Open With and Cut), 8 and 9 a double.
    assert!(visible(&m, 4));
    assert!(visible(&m, 8));
    assert!(!visible(&m, 9));
}

#[test]
fn keyboard_navigation_skips_lines_disabled_and_wraps() {
    let m = files_menu();
    let mut n = Nav::keyboard(&m);
    assert_eq!(n.lit(), 0);
    assert_eq!(n.key(&m, Key::Down), Outcome::Changed);
    assert_eq!(n.lit(), 1); // Open With
    assert_eq!(n.key(&m, Key::Right), Outcome::Changed);
    assert_eq!(n.depth, 2);
    assert_eq!(n.lit(), 2); // Quil
    assert_eq!(n.key(&m, Key::Enter), Outcome::Chose(2));
    assert_eq!(n.key(&m, Key::Left), Outcome::Changed);
    assert_eq!(n.depth, 1);
    n.key(&m, Key::Down); // Cut
    n.key(&m, Key::Down); // Copy
    assert_eq!(n.lit(), 6);
    n.key(&m, Key::Down); // Paste is disabled: Rename
    assert_eq!(n.lit(), 10);
    n.key(&m, Key::End);
    assert_eq!(n.lit(), 13);
    n.key(&m, Key::Down); // wraps to Open
    assert_eq!(n.lit(), 0);
    assert_eq!(n.key(&m, Key::Char(b'm')), Outcome::Changed);
    assert_eq!(n.lit(), 11);
    assert_eq!(n.key(&m, Key::Escape), Outcome::Closed);
}

#[test]
fn geometry_keeps_menus_on_screen() {
    let mut m = files_menu();
    let g = Geometry::new(&m, &Nav::new(), screen());
    let p = g.panels[0].unwrap();
    assert_eq!((p.rect.0, p.rect.1), (401, 301));
    assert!(p.icons);
    // Near the bottom right corner the menu flips left of and above the pointer.
    m.anchor = Anchor::point(1910, 1070);
    let g = Geometry::new(&m, &Nav::new(), screen());
    let p = g.panels[0].unwrap().rect;
    assert!(p.0 + p.2 <= 1920 - MARGIN && p.1 + p.3 <= 1080 - MARGIN, "{p:?}");
    assert_eq!(p.0 + p.2, 1909);
    // Never above the SilkBar.
    m.anchor = Anchor::point(10, 0);
    let g = Geometry::new(&m, &Nav::new(), screen());
    assert!(g.panels[0].unwrap().rect.1 >= 32 + MARGIN);
    // A button anchor hangs the menu below the button.
    m.anchor = Anchor::rect(100, 100, 80, 24);
    let g = Geometry::new(&m, &Nav::new(), screen());
    assert_eq!(g.panels[0].unwrap().rect.1, 124);
}

#[test]
fn submenu_opens_right_or_left_and_hits_match_rows() {
    let mut m = files_menu();
    let mut n = Nav::new();
    let g = Geometry::new(&m, &n, screen());
    let r = g.row_rect(&m, 0, 1).unwrap();
    // Hovering Open With opens its submenu to the right.
    assert_eq!(n.pointer(&m, &g, r.0 + 20, r.1 + 5), Outcome::Changed);
    assert_eq!(n.depth, 2);
    let g = Geometry::new(&m, &n, screen());
    let main = g.panels[0].unwrap().rect;
    let sub = g.panels[1].unwrap().rect;
    assert!(sub.0 > main.0);
    // Clicking a submenu row chooses it.
    let q = g.row_rect(&m, 1, 3).unwrap();
    assert_eq!(n.press(&m, &g, q.0 + 30, q.1 + 3), Outcome::Chose(3));
    // A separator is not a row; a click outside closes.
    let sep = g.row_rect(&m, 0, 4).unwrap();
    assert_eq!(g.hit(&m, sep.0 + 30, sep.1 + 2), Hit::Panel { level: 0 });
    assert_eq!(n.press(&m, &g, 5, 1000), Outcome::Closed);
    // Disabled rows can't be chosen.
    let paste = g.row_rect(&m, 0, 7).unwrap();
    assert_eq!(n.press(&m, &g, paste.0 + 30, paste.1 + 3), Outcome::None);
    // At the right edge the submenu opens to the left.
    let (w, _, _) = panel_size(&m, TOP, 1);
    m.anchor = Anchor::point(1920 - MARGIN - w - 20, 200);
    let mut n = Nav::new();
    let g = Geometry::new(&m, &n, screen());
    let r = g.row_rect(&m, 0, 1).unwrap();
    n.pointer(&m, &g, r.0 + 20, r.1 + 5);
    let g = Geometry::new(&m, &n, screen());
    assert!(g.panels[1].unwrap().rect.0 < g.panels[0].unwrap().rect.0);
}

#[test]
fn scale_two_doubles_sizes() {
    let m = files_menu();
    let (w1, h1, _) = panel_size(&m, TOP, 1);
    let (w2, h2, _) = panel_size(&m, TOP, 2);
    assert_eq!((w2, h2), (2 * w1, 2 * h1));
}

#[test]
fn key_codes_map_to_menu_keys() {
    assert_eq!(key_for(keys::DOWN, None), Some(Key::Down));
    assert_eq!(key_for(keys::ENTER, None), Some(Key::Enter));
    assert_eq!(key_for(0x13, Some(b'r')), Some(Key::Char(b'r')));
    assert_eq!(key_for(0x13, Some(b'+')), None);
}
