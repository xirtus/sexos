// SPDX-License-Identifier: GPL-3.0-only
use spindle_shell::editor::{expand_abbr, transpose, unfinished, EditKind, KillRing, Undo};

#[test]
fn kills_join_and_yank_pop_cycles() {
    let mut k = KillRing::new();
    k.kill("world", false);
    k.kill("!", false); // joined: Ctrl+K twice
    k.other_edit();
    k.kill("hello ", true);
    k.kill("say ", true); // joined in front: Ctrl+W twice
    let mut line = String::from("> ");
    let at = k.yank(&mut line, 2).unwrap();
    assert_eq!((line.as_str(), at), ("> say hello ", 12));
    let at = k.yank_pop(&mut line).unwrap();
    assert_eq!((line.as_str(), at), ("> world!", 8));
    let at = k.yank_pop(&mut line).unwrap();
    assert_eq!((line.as_str(), at), ("> say hello ", 12));
    k.other_edit();
    assert!(k.yank_pop(&mut line).is_none());
}

#[test]
fn undo_takes_a_typed_word_as_one_step() {
    let mut u = Undo::new();
    let mut line = String::new();
    let mut at = 0;
    for c in "ls".chars() { u.before(&line, at, if c == ' ' { EditKind::Other } else { EditKind::Type }); line.push(c); at += 1; }
    u.before(&line, at, EditKind::Other); line.push(' '); at += 1;
    for c in "src".chars() { u.before(&line, at, EditKind::Type); line.push(c); at += 1; }
    assert!(u.undo(&mut line, &mut at));
    assert_eq!((line.as_str(), at), ("ls ", 3));
    assert!(u.undo(&mut line, &mut at));
    assert_eq!(line, "ls");
    assert!(u.redo(&mut line, &mut at));
    assert_eq!(line, "ls ");
    assert!(u.undo(&mut line, &mut at) && u.undo(&mut line, &mut at));
    assert_eq!(line, "");
    assert!(!u.undo(&mut line, &mut at));
}

#[test]
fn abbreviations_expand_only_in_command_position() {
    let abbrs = vec![("gs".to_string(), "git status".to_string()), ("l".to_string(), "ls | sort-by size".to_string())];
    assert_eq!(expand_abbr("gs", 2, &abbrs), Some(("git status".to_string(), 10)));
    assert_eq!(expand_abbr("open x | l", 10, &abbrs).unwrap().0, "open x | ls | sort-by size");
    assert_eq!(expand_abbr("cd x; gs", 8, &abbrs).unwrap().0, "cd x; git status");
    assert_eq!(expand_abbr("echo gs", 7, &abbrs), None);
    assert_eq!(expand_abbr("echo \"a; gs", 11, &abbrs), None);
    assert_eq!(expand_abbr("gsx", 3, &abbrs), None);
    // Expanding in the middle keeps what follows.
    assert_eq!(expand_abbr("gs --short", 2, &abbrs), Some(("git status --short".to_string(), 10)));
}

#[test]
fn unfinished_lines_say_why() {
    assert_eq!(unfinished("ls | where size > 1mb"), None);
    assert_eq!(unfinished("echo \"hi"), Some("an open \" quote"));
    assert_eq!(unfinished("echo 'it\"s'"), None);
    assert_eq!(unfinished("echo \"a \\\" b\""), None);
    assert_eq!(unfinished("let x = (ls"), Some("an open ( bracket"));
    assert_eq!(unfinished("[1 2"), Some("an open [ list"));
    assert_eq!(unfinished("ls |"), Some("a | with nothing after it"));
    assert_eq!(unfinished("a || b"), None);
    assert_eq!(unfinished("echo (# nope"), Some("an open ( bracket"));
    assert_eq!(unfinished("echo hi # it's"), None);
    assert_eq!(unfinished("echo )"), None);
}

#[test]
fn transpose_swaps_around_the_cursor() {
    let mut l = String::from("sl");
    assert_eq!(transpose(&mut l, 2), Some(2));
    assert_eq!(l, "ls");
    let mut l = String::from("abcd");
    assert_eq!(transpose(&mut l, 2), Some(3));
    assert_eq!(l, "acbd");
    let mut l = String::from("aé");
    assert_eq!(transpose(&mut l, 3), Some(3));
    assert_eq!(l, "éa");
    assert_eq!(transpose(&mut String::from("x"), 1), None);
    assert_eq!(transpose(&mut String::from("ab"), 0), None);
}
