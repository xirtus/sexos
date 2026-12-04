// SPDX-License-Identifier: GPL-3.0-only
//! Host tests for RFC 4180 `to-csv` / `from-csv` and GitHub-flavored Markdown
//! `to-md-table` structured formatters.

mod common;
use common::*;
use spindle_shell::{formats, Record, Value};

fn s(x: &str) -> Value {
    Value::string(x)
}

#[test]
fn csv_rfc4180_quoted_commas_escaped_quotes_and_newlines() {
    let csv = "name,quote,age,score,active\r\n\
               \"Lovelace, Ada\",\"She said \"\"hello, world\"\"\",36,99.5,true\r\n\
               \"Hopper, Grace\",\"line1\nline2\",85,-1.25e2,false\r\n";

    let parsed = formats::from_csv(csv, ',', true).expect("valid RFC 4180 CSV");
    let Value::List(rows) = &parsed else {
        panic!("expected table, got {:?}", parsed);
    };
    assert_eq!(rows.len(), 2);

    let Value::Record(r0) = &rows[0] else { panic!() };
    assert_eq!(r0.get("name"), Some(&s("Lovelace, Ada")));
    assert_eq!(r0.get("quote"), Some(&s("She said \"hello, world\"")));
    assert_eq!(r0.get("age"), Some(&Value::Int(36)));
    assert_eq!(r0.get("score"), Some(&Value::Float(99.5)));
    assert_eq!(r0.get("active"), Some(&Value::Bool(true)));

    let Value::Record(r1) = &rows[1] else { panic!() };
    assert_eq!(r1.get("name"), Some(&s("Hopper, Grace")));
    assert_eq!(r1.get("quote"), Some(&s("line1\nline2")));
    assert_eq!(r1.get("age"), Some(&Value::Int(85)));
    assert_eq!(r1.get("score"), Some(&Value::Float(-125.0)));
    assert_eq!(r1.get("active"), Some(&Value::Bool(false)));

    // Round-trip through to_csv and back to from_csv preserves every field and type.
    let serialized = formats::to_csv(&parsed, ',').expect("serialize CSV");
    assert!(serialized.contains("\"Lovelace, Ada\""));
    assert!(serialized.contains("\"She said \"\"hello, world\"\"\""));
    assert!(serialized.contains("\"line1\nline2\""));

    let reparsed = formats::from_csv(&serialized, ',', true).expect("reparse CSV");
    assert_eq!(reparsed, parsed);
}

#[test]
fn csv_pipeline_verbs_and_flags() {
    // Pipeline round-trip with hyphenated `to-csv` and `from-csv`.
    assert_eq!(
        val("open people.csv | to-csv | from-csv | get name"),
        Value::List(vec![s("Ada"), s("Linus"), s("Grace")])
    );
    assert_eq!(
        val("open people.csv | to-csv | from-csv | get age"),
        Value::List(vec![Value::Int(36), Value::Int(28), Value::Int(45)])
    );

    // Custom separator `-s` on both `to-csv` and `from-csv`.
    let semi = val("open people.csv | first 2 | to-csv -s ';'");
    assert_eq!(
        semi,
        s("name;age;city\nAda;36;London\nLinus;28;Helsinki, FI\n")
    );
    assert_eq!(
        val("open people.csv | first 2 | to-csv -s ';' | from-csv -s ';' | get age"),
        Value::List(vec![Value::Int(36), Value::Int(28)])
    );

    // `--noheaders` / `-n` generates column0, column1, ...
    assert_eq!(
        val("'10,3.5,yes\n-20,0.25,no' | from-csv -n | get column0"),
        Value::List(vec![Value::Int(10), Value::Int(-20)])
    );
    assert_eq!(
        val("'10,3.5,yes\n-20,0.25,no' | from-csv -n | get column1"),
        Value::List(vec![Value::Float(3.5), Value::Float(0.25)])
    );
}

#[test]
fn csv_rejects_malformed_quoting_and_bad_inputs() {
    // Unclosed quoted field.
    assert!(formats::from_csv("a,b\n\"unclosed,1", ',', true).is_err());
    // Stray text after closing quote.
    assert!(formats::from_csv("a,b\n\"ok\"stray,1", ',', true).is_err());
    // Non-table scalar cannot be serialized to CSV.
    assert!(err("42 | to-csv").contains("can't write a int as CSV"));
}

#[test]
fn to_md_table_aligns_columns_and_numeric_alignment() {
    let md = val("open people.csv | to-md-table");
    let expected = "\
| name  | age | city         |
| ----- | --: | ------------ |
| Ada   |  36 | London       |
| Linus |  28 | Helsinki, FI |
| Grace |  45 | Arlington    |
";
    assert_eq!(md, s(expected));

    // Space-separated alias `to md-table` produces identical output.
    assert_eq!(val("open people.csv | to md-table"), s(expected));
}

#[test]
fn to_md_table_escapes_pipes_newlines_and_handles_edge_cases() {
    let table = Value::List(vec![
        Value::Record(
            Record::new()
                .with("expr", s("a | b"))
                .with("note", s("line1\nline2"))
                .with("count", Value::Int(7)),
        ),
        Value::Record(
            Record::new()
                .with("expr", s("c"))
                .with("note", Value::Nothing)
                .with("count", Value::Int(12345)),
        ),
    ]);

    let md = formats::to_md_table(&table).expect("markdown table");
    let expected = "\
| expr   | note           | count |
| ------ | -------------- | ----: |
| a \\| b | line1<br>line2 |     7 |
| c      |                | 12345 |
";
    assert_eq!(md, expected);

    // Single record formats as a 1-row table.
    let rec_md = val("{lang: Rust, year: 2015} | to-md-table");
    assert_eq!(
        rec_md,
        s("| lang | year |\n| ---- | ---: |\n| Rust | 2015 |\n")
    );

    // Scalar list formats as a single `value` column.
    let list_md = val("[1 20 300] | to-md-table");
    assert_eq!(
        list_md,
        s("| value |\n| ----: |\n|     1 |\n|    20 |\n|   300 |\n")
    );

    // Empty list produces empty output.
    assert_eq!(val("[] | to-md-table"), s(""));

    // Unsupported scalar returns an error.
    assert!(err("42 | to-md-table").contains("Markdown table"));
}
