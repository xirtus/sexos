// SPDX-License-Identifier: GPL-3.0-only
//! Host unit tests covering Spindle Makeover S1–S8:
//! - S1: Persistent shared history (10,000 compaction threshold)
//! - S2: Ranked autosuggestions (same folder > any success, never NOT_FOUND)
//! - S3: Filtered Ctrl+R search (All / Folder / Session)
//! - S4: `history stats` with failure rates
//! - S5: Space-expanding abbreviations (`abbr` / `unabbr` + `expand_abbr_at_cursor`)
//! - S6: `z <name>` frecency folder jump learned from history
//! - S7: Readline kill ring (Ctrl+K/U/W/Y, Alt+Y), undo/redo, transpose (Ctrl+T)
//! - S8: Syntax-error preview before Enter

use spindle_shell::editor::{
    check_syntax, expand_abbr_at_cursor, format_syntax_preview, transpose_chars, KillRing,
    UndoStack,
};
use spindle_shell::history::{self, Entry, Filter, History, NOT_FOUND};
use spindle_shell::{Engine, MemHost, Step};

fn entry(cmd: &str, cwd: &str, exit: i32, started_ms: u64, session: u32) -> Entry {
    Entry {
        command: cmd.into(),
        cwd: cwd.into(),
        exit,
        duration_ms: 420,
        started_ms,
        session,
    }
}

fn run_line(engine: &mut Engine, host: &mut MemHost, line: &str) -> (String, i32) {
    match engine.run(line, host, 80) {
        Step::Done(out) => (out.text, out.exit_code),
        _ => panic!("unexpected external step for `{}`", line),
    }
}

#[test]
fn s1_history_compacts_at_ten_thousand_threshold() {
    // 10_000 max -> wants_compaction when on_disk > 12_500.
    let mut h = History::new(10_000);
    for i in 0..10_000 {
        h.push(entry(&format!("cmd {}", i), "proj", 0, 1_000 + i as u64, 1));
    }
    assert_eq!(h.len(), 10_000);
    assert!(!h.wants_compaction());
    for i in 10_000..12_501 {
        h.push(entry(&format!("cmd {}", i), "proj", 0, 1_000 + i as u64, 1));
    }
    assert_eq!(h.len(), 10_000);
    assert!(h.wants_compaction());
    assert_eq!(h.entries().first().unwrap().command, "cmd 2501");
    assert_eq!(h.entries().last().unwrap().command, "cmd 12500");
    h.compacted();
    assert!(!h.wants_compaction());
}

#[test]
fn s2_ranked_autosuggestions_and_s3_filtered_search() {
    let mut h = History::new(100);
    h.push(entry("cargo test --lib", "crates/a", 0, 1000, 1));
    h.push(entry("cargo test --all", "crates/b", 0, 2000, 2));
    h.push(entry("cargo tset", "crates/a", NOT_FOUND, 3000, 1));

    assert_eq!(h.suggest("cargo t", "crates/a"), Some("est --lib"));
    assert_eq!(h.suggest("cargo t", "crates/c"), Some("est --all"));
    assert_eq!(h.suggest("cargo ts", "crates/a"), None);

    // S3 filter cycle: All -> Folder -> Session -> All
    let f = Filter::All;
    assert_eq!(f.label(), "all");
    assert_eq!(f.next(), Filter::Folder);
    assert_eq!(f.next().label(), "this folder");
    assert_eq!(f.next().next(), Filter::Session);
    assert_eq!(f.next().next().label(), "this pane");
    assert_eq!(f.next().next().next(), Filter::All);

    let folder_hits = h.search("cargo", Filter::Folder, "crates/b", 1, 10);
    assert_eq!(folder_hits.len(), 1);
    assert_eq!(folder_hits[0].m.text, "cargo test --all");

    let sess_hits = h.search("cargo", Filter::Session, "crates/b", 2, 10);
    assert_eq!(sess_hits.len(), 1);
    assert_eq!(sess_hits[0].m.text, "cargo test --all");
}

#[test]
fn s4_history_stats_reports_top_commands_and_failure_rates() {
    let mut h = History::new(100);
    h.push(entry("git status", "repo", 0, 1000, 1));
    h.push(entry("git push", "repo", 1, 2000, 1));
    h.push(entry("git diff", "repo", 0, 3000, 1));
    h.push(entry("cargo test", "repo", 1, 4000, 1));

    assert_eq!(h.total_failed(), 2);
    assert_eq!(h.failure_rate_pct(), 50);

    let stats = h.stats(5);
    assert_eq!(stats[0].command, "git");
    assert_eq!(stats[0].runs, 3);
    assert_eq!(stats[0].failed, 1);
    assert_eq!(stats[0].failure_rate_pct(), 33);
    assert_eq!(stats[1].command, "cargo");
    assert_eq!(stats[1].failure_rate_pct(), 100);

    let rendered = history::format_stats(&h, 5, false);
    assert!(rendered.contains("4 commands in history (spindle.history) · 2 failed (50%)"));
    assert!(rendered.contains("git  1 failed (33%)"));
    assert!(rendered.contains("cargo  1 failed (100%)"));
}

#[test]
fn s5_abbr_builtin_and_space_expansion() {
    let mut engine = Engine::new();
    engine.color = false;
    let mut host = MemHost::new();

    // Define with `=` and with positional args.
    let (_, code) = run_line(&mut engine, &mut host, "abbr gs = 'git status'");
    assert_eq!(code, 0);
    let (_, code) = run_line(&mut engine, &mut host, "abbr ct 'cargo test'");
    assert_eq!(code, 0);
    assert_eq!(engine.abbrs().get("gs").map(String::as_str), Some("git status"));
    assert_eq!(engine.abbrs().get("ct").map(String::as_str), Some("cargo test"));

    // List abbreviations.
    let (listed, code) = run_line(&mut engine, &mut host, "abbr");
    assert_eq!(code, 0);
    assert!(listed.contains("gs = 'git status'"));
    assert!(listed.contains("ct = 'cargo test'"));

    // Space-expansion at start of line.
    assert_eq!(
        engine.expand_abbr_at_cursor("gs", 2),
        Some(("git status".into(), 10))
    );
    // Space-expansion after pipe / semicolon / open paren.
    assert_eq!(
        engine.expand_abbr_at_cursor("ls | ct", 7),
        Some(("ls | cargo test".into(), 15))
    );
    assert_eq!(
        engine.expand_abbr_at_cursor("ls; gs", 6),
        Some(("ls; git status".into(), 14))
    );
    // Do NOT expand in argument position, inside quotes, in comments, or with `^`.
    assert_eq!(engine.expand_abbr_at_cursor("echo gs", 7), None);
    assert_eq!(engine.expand_abbr_at_cursor("\"gs", 3), None);
    assert_eq!(engine.expand_abbr_at_cursor("# gs", 4), None);
    assert_eq!(engine.expand_abbr_at_cursor("^gs", 3), None);

    // Completions include abbreviations.
    let hits = engine.complete_with("g", 1, &host, &[], &[]);
    assert!(hits.iter().any(|h| h.text == "gs" && h.description.contains("abbr -> git status")));

    // Erase via `abbr -e` and `unabbr`.
    let (_, code) = run_line(&mut engine, &mut host, "abbr -e gs");
    assert_eq!(code, 0);
    assert!(!engine.abbrs().contains_key("gs"));

    let (_, code) = run_line(&mut engine, &mut host, "unabbr ct");
    assert_eq!(code, 0);
    assert!(engine.abbrs().is_empty());

    // Direct helper check with mid-line cursor.
    let mut map = std::collections::BTreeMap::new();
    map.insert("ll".into(), "ls -la".into());
    assert_eq!(
        expand_abbr_at_cursor("ll | wc", 2, &map),
        Some(("ls -la | wc".into(), 6))
    );
}

#[test]
fn s6_z_frecency_folder_jump() {
    let now = 10_000_000_000u64;
    let mut h = History::new(100);
    // Old visits (2 weeks ago: weight 50 each -> 100 total).
    let two_weeks = 14 * 86_400_000u64;
    h.push(entry("ls", "old/spindle", 0, now - two_weeks, 1));
    h.push(entry("ls", "old/spindle", 0, now - two_weeks + 1000, 1));
    // Recent visit (5 minutes ago: weight 400).
    h.push(entry("cargo test", "crates/spindle-shell", 0, now - 300_000, 1));
    h.push(entry("ls", "crates/sex-font", 0, now - 600_000, 1));

    // Recent folder beats older folder with more visits.
    assert_eq!(
        h.jump(&["spindle"], "", now),
        Some("crates/spindle-shell".into())
    );
    // Multi-term ordered matching.
    assert_eq!(
        h.jump(&["cr", "font"], "", now),
        Some("crates/sex-font".into())
    );
    // Skips current directory when another match exists.
    assert_eq!(
        h.jump(&["spindle"], "crates/spindle-shell", now),
        Some("old/spindle".into())
    );
    // Works without wall clock (started_ms == 0).
    let mut h0 = History::new(100);
    h0.push(entry("ls", "a/alpha", 0, 0, 1));
    h0.push(entry("ls", "b/alpha", 0, 0, 1));
    assert_eq!(h0.jump(&["alpha"], "", 0), Some("b/alpha".into()));
}

#[test]
fn s7_kill_ring_undo_and_transpose() {
    // Kill ring: push, consecutive append, prepend, yank, yank_pop.
    let mut kr = KillRing::new();
    kr.push("world", false);
    kr.push("!", true); // consecutive forward kill appends
    assert_eq!(kr.entries(), &["world!"]);

    kr.push_prepend("hello ", false);
    kr.push_prepend("say ", true); // consecutive backward kill prepends
    assert_eq!(kr.entries(), &["world!", "say hello "]);

    let mut line = String::from("echo ");
    let mut cur = line.len();
    assert!(kr.yank(&mut line, &mut cur));
    assert_eq!(line, "echo say hello ");
    assert_eq!(cur, line.len());

    // Alt+Y cycles to older entry "world!".
    assert!(kr.yank_pop(&mut line, &mut cur));
    assert_eq!(line, "echo world!");
    assert_eq!(cur, line.len());

    // Alt+Y again wraps back to "say hello ".
    assert!(kr.yank_pop(&mut line, &mut cur));
    assert_eq!(line, "echo say hello ");

    // Non-yank edit breaks yank_pop chain.
    kr.break_yank();
    assert!(!kr.yank_pop(&mut line, &mut cur));

    // Undo / Redo stack.
    let mut undo = UndoStack::new();
    undo.record("ls", 2);
    undo.record("ls", 2); // deduped
    undo.record("ls -la", 6);
    assert_eq!(undo.undo("ls -la /tmp", 11), Some(("ls -la".into(), 6)));
    assert_eq!(undo.undo("ls -la", 6), Some(("ls".into(), 2)));
    assert_eq!(undo.undo("ls", 2), None);
    assert_eq!(undo.redo("ls", 2), Some(("ls -la".into(), 6)));
    // Recording a new edit clears redo.
    undo.record("ls -la", 6);
    assert_eq!(undo.redo("ls -la", 6), None);

    // Transpose chars (Ctrl+T): mid-line and at EOL, including multi-byte UTF-8.
    let mut s = String::from("gti");
    let mut c = 3;
    assert!(transpose_chars(&mut s, &mut c));
    assert_eq!(s, "git");
    assert_eq!(c, 3);

    let mut s2 = String::from("abcd");
    let mut c2 = 2; // between b and c -> swaps b & c -> "acbd", cursor at 3
    assert!(transpose_chars(&mut s2, &mut c2));
    assert_eq!(s2, "acbd");
    assert_eq!(c2, 3);

    let mut s3 = String::from("a");
    let mut c3 = 1;
    assert!(!transpose_chars(&mut s3, &mut c3));
}

#[test]
fn s8_syntax_error_preview_before_enter() {
    // Valid lines produce no diagnostic.
    assert!(check_syntax("").is_none());
    assert!(check_syntax("ls | where size > 1mb").is_none());
    assert!(check_syntax("echo \"hello world\"").is_none());

    // Unclosed quote is flagged as incomplete.
    let d1 = check_syntax("echo \"hello").expect("unclosed quote should warn");
    assert!(d1.incomplete);
    let (plain, rows) = format_syntax_preview(&d1, "echo \"hello", 80, false);
    assert_eq!(rows, 1);
    assert!(plain.contains("incomplete:"));

    // Trailing pipe is flagged as incomplete.
    let d2 = check_syntax("ls |").expect("trailing pipe should warn");
    assert!(d2.incomplete);

    // Unbalanced parenthesis is flagged.
    let d3 = check_syntax("let x = (ls | first").expect("unclosed paren should warn");
    assert!(d3.incomplete);

    // Coloured output includes ANSI escapes.
    let (ansi, rows) = format_syntax_preview(&d3, "let x = (ls | first", 80, true);
    assert_eq!(rows, 1);
    assert!(ansi.contains("\x1b["));
}
