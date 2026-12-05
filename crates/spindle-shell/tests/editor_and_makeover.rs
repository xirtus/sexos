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
    check_syntax, cursor_row_col, expand_abbr_at_cursor, format_duration, format_right_prompt,
    format_syntax_preview, format_transient_prompt, insert_newline, needs_continuation,
    transpose_chars, EditMode, KillRing, UndoStack, ViAction, ViEditor, ViState,
};
use spindle_shell::history::{self, Entry, Filter, History, NOT_FOUND};
use spindle_shell::{
    help_flags_to_completions, parse_help_flags, CompletionKind, Engine, MemHost, Step, Value,
};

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

#[test]
fn s9_vi_mode_motions_operators_undo_and_paste() {
    let mut vi = ViEditor::new(EditMode::Vi);
    let mut kr = KillRing::new();
    let mut undo = UndoStack::new();
    assert_eq!(vi.state, ViState::Insert);
    assert_eq!(vi.state.badge(), "[I]");

    let mut line = String::from("echo hello world");
    let mut cur = line.len();

    // In Insert mode, printable chars pass through.
    assert_eq!(
        vi.handle_char('a', &mut line, &mut cur, &mut kr, &mut undo),
        ViAction::PassThrough
    );

    // Esc enters Normal mode and backs cursor up onto last char ('d').
    assert_eq!(vi.handle_escape(&line, &mut cur), ViAction::Redraw);
    assert_eq!(vi.state, ViState::Normal);
    assert_eq!(vi.state.badge(), "[N]");
    assert_eq!(cur, line.len() - 1);

    // 0 / $ / h / l / w / b / e motions.
    assert_eq!(vi.handle_char('0', &mut line, &mut cur, &mut kr, &mut undo), ViAction::Redraw);
    assert_eq!(cur, 0);
    assert_eq!(vi.handle_char('w', &mut line, &mut cur, &mut kr, &mut undo), ViAction::Redraw);
    assert_eq!(cur, 5); // "hello"
    assert_eq!(vi.handle_char('e', &mut line, &mut cur, &mut kr, &mut undo), ViAction::Redraw);
    assert_eq!(cur, 9); // 'o' of "hello"
    assert_eq!(vi.handle_char('b', &mut line, &mut cur, &mut kr, &mut undo), ViAction::Redraw);
    assert_eq!(cur, 5);
    assert_eq!(vi.handle_char('l', &mut line, &mut cur, &mut kr, &mut undo), ViAction::Redraw);
    assert_eq!(cur, 6);
    assert_eq!(vi.handle_char('h', &mut line, &mut cur, &mut kr, &mut undo), ViAction::Redraw);
    assert_eq!(cur, 5);
    assert_eq!(vi.handle_char('$', &mut line, &mut cur, &mut kr, &mut undo), ViAction::Redraw);
    assert_eq!(cur, line.len() - 1);

    // j / k navigate history.
    assert_eq!(vi.handle_char('k', &mut line, &mut cur, &mut kr, &mut undo), ViAction::HistoryPrev);
    assert_eq!(vi.handle_char('j', &mut line, &mut cur, &mut kr, &mut undo), ViAction::HistoryNext);

    // x deletes char under cursor, p pastes it back after cursor.
    vi.handle_char('0', &mut line, &mut cur, &mut kr, &mut undo);
    vi.handle_char('x', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(line, "cho hello world");
    vi.handle_char('u', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(line, "echo hello world");

    // dw deletes word + trailing space, p pastes after cursor.
    vi.handle_char('0', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(vi.handle_char('d', &mut line, &mut cur, &mut kr, &mut undo), ViAction::None);
    assert_eq!(vi.handle_char('w', &mut line, &mut cur, &mut kr, &mut undo), ViAction::Redraw);
    assert_eq!(line, "hello world");
    assert_eq!(cur, 0);
    vi.handle_char('$', &mut line, &mut cur, &mut kr, &mut undo);
    vi.handle_char('p', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(line, "hello worldecho ");

    // Undo back to "hello world", test D (delete to EOL) and C (change to EOL).
    vi.handle_char('u', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(line, "hello world");
    vi.handle_char('0', &mut line, &mut cur, &mut kr, &mut undo);
    vi.handle_char('w', &mut line, &mut cur, &mut kr, &mut undo); // at 'w'
    vi.handle_char('D', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(line, "hello ");

    // cw deletes word and enters Insert mode.
    vi.handle_char('0', &mut line, &mut cur, &mut kr, &mut undo);
    vi.handle_char('c', &mut line, &mut cur, &mut kr, &mut undo);
    vi.handle_char('w', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(line, " ");
    assert_eq!(vi.state, ViState::Insert);

    // Esc -> dd clears entire line.
    vi.handle_escape(&line, &mut cur);
    line = String::from("  cargo test");
    cur = 4;
    vi.handle_char('I', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(cur, 2); // first non-whitespace
    assert_eq!(vi.state, ViState::Insert);
    vi.handle_escape(&line, &mut cur);
    vi.handle_char('A', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(cur, line.len());
    assert_eq!(vi.state, ViState::Insert);
    vi.handle_escape(&line, &mut cur);
    vi.handle_char('0', &mut line, &mut cur, &mut kr, &mut undo);
    vi.handle_char('a', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(cur, 1);
    assert_eq!(vi.state, ViState::Insert);
    vi.handle_escape(&line, &mut cur);
    vi.handle_char('C', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(line, "");
    assert_eq!(vi.state, ViState::Insert);

    line = String::from("rm -rf /tmp/foo");
    cur = 3;
    vi.handle_escape(&line, &mut cur);
    vi.handle_char('d', &mut line, &mut cur, &mut kr, &mut undo);
    vi.handle_char('d', &mut line, &mut cur, &mut kr, &mut undo);
    assert_eq!(line, "");
    assert_eq!(cur, 0);
    assert_eq!(vi.handle_enter(), ViAction::Submit);
    assert_eq!(vi.state, ViState::Insert);
}

#[test]
fn s10_multiline_continuation_and_newline_insertion() {
    // Complete lines do not need continuation.
    assert!(!needs_continuation(""));
    assert!(!needs_continuation("ls | where size > 1mb"));
    assert!(!needs_continuation("echo \"hello world\""));
    assert!(!needs_continuation("let x = [1 2 3]"));
    assert!(!needs_continuation("echo \"|\" # trailing comment with ("));

    // Unclosed quotes, brackets, braces, parens, trailing pipe, trailing backslash.
    assert!(needs_continuation("echo \"unclosed"));
    assert!(needs_continuation("echo 'unclosed"));
    assert!(needs_continuation("ls |"));
    assert!(needs_continuation("ls |   "));
    assert!(needs_continuation("let x = (ls | first"));
    assert!(needs_continuation("let xs = [1 2"));
    assert!(needs_continuation("let rec = {a: 1"));
    assert!(needs_continuation("echo foo \\"));

    // Escaped quote inside double quotes does not close it.
    assert!(needs_continuation("echo \"hello \\\""));
    assert!(!needs_continuation("echo \"hello \\\"\""));

    // Alt+Enter inserts literal newline and advances cursor.
    let mut buf = String::from("ls |where size > 1mb");
    let mut cur = 4;
    insert_newline(&mut buf, &mut cur);
    assert_eq!(buf, "ls |\nwhere size > 1mb");
    assert_eq!(cur, 5);

    // Visual cursor row/col across multi-line buffer.
    let (r, c) = cursor_row_col(&buf, cur, 10, 6, 80);
    assert_eq!((r, c), (1, 6));
    let (r2, c2) = cursor_row_col(&buf, buf.len(), 10, 6, 80);
    assert_eq!((r2, c2), (1, 6 + "where size > 1mb".len()));
}

#[test]
fn s11_right_prompt_and_transient_prompt() {
    assert_eq!(format_duration(0), "0ms");
    assert_eq!(format_duration(142), "142ms");
    assert_eq!(format_duration(3_250), "3.2s");
    assert_eq!(format_duration(65_000), "1m05s");

    // Plain right prompt aligns flush to cols = 60.
    let rp = format_right_prompt(Some(142), 0, 60, 20, false);
    assert!(rp.ends_with("142ms ✓"));
    assert_eq!(20 + spindle_shell::width::str_width(&rp), 60);

    // Non-zero exit code shows exit badge.
    let rp_err = format_right_prompt(Some(3_200), 2, 60, 20, false);
    assert!(rp_err.ends_with("3.2s ✗ 2"));
    assert_eq!(20 + spindle_shell::width::str_width(&rp_err), 60);

    // Narrow terminal hides right prompt cleanly.
    assert!(format_right_prompt(Some(142), 0, 24, 20, false).is_empty());

    // Coloured right prompt includes ANSI escapes.
    let rp_col = format_right_prompt(Some(142), 0, 60, 20, true);
    assert!(rp_col.contains("\x1b["));

    // Transient prompt collapses to `> <command>`.
    assert_eq!(format_transient_prompt("ls -la", false), "> ls -la");
    let tp_col = format_transient_prompt("ls -la", true);
    assert!(tp_col.contains(">\x1b[0m ls -la"));
}

#[test]
fn s12_help_flag_description_parser_and_completion() {
    let help = "\
Usage: rg [OPTIONS] PATTERN [PATH ...]

Options:
  -i, --ignore-case          Case insensitive search
  -n, --line-number          Show line numbers
  --color <WHEN>             Controls when to use color
  -o, --output=FILE          Write output to FILE
  --help / -h                Print help information
  -v                         Invert matching
";
    let flags = parse_help_flags(help);
    assert_eq!(flags.len(), 6);
    assert_eq!(flags[0].short, Some('i'));
    assert_eq!(flags[0].long.as_deref(), Some("ignore-case"));
    assert_eq!(flags[0].description, "Case insensitive search");

    assert_eq!(flags[2].long.as_deref(), Some("color"));
    assert_eq!(flags[2].value_hint.as_deref(), Some("<WHEN>"));
    assert_eq!(flags[2].description, "Controls when to use color");

    assert_eq!(flags[3].short, Some('o'));
    assert_eq!(flags[3].long.as_deref(), Some("output"));
    assert_eq!(flags[3].value_hint.as_deref(), Some("FILE"));

    assert_eq!(flags[4].short, Some('h'));
    assert_eq!(flags[4].long.as_deref(), Some("help"));

    assert_eq!(flags[5].short, Some('v'));
    assert_eq!(flags[5].long, None);
    assert_eq!(flags[5].description, "Invert matching");

    // Convert to completion candidates.
    let cands = help_flags_to_completions(&flags, "--ig", 3..7);
    assert_eq!(cands.len(), 1);
    assert_eq!(cands[0].text, "--ignore-case");
    assert_eq!(cands[0].kind, CompletionKind::Flag);
    assert_eq!(cands[0].description, "Case insensitive search");

    // Register into Engine and verify Tab completion for external command flags.
    let mut engine = Engine::new();
    let host = MemHost::new();
    assert_eq!(engine.register_help_flags("rg", help), 6);
    let hits = engine.complete("rg --co", 7, &host);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].text, "--color");
    assert!(hits[0].description.contains("Controls when to use color"));
}

#[test]
fn s13_spindle_rc_startup_config() {
    let mut engine = Engine::new();
    engine.color = false;
    let mut host = MemHost::new();

    let rc = "\
# Spindle startup configuration
alias ll = 'ls -la'
abbr gs = 'git status'
let greeting = \"hello spindle\"
set edit-mode = vi
set transient-prompt = true
set theme = nord

# Invalid line should be reported without aborting earlier/later lines
unknown_cmd foo
let answer = 42
";
    let report = engine.load_rc(rc, &mut host);
    assert_eq!(report.applied, 7);
    assert_eq!(report.errors.len(), 1);
    assert_eq!(report.errors[0].0, 10);

    assert_eq!(engine.aliases().get("ll").map(String::as_str), Some("ls -la"));
    assert_eq!(engine.abbrs().get("gs").map(String::as_str), Some("git status"));
    assert_eq!(engine.var("greeting"), Some(&Value::String("hello spindle".into())));
    assert_eq!(engine.var("answer"), Some(&Value::Int(42)));
    assert_eq!(engine.edit_mode, EditMode::Vi);
    assert!(engine.transient_prompt);
    assert_eq!(engine.theme_name, "nord");

    // Interactive `set` lists settings and can toggle back to emacs.
    let (out, code) = run_line(&mut engine, &mut host, "set");
    assert_eq!(code, 0);
    assert!(out.contains("edit-mode = vi"));
    assert!(out.contains("transient-prompt = true"));

    let (_, code) = run_line(&mut engine, &mut host, "set edit-mode = emacs");
    assert_eq!(code, 0);
    assert_eq!(engine.edit_mode, EditMode::Emacs);
}
