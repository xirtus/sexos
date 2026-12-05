// SPDX-License-Identifier: GPL-3.0-only
//! Quil's window driven like a person would: clicks, drags, keys, menus.

use crate::mem::MemHost;
use crate::*;
use alloc::vec;
use quil_core::keymap::{Named, K};

const W: usize = 1200;
const H: usize = 760;

fn app_with(files: &[(&str, &str)]) -> (App, MemHost, Vec<u32>) {
    let mut h = MemHost::with(files);
    let mut a = App::new();
    let mut px = vec![0u32; W * H];
    a.draw(&mut px, W, H);
    if !files.is_empty() { a.set_root(b"", &mut h); }
    a.draw(&mut px, W, H);
    (a, h, px)
}

fn click(a: &mut App, h: &mut MemHost, px: &mut [u32], x: i32, y: i32) {
    h.now += 1000;
    a.pointer(PtrIn::at(x, y, PtrKind::Down(0)), h);
    a.pointer(PtrIn::at(x, y, PtrKind::Up(0)), h);
    a.draw(px, W, H);
}

fn center(r: Rect) -> (i32, i32) { (r.x + r.w / 2, r.y + r.h / 2) }

fn text(a: &App) -> String { lossy(&a.tabs.list[a.tabs.active].ed.text()) }

fn typed(a: &mut App, h: &mut MemHost, s: &str) { for c in s.chars() { a.key(if c == '\n' { KeyIn::named(Named::Enter) } else { KeyIn::ch(c) }, h); } }

#[test]
fn starts_on_the_welcome_card_and_its_buttons_work() {
    let (mut a, mut h, mut px) = app_with(&[]);
    assert!(a.welcome());
    assert_eq!(a.lay.welcome.len(), 3);
    h.picked = Some(b"notes.txt".to_vec());
    h.files.insert(b"notes.txt".to_vec(), b"hello\n".to_vec());
    let (x, y) = center(a.lay.welcome[1].0);
    click(&mut a, &mut h, &mut px, x, y);
    assert_eq!(a.tabs.len(), 1, "the empty untitled tab is replaced");
    assert_eq!(text(&a), "hello\n");
    assert!(!a.welcome());
}

#[test]
fn typing_selecting_and_kde_clipboard_keys() {
    let (mut a, mut h, mut px) = app_with(&[]);
    typed(&mut a, &mut h, "one two\nthree");
    // Shift+Home selects to the line start, Ctrl+C copies, End, Ctrl+V pastes.
    a.key(KeyIn::named(Named::Home).with(false, true, false), &mut h);
    a.key(KeyIn::ctrl('c'), &mut h);
    assert_eq!(h.clipboard.as_deref(), Some("three"));
    a.key(KeyIn::named(Named::End), &mut h);
    a.key(KeyIn::ctrl('v'), &mut h);
    assert_eq!(text(&a), "one two\nthreethree");
    // Ctrl+Shift+Home selects to the top (it must not be swallowed by a command).
    a.key(KeyIn::named(Named::Home).with(true, true, false), &mut h);
    let s = a.tabs.list[0].ed.primary_sel();
    assert_eq!((s.start(), s.end()), (0, 18));
    // Ctrl+Z undoes, Ctrl+Shift+Z redoes (KDE), Ctrl+Y does not.
    a.key(KeyIn::named(Named::End).with(true, false, false), &mut h);
    a.key(KeyIn::ctrl('z'), &mut h);
    assert_eq!(text(&a), "one two\nthree");
    a.key(KeyIn::ctrl('Z').with(true, true, false), &mut h);
    assert_eq!(text(&a), "one two\nthreethree");
    // Ctrl+Shift+Left selects a word back.
    a.key(KeyIn::named(Named::Left).with(true, true, false), &mut h);
    a.key(KeyIn::named(Named::Delete), &mut h);
    assert_eq!(text(&a), "one two\n");
    a.draw(&mut px, W, H);
}

#[test]
fn mouse_selects_by_click_drag_double_and_triple_click() {
    let (mut a, mut h, mut px) = app_with(&[]);
    typed(&mut a, &mut h, "alpha beta gamma\nsecond line");
    a.draw(&mut px, W, H);
    let (t, cw, lh) = (a.lay.text, a.lay.cw as i32, a.lay.lh as i32);
    // Click before "beta", drag to after it.
    let y = t.y + lh / 2;
    h.now += 1000;
    a.pointer(PtrIn::at(t.x + 6 * cw, y, PtrKind::Down(0)), &mut h);
    let mut mv = PtrIn::at(t.x + 10 * cw, y, PtrKind::Move);
    mv.left_held = true;
    a.pointer(mv, &mut h);
    a.pointer(PtrIn::at(t.x + 10 * cw, y, PtrKind::Up(0)), &mut h);
    let ed = &a.tabs.list[0].ed;
    assert_eq!(lossy(&ed.selected(&ed.primary_sel())), "beta");
    // Double click selects a word; a third click the line.
    h.now += 1000;
    for _ in 0..2 { a.pointer(PtrIn::at(t.x + 13 * cw, y, PtrKind::Down(0)), &mut h); a.pointer(PtrIn::at(t.x + 13 * cw, y, PtrKind::Up(0)), &mut h); h.now += 50; }
    let ed = &a.tabs.list[0].ed;
    assert_eq!(lossy(&ed.selected(&ed.primary_sel())), "gamma");
    a.pointer(PtrIn::at(t.x + 13 * cw, y, PtrKind::Down(0)), &mut h);
    let ed = &a.tabs.list[0].ed;
    assert_eq!(lossy(&ed.selected(&ed.primary_sel())), "alpha beta gamma");
    // Shift+click extends from the cursor.
    h.now += 1000;
    a.pointer(PtrIn::at(t.x, y, PtrKind::Down(0)), &mut h);
    let mut sc = PtrIn::at(t.x + 6 * cw, y + lh, PtrKind::Down(0));
    sc.shift = true;
    h.now += 1000;
    a.pointer(sc, &mut h);
    let ed = &a.tabs.list[0].ed;
    assert_eq!(lossy(&ed.selected(&ed.primary_sel())), "alpha beta gamma\nsecond");
    // A click in the gutter selects that line.
    h.now += 1000;
    let gx = a.lay.gutter.x + 4;
    click(&mut a, &mut h, &mut px, gx, y + lh);
    let ed = &a.tabs.list[0].ed;
    assert_eq!(lossy(&ed.selected(&ed.primary_sel())), "second line");
}

#[test]
fn sidebar_tabs_and_close_buttons() {
    let (mut a, mut h, mut px) = app_with(&[("src/a.rs", "fn a() {}\n"), ("src/b.rs", "fn b() {}\n"), ("README.md", "# Hi\n")]);
    assert!(a.show_tree);
    // Open the src folder, then both files, by clicking their rows.
    let row = |a: &App, name: &[u8]| a.tree.rows.iter().position(|r| r.name == name).unwrap();
    let rect = |a: &App, i: usize| Rect::new(a.lay.tree.x, a.lay.tree.y + (i - a.lay.tree_first) as i32 * 28, a.lay.tree.w, 28);
    let (x, y) = center(rect(&a, row(&a, b"src")));
    click(&mut a, &mut h, &mut px, x, y);
    let (x, y) = center(rect(&a, row(&a, b"a.rs")));
    click(&mut a, &mut h, &mut px, x, y);
    let (x, y) = center(rect(&a, row(&a, b"b.rs")));
    click(&mut a, &mut h, &mut px, x, y);
    assert_eq!(a.tabs.len(), 2);
    assert_eq!(a.tabs.list[a.tabs.active].path, b"src/b.rs");
    // Clicking the first tab switches to it.
    let (x, y) = center(a.lay.tabs[0].tab);
    click(&mut a, &mut h, &mut px, x - 20, y);
    assert_eq!(a.tabs.active, 0);
    // Its close button closes it at once (no changes).
    let (x, y) = center(a.lay.tabs[0].close);
    a.pointer(PtrIn::at(x, y, PtrKind::Move), &mut h);
    assert_eq!(a.hover, Hit::TabClose(0));
    click(&mut a, &mut h, &mut px, x, y);
    assert_eq!(a.tabs.len(), 1);
    // With changes, closing asks; Discard closes, Cancel keeps.
    typed(&mut a, &mut h, "x");
    a.key(KeyIn::ctrl('w'), &mut h);
    a.draw(&mut px, W, H);
    assert!(a.dialog.is_some());
    let (x, y) = center(a.lay.dialog_btns[2]);
    click(&mut a, &mut h, &mut px, x, y);
    assert!(a.dialog.is_none() && a.tabs.list[0].ed.modified(), "cancel keeps the document");
    a.key(KeyIn::ctrl('w'), &mut h);
    a.draw(&mut px, W, H);
    let (x, y) = center(a.lay.dialog_btns[0]);
    click(&mut a, &mut h, &mut px, x, y);
    assert_eq!(h.files[&b"src/b.rs".to_vec()], b"xfn b() {}\n", "save writes, then closes");
    // The sidebar button hides the sidebar; the splitter drags.
    let sb = a.lay.tools.iter().find(|t| t.1 == Tool::Sidebar).unwrap().0;
    let (x, y) = center(a.lay.splitter);
    a.pointer(PtrIn::at(x, y, PtrKind::Down(0)), &mut h);
    let mut mv = PtrIn::at(320, y, PtrKind::Move);
    mv.left_held = true;
    a.pointer(mv, &mut h);
    a.pointer(PtrIn::at(320, y, PtrKind::Up(0)), &mut h);
    assert_eq!(a.sidebar_w, 320);
    let (x, y) = center(sb);
    click(&mut a, &mut h, &mut px, x, y);
    assert!(!a.show_tree);
}

#[test]
fn find_bar_counts_steps_and_replaces() {
    let (mut a, mut h, mut px) = app_with(&[]);
    typed(&mut a, &mut h, "cat dog cat bird cat");
    a.key(KeyIn::ctrl('f'), &mut h);
    assert_eq!(a.focus, Focus::Bar);
    typed(&mut a, &mut h, "cat");
    assert_eq!(a.bar.as_ref().unwrap().count, Some((1, 3)));
    a.key(KeyIn::named(Named::Enter), &mut h);
    assert_eq!(a.bar.as_ref().unwrap().count, Some((2, 3)));
    a.draw(&mut px, W, H);
    // The down arrow button finds the next one.
    let next = a.lay.bar_btns.iter().find(|b| b.1 == BarBtn::Next).unwrap().0;
    let (x, y) = center(next);
    click(&mut a, &mut h, &mut px, x, y);
    assert_eq!(a.bar.as_ref().unwrap().count, Some((3, 3)));
    // Ctrl+R: replace, Tab to the second field, Replace All.
    a.key(KeyIn::ctrl('r'), &mut h);
    a.key(KeyIn::named(Named::Tab), &mut h);
    typed(&mut a, &mut h, "fox");
    a.draw(&mut px, W, H);
    let all = a.lay.bar_btns.iter().find(|b| b.1 == BarBtn::ReplaceAll).unwrap().0;
    let (x, y) = center(all);
    click(&mut a, &mut h, &mut px, x, y);
    assert_eq!(text(&a), "fox dog fox bird fox");
    // Esc closes the bar and gives the keys back to the text.
    a.key(KeyIn::named(Named::Esc), &mut h);
    assert!(a.bar.is_none());
    assert_eq!(a.focus, Focus::Editor);
    // Ctrl+G goes to a line.
    a.key(KeyIn::named(Named::End).with(true, false, false), &mut h);
    typed(&mut a, &mut h, "\nb\nc");
    a.key(KeyIn::ctrl('g'), &mut h);
    typed(&mut a, &mut h, "2");
    a.key(KeyIn::named(Named::Enter), &mut h);
    assert_eq!(text(&a), "fox dog fox bird fox\nb\nc");
    assert_eq!(a.tabs.list[0].ed.cursor(), 21);
}

#[test]
fn menus_open_from_the_toolbar_and_the_right_button() {
    let (mut a, mut h, mut px) = app_with(&[]);
    typed(&mut a, &mut h, "hello world");
    a.draw(&mut px, W, H);
    // Right click on a word: the edit menu; its Select All row selects everything.
    let t = a.lay.text;
    a.pointer(PtrIn::at(t.x + 20, t.y + 5, PtrKind::Down(2)), &mut h);
    a.draw(&mut px, W, H);
    let m = a.menu.as_ref().expect("context menu");
    let i = m.rows.iter().position(|r| r.label == "Select All").unwrap();
    let mut y = m.at.y + 6;
    for r in &m.rows[..i] { y += if r.cmd.is_none() { 9 } else { 28 }; }
    let x = m.at.x + 30;
    a.pointer(PtrIn::at(x, y + 10, PtrKind::Move), &mut h);
    assert_eq!(a.hover, Hit::Menu(i));
    click(&mut a, &mut h, &mut px, x, y + 10);
    assert!(a.menu.is_none());
    assert_eq!(a.tabs.list[0].ed.primary_sel().end(), 11);
    // The ☰ button opens the main menu; Escape closes it.
    let mb = a.lay.tools.iter().find(|t| t.1 == Tool::Menu).unwrap().0;
    let (x, y) = center(mb);
    click(&mut a, &mut h, &mut px, x, y);
    assert!(a.menu.as_ref().is_some_and(|m| m.main && m.at.right() <= W as i32));
    a.key(KeyIn::named(Named::Esc), &mut h);
    assert!(a.menu.is_none());
    // The status bar's keys item picks Vim.
    let k = a.lay.status_items.iter().find(|s| s.1 == StatusItem::Keys).unwrap().0;
    let (x, y) = center(k);
    click(&mut a, &mut h, &mut px, x, y);
    a.key(KeyIn::named(Named::Down), &mut h);
    a.key(KeyIn::named(Named::Down), &mut h);
    a.key(KeyIn::named(Named::Down), &mut h);
    a.key(KeyIn::named(Named::Enter), &mut h);
    assert_eq!(a.keymap, Keymap::Vim);
}

#[test]
fn palette_quick_open_and_zoom() {
    let (mut a, mut h, mut px) = app_with(&[("notes/todo.txt", "buy milk\n"), ("main.rs", "fn main() {}\n")]);
    a.key(KeyIn { k: K::Char('i'), ctrl: true, shift: false, alt: true, sup: false }, &mut h);
    assert!(matches!(a.overlay, Overlay::Palette { .. }));
    typed(&mut a, &mut h, "zoom in");
    a.key(KeyIn::named(Named::Enter), &mut h);
    assert_eq!(a.zoom, ZOOM_DEFAULT + 1);
    a.key(KeyIn::ctrl('0'), &mut h);
    assert_eq!(a.zoom, ZOOM_DEFAULT);
    // The toolbar search field opens Go to File; clicking a result opens it.
    let (x, y) = center(a.lay.search);
    click(&mut a, &mut h, &mut px, x, y);
    typed(&mut a, &mut h, "todo");
    a.draw(&mut px, W, H);
    let (r, _) = a.lay.overlay_rows[0];
    let (x, y) = center(r);
    click(&mut a, &mut h, &mut px, x, y);
    assert_eq!(a.tabs.list[a.tabs.active].path, b"notes/todo.txt");
    // Ctrl+wheel zooms the text.
    let t = a.lay.text;
    let mut wh = PtrIn::at(t.x + 5, t.y + 5, PtrKind::Wheel(1));
    wh.ctrl = true;
    a.pointer(wh, &mut h);
    assert_eq!(a.zoom, ZOOM_DEFAULT + 1);
}

#[test]
fn wheel_scrolls_without_moving_the_cursor_and_keys_bring_it_back() {
    let (mut a, mut h, mut px) = app_with(&[]);
    let many: String = (0..300).map(|i| alloc::format!("line {i}\n")).collect();
    typed(&mut a, &mut h, &many);
    a.key(KeyIn::named(Named::Home).with(true, false, false), &mut h);
    a.draw(&mut px, W, H);
    let t = a.lay.text;
    a.pointer(PtrIn::at(t.x + 5, t.y + 5, PtrKind::Wheel(-5)), &mut h);
    a.draw(&mut px, W, H);
    assert_eq!(a.tabs.list[0].ed.cursor(), 0);
    assert!(a.tabs.list[0].top > 0, "the view scrolled");
    a.key(KeyIn::named(Named::Right), &mut h);
    a.draw(&mut px, W, H);
    assert_eq!(a.tabs.list[0].top, 0, "a key brings the view back to the cursor");
}

#[test]
fn quit_with_unsaved_work_asks() {
    let (mut a, mut h, _px) = app_with(&[]);
    typed(&mut a, &mut h, "draft");
    a.key(KeyIn::ctrl('q'), &mut h);
    assert!(a.dialog.as_ref().is_some_and(|d| d.quit));
    assert!(!h.quit);
    a.key(KeyIn::ctrl('d'), &mut h);
    assert!(h.quit, "Ctrl+D (Discard) quits");
}

#[test]
fn window_close_with_unsaved_work_asks_first() {
    let (mut a, mut h, mut px) = app_with(&[]);
    assert!(a.close_requested(), "nothing unsaved: the window may close");
    typed(&mut a, &mut h, "draft");
    assert!(!a.close_requested(), "unsaved: Close is declined and the question is up");
    assert!(a.dialog.as_ref().is_some_and(|d| d.quit));
    a.draw(&mut px, W, H);
    assert_eq!(a.lay.dialog_btns.len(), 3);
    a.key(KeyIn::named(Named::Esc), &mut h);
    assert!(a.dialog.is_none() && !h.quit, "Esc cancels and keeps the work");
    assert!(!a.close_requested());
    h.picked = Some(b"draft.txt".to_vec());
    a.key(KeyIn::ch('s'), &mut h);
    assert!(h.quit, "S saves through the Save As dialog, then closes");
    assert_eq!(h.files.get(b"draft.txt".as_slice()).map(|v| v.as_slice()), Some(b"draft".as_slice()));
}

#[test]
fn symbols_definition_and_word_completion_from_the_open_file() {
    let src = "fn alpha() {}\nstruct Beta;\nfn main() {\n    alpha();\n    let total = 1;\n    tot";
    let (mut a, mut h, mut px) = app_with(&[("main.rs", src)]);
    a.open(b"main.rs", &mut h);
    a.draw(&mut px, W, H);
    a.run(Command::GotoSymbol, &mut h);
    let Overlay::List { items, .. } = &a.overlay else { panic!("symbol list") };
    let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["fn alpha", "struct Beta", "fn main"]);
    a.draw(&mut px, W, H);
    typed(&mut a, &mut h, "beta\n");
    assert_eq!(a.tabs.list[a.tabs.active].ed.cursor(), src.find("Beta").unwrap());
    // F12 on the call jumps to the declaration.
    a.tabs.list[a.tabs.active].ed.set_cursor(src.find("alpha();").unwrap() + 1);
    a.run(Command::GotoDefinition, &mut h);
    assert_eq!(a.tabs.list[a.tabs.active].ed.cursor(), src.find("alpha").unwrap());
    // Ctrl+Space completes a word already in the document.
    a.tabs.list[a.tabs.active].ed.set_cursor(src.len());
    a.key(KeyIn::ctrl(' '), &mut h);
    assert!(matches!(a.overlay, Overlay::List { .. }));
    a.draw(&mut px, W, H);
    a.key(KeyIn::named(Named::Enter), &mut h);
    assert!(text(&a).ends_with("    total"), "{}", text(&a));
    a.key(KeyIn::ctrl('z'), &mut h);
    assert!(text(&a).ends_with("    tot"));
}

#[test]
fn changed_files_compare_the_folder_with_the_git_index() {
    let index: &[u8] = include_bytes!("../../../tests/fixtures/quil-git-index");
    let tracked = quil_core::git::parse_index(index).unwrap();
    assert!(tracked.len() >= 2);
    let (mut a, mut h, mut px) = app_with(&[("readme.txt", "x")]);
    h.files.insert(b".git/index".to_vec(), index.to_vec());
    h.files.insert(b".git/HEAD".to_vec(), b"ref: refs/heads/main\n".to_vec());
    h.files.insert(tracked[0].path.clone(), b"changed since the index".to_vec());
    a.run(Command::GitChanges, &mut h);
    let Overlay::List { items, .. } = &a.overlay else { panic!("changed files: {}", a.status) };
    let first = lossy(&tracked[0].path);
    assert!(items.iter().any(|i| i.label == first && i.detail == "Modified"));
    assert!(items.iter().any(|i| i.detail == "Deleted"));
    a.draw(&mut px, W, H);
}

#[test]
fn autosave_saves_named_documents_after_a_rest_and_keeps_versions() {
    let (mut a, mut h, _px) = app_with(&[("notes.txt", "one\n")]);
    h.versions = Some(Vec::new());
    a.open(b"notes.txt", &mut h);
    typed(&mut a, &mut h, "x");
    assert!(!a.autosave(&mut h), "just typed: not yet");
    h.now += AUTOSAVE_IDLE_MS - 1;
    assert!(!a.autosave(&mut h));
    h.now += 1;
    assert!(a.autosave(&mut h), "two seconds of rest");
    assert_eq!(h.files[&b"notes.txt".to_vec()], b"xone\n");
    assert!(!a.tabs.list[a.tabs.active].ed.modified(), "nothing left to save: closing will not ask");
    assert_eq!(h.versions.as_ref().unwrap()[..], [(b"notes.txt".to_vec(), b"one\n".to_vec(), true)]);
    // Typing without a pause still saves every 30 seconds.
    for _ in 0..40 { typed(&mut a, &mut h, "y"); h.now += 1000; a.autosave(&mut h); }
    assert!(h.versions.as_ref().unwrap().len() >= 2);
    // Ctrl+S is a version by hand.
    typed(&mut a, &mut h, "z");
    a.key(KeyIn::ctrl('s'), &mut h);
    assert_eq!(h.versions.as_ref().unwrap().last().unwrap().2, false);
    // An untitled document waits for Ctrl+S.
    a.key(KeyIn::ctrl('n'), &mut h);
    typed(&mut a, &mut h, "draft");
    h.now += 60_000;
    let before = h.versions.as_ref().unwrap().len();
    a.autosave(&mut h);
    assert!(a.tabs.list[a.tabs.active].ed.modified());
    assert_eq!(h.versions.as_ref().unwrap().len(), before);
}

#[test]
fn without_versions_saving_writes_as_before_and_nothing_autosaves() {
    let (mut a, mut h, _px) = app_with(&[("notes.txt", "one\n")]);
    a.open(b"notes.txt", &mut h);
    typed(&mut a, &mut h, "x");
    h.now += 60_000;
    assert!(!a.autosave(&mut h));
    assert!(a.tabs.list[a.tabs.active].ed.modified());
    a.key(KeyIn::ctrl('s'), &mut h);
    assert_eq!(h.files[&b"notes.txt".to_vec()], b"xone\n");
}
