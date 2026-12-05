// SPDX-License-Identifier: GPL-3.0-only
//! The dialog for each document command: which fields it asks for, and the words the
//! command reads (`Book`'s parsers) built from them.
use sex_office::form::{Field, Form};
use crate::ui::Ask;

/// The dialog for `ask`, and how to wrap its words back into the command. `pages` is the
/// document's page count; `prefill` what the command already holds (a link's address).
pub fn for_ask(ask: &Ask, pages: usize) -> Option<(Form, fn(String) -> Ask)> {
    Some(match ask {
        Ask::GoTo(_) => (Form::new("Go to Page", "Go", vec![
            (Field::text("Page", "", if pages > 1 { "1 to the last page" } else { "1" }), None),
        ], |f| f.text(0).to_string()), Ask::GoTo),
        Ask::Table(_) => (Form::new("Insert Table", "Insert", vec![
            (Field::text("Rows", "2", "1 to 100"), None),
            (Field::text("Columns", "3", "1 to 20"), None),
        ], |f| format!("{}x{}", f.text(0), f.text(1))), Ask::Table),
        Ask::TableEdit(_) => (Form::new("Edit Table", "Apply", vec![
            (Field::choice("Change", &[
                ("Row above", "row above"), ("Row below", "row below"), ("Column left", "column left"), ("Column right", "column right"),
                ("Delete row", "delete row"), ("Delete column", "delete column"), ("Select row", "select row"), ("Select column", "select column"),
                ("Merge cells", "merge cells"), ("Split cell", "split"), ("Repeat header", "header on"), ("Don't repeat header", "header off"),
                ("Shading", "shade"), ("Borders", "border"), ("Table style…", "style"),
            ]), None),
            (Field::text("Columns", "2", "2 to 10"), Some((0, &[9]))),
            (Field::text("Colour", "", "RRGGBB, for example D9E2F3"), Some((0, &[12]))),
            (Field::choice("Borders", &[("All", "all"), ("Outside", "outside"), ("Inside", "inside"), ("None", "none")]), Some((0, &[13]))),
        ], |f| match f.at(0) {
            9 => format!("split {}", f.text(1)),
            12 => format!("shade {}", f.text(2).trim_start_matches('#')),
            13 => format!("border {}", f.word(3)),
            _ => f.word(0).to_string(),
        }), Ask::TableEdit),
        Ask::List(_) => (Form::new("Bullets and Numbering", "Apply", vec![
            (Field::choice("List", &[
                ("• Bullets", "bullet"), ("1. 2. 3.", "numbered"), ("1) 2) 3)", "numbered paren"), ("A. B. C.", "upper letter"),
                ("a. b. c.", "lower letter"), ("i. ii. iii.", "lower roman"), ("1.1 Legal", "legal"),
                ("Level…", "level"), ("Restart at 1", "restart"), ("No list", "off"),
            ]), None),
            (Field::text("Level", "2", "1 to 9"), Some((0, &[7]))),
        ], |f| if f.at(0) == 7 { format!("level {}", f.text(1)) } else { f.word(0).to_string() }), Ask::List),
        Ask::PictureAlt(_) => (Form::new("Picture Description", "Apply", vec![
            (Field::text("Description", "", "What the picture shows, for people who can't see it"), None),
        ], |f| f.text(0).to_string()), Ask::PictureAlt),
        Ask::PictureWidth(_) => (Form::new("Picture Width", "Apply", vec![
            (Field::text("Width (inches)", "", "0.1 to 20; height follows"), None),
        ], |f| f.text(0).to_string()), Ask::PictureWidth),
        Ask::PictureCrop(_) => (Form::new("Crop Picture", "Crop", vec![
            (Field::text("Left %", "0", "0 to 95"), None),
            (Field::text("Top %", "0", "0 to 95"), None),
            (Field::text("Right %", "0", "0 to 95"), None),
            (Field::text("Bottom %", "0", "0 to 95"), None),
        ], |f| format!("{} {} {} {}", f.text(0), f.text(1), f.text(2), f.text(3))), Ask::PictureCrop),
        Ask::PictureWrap(_) => (Form::new("Picture Text Flow", "Apply", vec![
            (Field::choice("Text flows", &[("In line with text", "inline"), ("Around (square)", "square"), ("Above and below", "top and bottom")]), None),
        ], |f| f.word(0).to_string()), Ask::PictureWrap),
        Ask::PrintRange(_) => (Form::new("Export Pages as PDF", "Export", vec![
            (Field::choice("Pages", &[("Current page", "current"), ("Selection", "selection"), ("Odd pages", "odd"), ("Even pages", "even"), ("Pages…", "range")]), None),
            (Field::text("Pages", "", "for example 1-3, 5"), Some((0, &[4]))),
        ], |f| if f.at(0) == 4 { f.text(1).replace(' ', "") } else { f.word(0).to_string() }), Ask::PrintRange),
        Ask::Paper(_) => (Form::new("Paper Size", "Apply", vec![
            (Field::choice("Size", &[("Letter", "Letter"), ("Legal", "Legal"), ("A4", "A4")]), None),
            (Field::choice("Orientation", &[("Portrait", "portrait"), ("Landscape", "landscape")]), None),
        ], |f| format!("{} {}", f.word(0), f.word(1))), Ask::Paper),
        Ask::Margins(_) => (Form::new("Margins", "Apply", vec![
            (Field::choice("Margins", &[("Normal", "normal"), ("Narrow", "narrow"), ("Moderate", "moderate"), ("Wide", "wide"), ("Mirrored", "mirrored"), ("Custom…", "custom")]), None),
            (Field::text("Top (in)", "1", "inches"), Some((0, &[5]))),
            (Field::text("Bottom (in)", "1", "inches"), Some((0, &[5]))),
            (Field::text("Left (in)", "1", "inches"), Some((0, &[5]))),
            (Field::text("Right (in)", "1", "inches"), Some((0, &[5]))),
        ], |f| if f.at(0) == 5 { format!("{} {} {} {}", f.text(1), f.text(2), f.text(3), f.text(4)) } else { f.word(0).to_string() }), Ask::Margins),
        Ask::PageNumbers(_) => (Form::new("Page Numbers", "Apply", vec![
            (Field::choice("Action", &[("Add", "add"), ("Remove", "remove"), ("Start at…", "start"), ("Continue", "continue"), ("Number format", "format"), ("Different first page", "first"), ("Different odd/even", "even")]), None),
            (Field::choice("Position", &[("Bottom", "bottom"), ("Top", "top")]), Some((0, &[0, 1]))),
            (Field::choice("Alignment", &[("Center", "center"), ("Left", "left"), ("Right", "right")]), Some((0, &[0]))),
            (Field::choice("Show", &[("1", ""), ("1 of 9", "of")]), Some((0, &[0]))),
            (Field::text("First number", "1", "1 or more"), Some((0, &[2]))),
            (Field::choice("Format", &[("1 2 3", "decimal"), ("i ii iii", "lower roman"), ("I II III", "upper roman"), ("a b c", "lower letter"), ("A B C", "upper letter")]), Some((0, &[4]))),
            (Field::choice("Setting", &[("On", "on"), ("Off", "off")]), Some((0, &[5, 6]))),
        ], |f| match f.at(0) {
            0 => format!("{} {} {}", f.word(1), f.word(2), f.word(3)).trim_end().to_string(),
            1 => format!("remove {}", f.word(1)),
            2 => format!("start {}", f.text(4)),
            3 => "continue".into(),
            4 => format!("format {}", f.word(5)),
            n => format!("{} {}", if n == 5 { "first" } else { "even" }, f.word(6)),
        }), Ask::PageNumbers),
        Ask::SectionRunning(_) => (Form::new("New Section Header or Footer", "Add", vec![
            (Field::choice("Add a", &[("Header", "header"), ("Footer", "footer")]), None),
            (Field::text("Text", "", "Text for this section only"), None),
        ], |f| format!("{} {}", f.word(0), f.text(1))), Ask::SectionRunning),
        Ask::Spacing(_) => (Form::new("Line and Paragraph Spacing", "Apply", vec![
            (Field::choice("Line spacing", &[("Multiple", "multiple"), ("Exactly", "exact"), ("At least", "minimum")]), None),
            (Field::text("Line", "1.15", "lines (multiple) or points"), None),
            (Field::text("Before (pt)", "0", "points"), None),
            (Field::text("After (pt)", "8", "points"), None),
        ], |f| format!("{} {} {} {}", f.word(0), f.text(1), f.text(2), f.text(3))), Ask::Spacing),
        Ask::Indents(_) => (Form::new("Indents", "Apply", vec![
            (Field::text("Left (in)", "0", "inches"), None),
            (Field::text("Right (in)", "0", "inches"), None),
            (Field::text("First line (in)", "0", "negative hangs, for example -0.25"), None),
        ], |f| format!("{} {} {}", f.text(0), f.text(1), f.text(2))), Ask::Indents),
        Ask::Footnote(_) => (Form::new("Insert Footnote", "Insert", vec![
            (Field::text("Note", "", "The footnote's text"), None),
        ], |f| f.text(0).to_string()), Ask::Footnote),
        Ask::Endnote(_) => (Form::new("Insert Endnote", "Insert", vec![
            (Field::text("Note", "", "The endnote's text"), None),
        ], |f| f.text(0).to_string()), Ask::Endnote),
        Ask::NoteConvert(_) => (Form::new("Convert Notes", "Convert", vec![
            (Field::choice("Convert", &[("Footnotes to endnotes", "endnote"), ("Endnotes to footnotes", "footnote"), ("Swap both", "swap")]), None),
        ], |f| f.word(0).to_string()), Ask::NoteConvert),
        Ask::NoteOptions(_) => (Form::new("Footnote and Endnote Options", "Apply", vec![
            (Field::choice("Notes", &[("Footnotes", "footnote"), ("Endnotes", "endnote")]), None),
            (Field::choice("Change", &[("Start at", "start"), ("Numbering restarts", "restart"), ("Number format", "format"), ("Position", "position")]), None),
            (Field::text("First number", "1", "1 or more"), Some((1, &[0]))),
            (Field::choice("Restart", &[("Never", "continuous"), ("Each section", "section"), ("Each page", "page")]), Some((1, &[1]))),
            (Field::choice("Format", &[("1 2 3", "decimal"), ("i ii iii", "roman"), ("I II III", "romanupper"), ("a b c", "letters"), ("A B C", "lettersupper")]), Some((1, &[2]))),
            (Field::choice("Position", &[("Page bottom", "bottom"), ("Below text", "beneath"), ("Section end", "section"), ("Document end", "end")]), Some((1, &[3]))),
        ], |f| {
            let value = match f.at(1) { 0 => f.text(2).to_string(), 1 => f.word(3).into(), 2 => f.word(4).into(), _ => f.word(5).into() };
            format!("{} {} {}", f.word(0), f.word(1), value)
        }), Ask::NoteOptions),
        Ask::Link(current) => {
            let (url, label) = current.split_once(' ').map_or((current.clone(), String::new()), |(u, l)| (u.to_string(), l.to_string()));
            (Form::new("Insert Link", "Apply", vec![
                (Field::text("Address", url, "https://… or mailto:…"), None),
                (Field::text("Text to show", label, "Optional; the selection or the address"), None),
            ], |f| format!("{} {}", f.text(0), f.text(1)).trim_end().to_string()), Ask::Link)
        }
        Ask::Contents(_) => (Form::new("Table of Contents", "Apply", vec![
            (Field::choice("Action", &[("Insert", "insert"), ("Update", "update"), ("Remove", "remove")]), None),
            (Field::text("Heading levels", "3", "1 to 9"), Some((0, &[0]))),
        ], |f| if f.at(0) == 0 { format!("insert {}", f.text(1)) } else { f.word(0).to_string() }), Ask::Contents),
        Ask::Language(_) => (Form::new("Proofing Language", "Apply", vec![
            (Field::choice("Language", &[("English (US)", "en-US"), ("English (UK)", "en-GB"), ("English (Australia)", "en-AU"), ("English (Canada)", "en-CA"), ("Other…", "other"), ("Don't check", "none")]), None),
            (Field::text("Language tag", "", "for example de-DE (needs its dictionary)"), Some((0, &[4]))),
        ], |f| if f.at(0) == 4 { f.text(1).to_string() } else { f.word(0).to_string() }), Ask::Language),
        Ask::SaveAs(name) => {
            let stem = name.rsplit_once('.').map_or(name.as_str(), |(s, _)| s).to_string();
            (Form::new("Export a Copy", "Export", vec![
                (Field::text("Name", stem, "File name in Assuit's folder"), None),
                (Field::choice("Format", &[("Word (.docx)", "docx"), ("OpenDocument (.odt)", "odt"), ("Rich Text (.rtf)", "rtf"), ("Web page (.html)", "html"), ("Markdown (.md)", "md"), ("Plain text (.txt)", "txt"), ("PDF", "pdf")]), None),
            ], |f| format!("{}.{}", f.text(0), f.word(1))), Ask::SaveAs)
        }
        Ask::Open(_) | Ask::Picture(_) => return None,
    })
}
