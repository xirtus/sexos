// SPDX-License-Identifier: GPL-3.0-only
//! The dialog for each sheet command that needs input: which fields it asks for, and
//! the words the command reads (`Book`'s parsers) built from them.
use crate::ui::Ask;
use sex_office::form::{Field, Form};

/// How the dialog's words reach the command.
pub enum Then {
    /// The command reads typed words: this wraps them back into it.
    Words(Box<dyn Fn(Vec<char>) -> Ask>),
    /// The command reads one key (a letter): the words are that letter.
    Letter(fn() -> Ask),
}

const OPS: &[(&str, &str)] = &[
    ("equals", "="), ("not equal", "<>"), ("contains", "contains"), ("doesn't contain", "notcontains"),
    ("begins with", "starts"), ("ends with", "ends"), (">", ">"), ("≥", ">="), ("<", "<"), ("≤", "<="),
];

pub fn for_ask(ask: &Ask) -> Option<(Form, Then)> {
    Some(match ask {
        Ask::GoTo(_) => (Form::new("Go to Cell", "Go", vec![
            (Field::text("Cell or range", "", "B7, B7:D9 or Sheet2!B7"), None),
        ], |f| f.text(0).to_string()), Then::Words(Box::new(Ask::GoTo))),
        Ask::Lines { insert } => {
            let insert = *insert;
            let form = Form::new(if insert { "Insert Rows or Columns" } else { "Delete Rows or Columns" }, if insert { "Insert" } else { "Delete" }, vec![
                (Field::choice(if insert { "Insert" } else { "Delete" }, &[(if insert { "Rows above" } else { "The rows" }, "R"), (if insert { "Columns to the left" } else { "The columns" }, "C")]), None),
            ], |f| f.word(0).to_string());
            (form, if insert { Then::Letter(|| Ask::Lines { insert: true }) } else { Then::Letter(|| Ask::Lines { insert: false }) })
        }
        Ask::Chart => (Form::new("Insert Chart", "Insert", vec![
            (Field::choice("Chart type", &[("Column", "C"), ("Line", "L"), ("Bar", "B"), ("Pie", "P"), ("Doughnut", "D")]), None),
        ], |f| f.word(0).to_string()), Then::Letter(|| Ask::Chart)),
        Ask::ChartEdit { id, .. } => {
            let id = *id;
            (Form::new("Edit Chart", "Apply", vec![
                (Field::choice("Change", &[
                    ("Type", "type"), ("Style", "style"), ("Title", "title"), ("Legend", "legend"), ("Data table", "table"),
                    ("Axis titles", "axis"), ("Data labels", "labels"), ("Gridlines", "gridlines"), ("Data range", "data"),
                    ("Swap rows/columns", "switch"), ("Remove a series", "remove"), ("Doughnut hole", "hole"), ("First slice angle", "angle"),
                ]), None),
                (Field::choice("Type", &[("Column", "column"), ("Line", "line"), ("Bar", "bar"), ("Pie", "pie"), ("Doughnut", "doughnut")]), Some((0, &[0]))),
                (Field::text("Style", "1", "1 to 16"), Some((0, &[1]))),
                (Field::text("Title", "", "Leave empty to remove the title"), Some((0, &[2]))),
                (Field::choice("Legend", &[("Right", "right"), ("Bottom", "bottom"), ("Top", "top"), ("Left", "left"), ("None", "none")]), Some((0, &[3]))),
                (Field::choice("Axis", &[("Horizontal (x)", "x"), ("Vertical (y)", "y")]), Some((0, &[5]))),
                (Field::text("Axis title", "", "Leave empty to remove it"), Some((0, &[5]))),
                (Field::choice("Show", &[("On", "on"), ("Off", "off")]), Some((0, &[4, 6, 7]))),
                (Field::text("Range", "", "for example A1:B4"), Some((0, &[8]))),
                (Field::text("Series number", "2", "1 is the first series"), Some((0, &[10]))),
                (Field::text("Hole size %", "50", "10 to 90"), Some((0, &[11]))),
                (Field::text("Angle", "0", "0 to 360 degrees"), Some((0, &[12]))),
            ], |f| match f.at(0) {
                0 => format!("type {}", f.word(1)),
                1 => format!("style {}", f.text(2)),
                2 => if f.text(3).is_empty() { "clear title".into() } else { format!("title {}", f.text(3)) },
                3 => format!("legend {}", f.word(4)),
                4 => format!("table {}", f.word(7)),
                5 => if f.text(6).is_empty() { format!("clear {} title", f.word(5)) } else { format!("{} title {}", f.word(5), f.text(6)) },
                6 => format!("labels {}", f.word(7)),
                7 => format!("gridlines {}", f.word(7)),
                8 => format!("data {}", f.text(8)),
                9 => "switch".into(),
                10 => format!("remove {}", f.text(9)),
                11 => format!("hole {}", f.text(10)),
                _ => format!("angle {}", f.text(11)),
            }), Then::Words(Box::new(move |text| Ask::ChartEdit { id, text })))
        }
        Ask::MultiSort { range, .. } => {
            let range = *range;
            const ORDER: &[(&str, &str)] = &[("A to Z", "asc"), ("Z to A", "desc")];
            (Form::new("Sort by Several Columns", "Sort", vec![
                (Field::text("Sort by column", "A", "column letter"), None),
                (Field::choice("Order", ORDER), None),
                (Field::text("Then by column", "B", "column letter"), None),
                (Field::choice("Order", ORDER), None),
                (Field::text("Then by column", "", "optional"), None),
                (Field::choice("Order", ORDER), None),
            ], |f| {
                let mut keys = Vec::new();
                for i in [0, 2, 4] {
                    if !f.text(i).is_empty() { keys.push(format!("{} {}", f.text(i).to_ascii_uppercase(), f.word(i + 1))); }
                }
                keys.join(", ")
            }), Then::Words(Box::new(move |text| Ask::MultiSort { range, text })))
        }
        Ask::FilterCondition { col, .. } => {
            let col = *col;
            (Form::new("Filter Condition", "Filter", vec![
                (Field::choice("Show rows", &[("Matching…", "match"), ("Top", "top"), ("Bottom", "bottom"), ("Above average", "above"), ("Below average", "below")]), None),
                (Field::text("How many", "10", "a count"), Some((0, &[1, 2]))),
                (Field::choice("Counted in", &[("Items", ""), ("Percent", "%")]), Some((0, &[1, 2]))),
                (Field::choice("Value", OPS), Some((0, &[0]))),
                (Field::text("Text or number", "", ""), Some((0, &[0]))),
                (Field::choice("And", &[("Nothing else", ""), ("And also", "and"), ("Or", "or")]), Some((0, &[0]))),
                (Field::choice("Second value", OPS), Some((0, &[0]))),
                (Field::text("Text or number", "", "used with And also / Or"), Some((0, &[0]))),
            ], |f| match f.at(0) {
                1 | 2 => format!("{} {}{}", f.word(0), f.text(1), f.word(2)),
                3 | 4 => format!("{} average", f.word(0)),
                _ => {
                    let first = format!("{} {}", f.word(3), f.text(4));
                    if f.at(5) == 0 { first } else { format!("{first} {} {} {}", f.word(5), f.word(6), f.text(7)) }
                }
            }), Then::Words(Box::new(move |text| Ask::FilterCondition { col, text })))
        }
        Ask::ValidationList { range, .. } => {
            let range = *range;
            (Form::new("Choice List", "Apply", vec![
                (Field::choice("Choices come from", &[("A typed list", "list"), ("Cells", "cells"), ("No list", "none")]), None),
                (Field::text("Choices", "", "comma separated: Yes, No, Maybe"), Some((0, &[0]))),
                (Field::text("Cells", "", "for example D2:D20"), Some((0, &[1]))),
            ], |f| match f.at(0) {
                0 => f.text(1).to_string(),
                1 => format!("={}", f.text(2).trim_start_matches('=')),
                _ => String::new(),
            }), Then::Words(Box::new(move |text| Ask::ValidationList { range, text })))
        }
        Ask::Open(_) | Ask::SaveAs(_) => return None,
    })
}
