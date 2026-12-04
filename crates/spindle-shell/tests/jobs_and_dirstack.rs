// SPDX-License-Identifier: GPL-3.0-only
//! Host tests for `JobTable`, `DirStack`, background job control (`jobs`, `fg`, `bg`, `kill`),
//! and directory stack built-ins (`pushd`, `popd`, `dirs`, `cd -`).

mod common;
use common::*;
use spindle_shell::{DirStack, Engine, ExternalResult, JobState, JobTable, Step, Value};

fn s(x: &str) -> Value {
    Value::string(x)
}

fn strs(xs: &[&str]) -> Value {
    Value::List(xs.iter().map(|x| s(x)).collect())
}

#[test]
fn job_table_lifecycle_transitions_and_pruning() {
    let mut table = JobTable::new();
    assert!(table.is_empty());
    assert_eq!(table.most_recent_active(), None);
    assert_eq!(table.most_recent_stopped(), None);

    let j1 = table.add("greet slow");
    let j2 = table.add("upper");
    assert_eq!((j1, j2), (1, 2));
    assert_eq!(table.active_count(), 2);
    assert_eq!(table.most_recent_active(), Some(2));

    // Stop job 1 and verify most_recent_stopped picks it.
    table.stop(j1).unwrap();
    assert_eq!(table.get(j1).unwrap().state, JobState::Stopped);
    assert_eq!(table.most_recent_stopped(), Some(j1));

    // Resume job 1 in background.
    table.resume_bg(j1).unwrap();
    assert_eq!(table.get(j1).unwrap().state, JobState::Running);
    assert_eq!(table.most_recent_stopped(), None);

    // Stop job 2, then bring to foreground -> transitions to Running.
    table.stop(j2).unwrap();
    table.foreground(j2).unwrap();
    assert_eq!(table.get(j2).unwrap().state, JobState::Running);

    // Complete job 1 cleanly, kill job 2 -> Done(-9).
    table.complete(j1, 0).unwrap();
    table.kill(j2).unwrap();
    assert_eq!(table.get(j1).unwrap().state, JobState::Done(0));
    assert_eq!(table.get(j2).unwrap().state, JobState::Done(-9));
    assert_eq!(table.active_count(), 0);
    assert!(table.resume_bg(j1).is_err());
    assert!(table.foreground(j2).is_err());
    assert!(table.kill(99).is_err());

    // Structured records and pruning.
    let recs = table.to_records();
    assert_eq!(recs.len(), 2);
    let pruned = table.prune_done();
    assert_eq!(pruned.len(), 2);
    assert!(table.is_empty());
}

#[test]
fn bg_fg_jobs_and_kill_builtins_end_to_end() {
    let mut e = Engine::new();
    let mut h = host();

    // No jobs yet -> bare `bg` fails cleanly.
    let o = run(&mut e, &mut h, "bg");
    assert!(o.error.is_some());
    assert!(o.text.contains("no background jobs"), "{}", o.text);

    // Spawn two background jobs.
    assert_eq!(run(&mut e, &mut h, "greet one &").value, Value::Int(1));
    assert_eq!(run(&mut e, &mut h, "greet two &").value, Value::Int(2));

    // Stop both jobs (simulating Ctrl+Z).
    h.stop_job(1).unwrap();
    h.stop_job(2).unwrap();

    // Structured `jobs` pipeline shows both stopped.
    let stopped_count = run(&mut e, &mut h, "jobs | where state == stopped | count");
    assert!(stopped_count.error.is_none(), "{}", stopped_count.text);
    assert_eq!(stopped_count.value, Value::Int(2));

    // Bare `bg` resumes the newest stopped job (job 2).
    let o = run(&mut e, &mut h, "bg");
    assert!(o.error.is_none(), "{}", o.text);
    assert_eq!(o.value, s("[2] greet two &"));
    assert_eq!(h.jobs[1].state, JobState::Running);
    assert_eq!(h.backgrounded, vec![2]);

    // Explicit `bg %1` resumes job 1.
    let o = run(&mut e, &mut h, "bg %1");
    assert!(o.error.is_none(), "{}", o.text);
    assert_eq!(o.value, s("[1] greet one &"));
    assert_eq!(h.jobs[0].state, JobState::Running);
    assert_eq!(h.backgrounded, vec![2, 1]);

    // Stop job 1 again, then `fg 1` transitions it to Running and yields Step::WaitJob.
    h.stop_job(1).unwrap();
    let Step::WaitJob { job, capture, .. } = e.run("fg 1", &mut h, 80) else {
        panic!("expected Step::WaitJob");
    };
    assert_eq!((job, capture), (1, false));
    assert_eq!(h.jobs[0].state, JobState::Running);
    let Step::Done(done) = e.resume(ExternalResult { output: Vec::new(), exit_code: 0 }, &mut h) else {
        panic!("expected Step::Done");
    };
    assert!(done.error.is_none());

    // Kill job 2 with `%2`, then `bg 2` rejects already-ended job.
    let o = run(&mut e, &mut h, "kill %2");
    assert!(o.error.is_none(), "{}", o.text);
    assert_eq!(h.jobs[1].state, JobState::Done(-9));

    let o = run(&mut e, &mut h, "bg 2");
    assert!(o.error.is_some());
    assert!(o.text.contains("it has already ended"), "{}", o.text);
}

#[test]
fn dirstack_unit_push_pop_and_entries_order() {
    let mut ds = DirStack::new();
    assert!(ds.is_empty());
    assert_eq!(ds.prev_dir(), None);
    assert_eq!(ds.entries("/home"), vec!["/home"]);

    ds.push("/home".into());
    ds.push("/home/src".into());
    assert_eq!(ds.len(), 2);
    assert_eq!(ds.top(), Some("/home/src"));
    assert_eq!(ds.entries("/home/docs"), vec!["/home/docs", "/home/src", "/home"]);

    assert_eq!(ds.pop("/home/docs".into()), Some("/home/src".into()));
    assert_eq!(ds.prev_dir(), Some("/home/docs"));
    assert_eq!(ds.pop("/home/src".into()), Some("/home".into()));
    assert_eq!(ds.pop("/home".into()), None);
}

#[test]
fn cd_minus_toggles_previous_directory() {
    let mut e = Engine::new();
    let mut h = host();

    // `cd -` before any `cd` fails cleanly.
    let o = run(&mut e, &mut h, "cd -");
    assert!(o.error.is_some());
    assert!(o.text.contains("no previous folder"), "{}", o.text);

    // Navigate to src, then toggle back and forth with `cd -`.
    assert!(run(&mut e, &mut h, "cd src").error.is_none());
    assert_eq!(h.cwd, "/home/src");

    let o = run(&mut e, &mut h, "cd -");
    assert!(o.error.is_none(), "{}", o.text);
    assert_eq!(o.value, s("/home"));
    assert_eq!(h.cwd, "/home");

    let o = run(&mut e, &mut h, "cd -");
    assert!(o.error.is_none(), "{}", o.text);
    assert_eq!(o.value, s("/home/src"));
    assert_eq!(h.cwd, "/home/src");
}

#[test]
fn pushd_popd_and_dirs_builtins() {
    let mut e = Engine::new();
    let mut h = host();

    // Initial `dirs` shows only cwd.
    assert_eq!(run(&mut e, &mut h, "dirs").value, strs(&["/home"]));

    // `popd` on empty stack errors cleanly.
    let o = run(&mut e, &mut h, "popd");
    assert!(o.error.is_some());
    assert!(o.text.contains("directory stack is empty"), "{}", o.text);

    // `pushd` twice and check stack order.
    let o = run(&mut e, &mut h, "pushd src");
    assert!(o.error.is_none(), "{}", o.text);
    assert_eq!(o.value, strs(&["/home/src", "/home"]));
    assert_eq!(h.cwd, "/home/src");

    let o = run(&mut e, &mut h, "pushd /home/docs");
    assert!(o.error.is_none(), "{}", o.text);
    assert_eq!(o.value, strs(&["/home/docs", "/home/src", "/home"]));
    assert_eq!(h.cwd, "/home/docs");

    // `dirs` works inside structured pipelines.
    assert_eq!(run(&mut e, &mut h, "dirs | length").value, Value::Int(3));

    // Bare `pushd` swaps current dir with top of stack.
    let o = run(&mut e, &mut h, "pushd");
    assert!(o.error.is_none(), "{}", o.text);
    assert_eq!(o.value, strs(&["/home/src", "/home/docs", "/home"]));
    assert_eq!(h.cwd, "/home/src");

    // Failed `pushd` (file or missing) leaves cwd and stack intact.
    let o = run(&mut e, &mut h, "pushd /home/notes.txt");
    assert!(o.error.is_some());
    assert_eq!(h.cwd, "/home/src");
    assert_eq!(run(&mut e, &mut h, "dirs").value, strs(&["/home/src", "/home/docs", "/home"]));

    // `popd` unwinds stack in LIFO order.
    let o = run(&mut e, &mut h, "popd");
    assert!(o.error.is_none(), "{}", o.text);
    assert_eq!(o.value, strs(&["/home/docs", "/home"]));
    assert_eq!(h.cwd, "/home/docs");

    // `dirs -c` clears saved stack entries.
    let o = run(&mut e, &mut h, "dirs -c");
    assert!(o.error.is_none(), "{}", o.text);
    assert_eq!(o.value, strs(&["/home/docs"]));
    assert!(e.dir_stack().is_empty());
}
