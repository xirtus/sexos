// SPDX-License-Identifier: GPL-3.0-only
//! Host tests for advanced structured pipeline verbs:
//! `skip <n>`, `reverse`, `uniq` (unique + `--consecutive` + `--count`),
//! `group-by <col>` (`{ key, count, items }` records), and
//! `math <sum|avg|min|max> [col]`.

mod common;
use common::*;
use spindle_shell::{Engine, ProcessInfo, Record, Value};

fn s(x: &str) -> Value {
    Value::string(x)
}

fn strs(xs: &[&str]) -> Value {
    Value::List(xs.iter().map(|x| s(x)).collect())
}

fn ints(xs: &[i64]) -> Value {
    Value::List(xs.iter().map(|x| Value::Int(*x)).collect())
}

#[test]
fn skip_and_reverse_on_lists_and_tables() {
    // Lists
    assert_eq!(val("seq 1 5 | skip 0"), ints(&[1, 2, 3, 4, 5]));
    assert_eq!(val("seq 1 5 | skip 2"), ints(&[3, 4, 5]));
    assert_eq!(val("seq 1 5 | skip 5"), Value::List(vec![]));
    assert_eq!(val("seq 1 5 | skip 99"), Value::List(vec![]));
    assert_eq!(val("seq 1 5 | reverse"), ints(&[5, 4, 3, 2, 1]));
    assert_eq!(val("seq 1 5 | reverse | skip 2 | reverse"), ints(&[1, 2, 3]));

    // Tables
    assert_eq!(
        val("open people.csv | sort-by age | skip 1 | get name"),
        strs(&["Ada", "Grace"])
    );
    assert_eq!(
        val("open people.csv | sort-by age | reverse | get name"),
        strs(&["Grace", "Ada", "Linus"])
    );
    assert_eq!(
        val("open people.csv | reverse | reverse | get name"),
        strs(&["Ada", "Linus", "Grace"])
    );

    // Errors
    assert!(err("seq 5 | skip -1").contains("expected a count"));
    assert!(err("seq 5 | skip").contains("needs how many rows"));
}

#[test]
fn uniq_supports_unique_consecutive_and_count() {
    // Global unique (preserves first-seen order)
    assert_eq!(val("[a b a c b a] | uniq"), strs(&["a", "b", "c"]));
    assert_eq!(val("[] | uniq"), Value::List(vec![]));

    // Consecutive-only deduplication (--consecutive / -a)
    assert_eq!(
        val("[a a b b b a c c] | uniq --consecutive"),
        strs(&["a", "b", "a", "c"])
    );
    assert_eq!(
        val("[a a b b b a c c] | uniq -a"),
        strs(&["a", "b", "a", "c"])
    );

    // Count mode (--count / -c)
    assert_eq!(
        val("[a b a c b a] | uniq --count"),
        Value::List(vec![
            Value::Record(Record::new().with("value", s("a")).with("count", Value::Int(3))),
            Value::Record(Record::new().with("value", s("b")).with("count", Value::Int(2))),
            Value::Record(Record::new().with("value", s("c")).with("count", Value::Int(1))),
        ])
    );

    // Consecutive + count run-length encoding
    assert_eq!(
        val("[x x y x] | uniq --consecutive --count"),
        Value::List(vec![
            Value::Record(Record::new().with("value", s("x")).with("count", Value::Int(2))),
            Value::Record(Record::new().with("value", s("y")).with("count", Value::Int(1))),
            Value::Record(Record::new().with("value", s("x")).with("count", Value::Int(1))),
        ])
    );

    // Deduplicating table rows
    assert_eq!(
        val("ls | select type | uniq | get type"),
        strs(&["file", "dir"])
    );
}

#[test]
fn group_by_emits_key_count_items_records() {
    let grouped = val("ls | group-by type");
    assert_eq!(
        val("ls | group-by type | columns"),
        strs(&["key", "count", "items"])
    );
    assert_eq!(
        val("ls | group-by type | select key count"),
        Value::List(vec![
            Value::Record(Record::new().with("key", s("file")).with("count", Value::Int(7))),
            Value::Record(Record::new().with("key", s("dir")).with("count", Value::Int(2))),
        ])
    );

    // Inspecting grouped `items` preserves full row records
    assert_eq!(
        val("ls | group-by type | where key == dir | get 0.items | get name"),
        strs(&["docs", "src"])
    );

    // Composes directly with sort-by and select
    assert_eq!(
        val("ls | group-by type | sort-by count | get key"),
        strs(&["dir", "file"])
    );

    // Verify full record structure on `grouped`
    let Value::List(rows) = grouped else {
        panic!("expected table from group-by");
    };
    assert_eq!(rows.len(), 2);
    let Value::Record(first) = &rows[0] else {
        panic!("expected record row");
    };
    assert_eq!(first.get("key"), Some(&s("file")));
    assert_eq!(first.get("count"), Some(&Value::Int(7)));
    assert!(matches!(first.get("items"), Some(Value::List(items)) if items.len() == 7));

    // Empty input yields empty table
    assert_eq!(val("ls | where size > 999999999999 | group-by type"), Value::List(vec![]));

    // Missing column reports helpful error
    assert!(err("ls | group-by typ").contains("did you mean `type`?"));
}

#[test]
fn math_aggregations_over_lists_and_table_columns() {
    // Lists of ints, floats, filesizes, durations
    assert_eq!(val("seq 1 10 | math sum"), Value::Int(55));
    assert_eq!(val("seq 1 5 | math avg"), Value::Int(3));
    assert_eq!(val("[1 2 3 4] | math avg"), Value::Float(2.5));
    assert_eq!(val("[10 2 8 4] | math min"), Value::Int(2));
    assert_eq!(val("[10 2 8 4] | math max"), Value::Int(10));
    assert_eq!(val("[100ms 300ms 500ms] | math avg"), Value::Duration(300_000_000));

    // Table column aggregation: `math <op> <col>`
    assert_eq!(val("open people.csv | math sum age"), Value::Int(109));
    assert_eq!(val("open people.csv | math min age"), Value::Int(28));
    assert_eq!(val("open people.csv | math max age"), Value::Int(45));
    let avg_age = val("open people.csv | math avg age");
    match avg_age {
        Value::Float(f) => assert!((f - (109.0 / 3.0)).abs() < 1e-9),
        other => panic!("expected Float, got {:?}", other),
    }

    // Filesize column aggregation on `ls`
    assert_eq!(val("ls src | math sum size"), Value::Filesize(26));
    assert_eq!(val("ls | math max size"), Value::Filesize(3_221_225_472));
    assert_eq!(val("ls | math min size"), Value::Filesize(0));
    assert_eq!(val("ls src | math avg size"), Value::Filesize(8));

    // Table without column still aggregates all compatible columns into a record
    assert_eq!(
        val("open people.csv | math sum"),
        Value::Record(Record::new().with("age", Value::Int(109)))
    );
    assert_eq!(val("open people.csv | math max | get age"), Value::Int(45));

    // Multi-stage pipeline combining `group-by`, `skip`, `reverse`, and `math`
    let mut e = Engine::new();
    let mut h = host();
    h.processes.push(ProcessInfo {
        pid: 12,
        name: "spindle".into(),
        state: "running".into(),
        memory: Some(4 << 20),
    });
    h.processes.push(ProcessInfo {
        pid: 19,
        name: "sexfiles".into(),
        state: "sleeping".into(),
        memory: Some(24 << 20),
    });
    h.processes.push(ProcessInfo {
        pid: 25,
        name: "quil".into(),
        state: "running".into(),
        memory: Some(48 << 20),
    });

    let total_running_mem = run(&mut e, &mut h, "ps | where state == running | math sum mem");
    assert!(total_running_mem.error.is_none(), "{}", total_running_mem.text);
    assert_eq!(
        total_running_mem.value,
        Value::Filesize((12 << 20) + (4 << 20) + (48 << 20))
    );

    let grouped_counts = run(
        &mut e,
        &mut h,
        "ps | group-by state | sort-by count --desc | math sum count",
    );
    assert!(grouped_counts.error.is_none(), "{}", grouped_counts.text);
    assert_eq!(grouped_counts.value, Value::Int(4));

    // Errors: unknown column and non-numeric column
    assert!(err("open people.csv | math sum agee").contains("did you mean `age`?"));
    assert!(err("open people.csv | math sum name").contains("can't add up"));
    assert!(err("[] | math avg").contains("no values to average"));
    assert_eq!(val("[] | math sum"), Value::Int(0));
}
