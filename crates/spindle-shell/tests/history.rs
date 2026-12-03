// SPDX-License-Identifier: GPL-3.0-only
use spindle_shell::history::{self, Entry, Filter, History, NOT_FOUND};

fn e(cmd: &str, cwd: &str, exit: i32, session: u32) -> Entry {
    Entry { command: cmd.into(), cwd: cwd.into(), exit, duration_ms: 1500, started_ms: 1_000_000, session }
}

#[test]
fn round_trips_through_the_file_with_escapes() {
    let mut h = History::new(100);
    let line = h.push(e("echo \"a\tb\"\nnext \\ end", "home/me", 0, 3)).unwrap();
    assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
    h.push(e("ls", "", 2, 4)).unwrap();
    let back = History::parse(&h.encode_all(), 100);
    assert_eq!(back.entries(), h.entries());
}

#[test]
fn torn_and_garbage_lines_are_skipped() {
    let text = "1\t2\t0\t1\t\tls\nnot a record\n5\t6\t0\t1\t\tpwd\n7\t8\t0";
    let h = History::parse(text, 100);
    assert_eq!(h.commands(), vec!["ls", "pwd"]);
}

#[test]
fn keeps_the_newest_and_asks_to_compact() {
    let mut h = History::new(4);
    for i in 0..6 { h.push(e(&format!("c{}", i), "", 0, 1)); }
    assert_eq!(h.commands(), vec!["c2", "c3", "c4", "c5"]);
    assert!(h.wants_compaction());
    let again = History::parse(&h.encode_all(), 4);
    assert_eq!(again.len(), 4);
    h.compacted();
    assert!(!h.wants_compaction());
}

#[test]
fn space_prefixed_and_blank_commands_are_not_kept() {
    let mut h = History::new(10);
    assert!(h.push(e(" secret", "", 0, 1)).is_none());
    assert!(h.push(e("   ", "", 0, 1)).is_none());
    assert!(h.is_empty());
}

#[test]
fn suggestions_prefer_this_folder_then_success_and_skip_not_found() {
    let mut h = History::new(100);
    h.push(e("cargo build --release", "proj", 0, 1));
    h.push(e("cargo test", "other", 0, 1));
    h.push(e("cargo bild", "proj", NOT_FOUND, 1));
    h.push(e("cargo check", "proj", 1, 1));
    // In proj: the newest success there wins over newer runs elsewhere and failures.
    assert_eq!(h.suggest("cargo ", "proj"), Some("build --release"));
    // Elsewhere: the newest success anywhere.
    assert_eq!(h.suggest("cargo ", "tmp"), Some("test"));
    // Only a failure matches: still offered; a not-found never is.
    assert_eq!(h.suggest("cargo c", "tmp"), Some("heck"));
    assert_eq!(h.suggest("cargo bi", "proj"), None);
    assert_eq!(h.suggest("", "proj"), None);
}

#[test]
fn search_filters_by_folder_and_session_and_counts_runs() {
    let mut h = History::new(100);
    h.push(e("make run", "a", 0, 1));
    h.push(e("make test", "b", 1, 2));
    h.push(e("make run", "a", 0, 2));
    let all = h.search("make", Filter::All, "a", 2, 10);
    assert_eq!(all.len(), 2);
    let run = all.iter().find(|x| x.m.text == "make run").unwrap();
    assert_eq!((run.runs, run.entry), (2, 2));
    let here = h.search("", Filter::Folder, "b", 2, 10);
    assert_eq!(here.iter().map(|x| x.m.text.as_str()).collect::<Vec<_>>(), vec!["make test"]);
    let mine = h.search("", Filter::Session, "a", 1, 10);
    assert_eq!(mine.len(), 1);
    assert_eq!(Filter::All.next().next().next(), Filter::All);
}

#[test]
fn stats_count_runs_and_failures_by_first_word() {
    let mut h = History::new(100);
    h.push(e("git status", "", 0, 1));
    h.push(e("git push", "", 1, 1));
    h.push(e("ls", "", 0, 1));
    let s = h.stats(5);
    assert_eq!((s[0].command.as_str(), s[0].runs, s[0].failed), ("git", 2, 1));
}

#[test]
fn humane_times() {
    assert_eq!(history::human_duration(85), "85ms");
    assert_eq!(history::human_duration(1234), "1.2s");
    assert_eq!(history::human_duration(184_000), "3m 04s");
    assert_eq!(history::human_duration(7_500_000), "2h 05m");
    assert_eq!(history::human_age(0, 5), "?");
    assert_eq!(history::human_age(1_000, 400_000), "6m");
}

#[test]
fn search_drawer_shows_filter_and_metadata() {
    let mut h = History::new(10);
    h.push(e("make run", "a", 0, 1));
    h.push(e("make bad", "a", 2, 1));
    let hits = h.search("make", Filter::Folder, "a", 1, 10);
    let (text, rows) = history::format_search("make", Filter::Folder, &hits, &h, 0, 80, 8, 1_000_000, false);
    assert_eq!(rows, 3);
    assert!(text.contains("[this folder]"));
    assert!(text.contains("1.5s now"));
    assert!(text.contains("! make bad"));
}
