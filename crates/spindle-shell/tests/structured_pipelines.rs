// SPDX-License-Identifier: GPL-3.0-only
//! Host tests for first-class structured table pipeline verbs:
//! `where` (==, !=, >, >=, <, <=, contains), `sort-by [--desc]`, `select`,
//! `first [n]`, `last [n]`, `count`, and `to-json`.

mod common;
use common::*;
use spindle_shell::{Engine, ProcessInfo, Record, Value};

fn s(x: &str) -> Value {
    Value::string(x)
}

fn strs(xs: &[&str]) -> Value {
    Value::List(xs.iter().map(|x| s(x)).collect())
}

#[test]
fn where_supports_all_comparison_and_contains_operators() {
    // == and !=
    assert_eq!(val("open people.csv | where name == Ada | get age"), Value::List(vec![Value::Int(36)]));
    assert_eq!(val("open people.csv | where name != Ada | get name"), strs(&["Linus", "Grace"]));

    // >, >=, <, <= on integers and filesizes
    assert_eq!(val("open people.csv | where age > 36 | get name"), strs(&["Grace"]));
    assert_eq!(val("open people.csv | where age >= 36 | get name"), strs(&["Ada", "Grace"]));
    assert_eq!(val("open people.csv | where age < 36 | get name"), strs(&["Linus"]));
    assert_eq!(val("open people.csv | where age <= 36 | get name"), strs(&["Ada", "Linus"]));
    assert_eq!(val("ls | where size > 1000 | get name"), strs(&["archive.tar", "disk.img", "video.mkv"]));

    // contains on strings (columns of a table)
    assert_eq!(val("open people.csv | where city contains on | get name"), strs(&["Ada", "Grace"]));
    assert_eq!(val("ls | where name contains .t | get name"), strs(&["archive.tar", "config.toml", "notes.txt"]));
    assert_eq!(val("ls src | where name contains rs | get name"), strs(&["src/lib.rs", "src/main.rs"]));

    // contains on lists and records
    assert_eq!(val("open data.json | get tags | $in contains shell"), Value::Bool(true));
    assert_eq!(val("open data.json | get tags | $in contains missing"), Value::Bool(false));
    assert_eq!(val("open data.json | $in contains items"), Value::Bool(true));
    assert_eq!(val("open data.json | $in contains nope"), Value::Bool(false));
}

#[test]
fn sort_by_asc_and_desc_with_select_first_last_count() {
    // Ascending and descending (`--desc` and `-d`)
    assert_eq!(
        val("open people.csv | sort-by age | get name"),
        strs(&["Linus", "Ada", "Grace"])
    );
    assert_eq!(
        val("open people.csv | sort-by age --desc | get name"),
        strs(&["Grace", "Ada", "Linus"])
    );
    assert_eq!(
        val("open people.csv | sort-by age -d | get name"),
        strs(&["Grace", "Ada", "Linus"])
    );

    // select preserves requested column order
    let projected = val("open people.csv | sort-by age --desc | select city name | first");
    assert_eq!(
        projected,
        Value::Record(Record::new().with("city", s("Arlington")).with("name", s("Grace")))
    );

    // first [n] and last [n]
    assert_eq!(
        val("open people.csv | sort-by age --desc | first 2 | get name"),
        strs(&["Grace", "Ada"])
    );
    assert_eq!(
        val("open people.csv | sort-by age --desc | last 2 | get name"),
        strs(&["Ada", "Linus"])
    );
    assert_eq!(
        val("open people.csv | sort-by age --desc | last | get name"),
        s("Linus")
    );

    // count on tables, filtered tables, empty tables, and records
    assert_eq!(val("open people.csv | count"), Value::Int(3));
    assert_eq!(val("open people.csv | where age >= 30 | count"), Value::Int(2));
    assert_eq!(val("open people.csv | where age > 999 | count"), Value::Int(0));
    assert_eq!(val("open people.csv | first | count"), Value::Int(3));
    assert!(err("'hello' | count").contains("`count` counts rows"));
}

#[test]
fn multistage_pipeline_to_json_array_round_trip() {
    // End-to-end multi-stage structured pipeline with `to-json`.
    let json_val = val("ls | where size > 1000 | sort-by size --desc | select name size | first 3 | to-json");
    let Value::String(json_text) = json_val else {
        panic!("expected JSON string from to-json");
    };
    let expected = concat!(
        "[\n",
        "  {\n",
        "    \"name\": \"disk.img\",\n",
        "    \"size\": 3221225472\n",
        "  },\n",
        "  {\n",
        "    \"name\": \"video.mkv\",\n",
        "    \"size\": 734003200\n",
        "  },\n",
        "  {\n",
        "    \"name\": \"archive.tar\",\n",
        "    \"size\": 2500000\n",
        "  }\n",
        "]"
    );
    assert_eq!(json_text, expected);

    // Round-trip through `from json` and verify structured rows.
    assert_eq!(
        val("ls | where size > 1000 | sort-by size --desc | select name size | first 3 | to-json | from json | get name"),
        strs(&["disk.img", "video.mkv", "archive.tar"])
    );

    // Compact `--raw` JSON output and `last 2`.
    let raw = val("ls | where size > 1000 | sort-by size --desc | select name size | last 2 | to-json --raw");
    assert_eq!(
        raw,
        s(r#"[{"name":"video.mkv","size":734003200},{"name":"archive.tar","size":2500000}]"#)
    );

    // Empty filtered table still serializes cleanly as `[]`.
    assert_eq!(
        val("ls | where size > 999999999999 | select name size | first 3 | to-json"),
        s("[]")
    );
}

#[test]
fn multistage_pipeline_over_processes_table() {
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

    let out = run(
        &mut e,
        &mut h,
        "ps | where state == running and name contains il | sort-by mem --desc | select pid name | first 2 | to-json --raw",
    );
    assert!(out.error.is_none(), "unexpected error: {}", out.text);
    assert_eq!(
        out.value,
        s(r#"[{"pid":25,"name":"quil"},{"pid":7,"name":"silk-shell"}]"#)
    );

    let cnt = run(&mut e, &mut h, "ps | where state == running | count");
    assert!(cnt.error.is_none(), "unexpected error: {}", cnt.text);
    assert_eq!(cnt.value, Value::Int(3));
}
