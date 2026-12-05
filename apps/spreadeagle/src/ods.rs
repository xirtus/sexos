// SPDX-License-Identifier: GPL-3.0-only
//! OpenDocument spreadsheets, both ways. GridCraft imports ODS data only (a formula arrives
//! as its saved result, and fonts and column widths are dropped) and cannot write ODS, so
//! Spreadeagle reads the formulas, fonts and widths itself ([`extras`]), turning OpenFormula
//! (`of:=SUM([.B2:.B4])`) into the spelling the engine takes (`=SUM(B2:B4)`), and writes
//! whole .ods files ([`write`]): every sheet's values, formulas, dates, percentages, bold,
//! italic, underline and column widths.
//! Format reference: ODF 1.3 part 3 section 9.1 (tables), 16 (styles) and part 4 (OpenFormula).
use quick_xml::events::{BytesStart, Event};
use gridcraft_engine::core::Value;
use std::io::Read;

/// A formula found in the file: sheet, row and column counted from 0, Excel spelling.
#[derive(Clone, Debug, PartialEq)]
pub struct Found { pub sheet: usize, pub row: u32, pub col: u32, pub formula: String }

/// A cell's font as the file styles it: sheet, row, column, (bold, italic, underline).
#[derive(Clone, Debug, PartialEq)]
pub struct Styled { pub sheet: usize, pub row: u32, pub col: u32, pub font: (bool, bool, bool) }

/// What GridCraft's ODS import leaves out: formulas, cell fonts, column widths (sheet,
/// column, width in pixels at 96 per inch), percentages, and embedded charts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extras {
    pub formulas: Vec<Found>,
    pub fonts: Vec<Styled>,
    pub widths: Vec<(usize, u32, f32)>,
    /// Percentages with other than two decimal places (GridCraft imports `0.00%`): sheet,
    /// row, column, format code.
    pub percents: Vec<(usize, u32, u32, String)>,
    /// Embedded charts (`(sheet_index, Chart)`), restored when opening `.ods` files.
    pub charts: Vec<(usize, gridcraft_engine::model::Chart)>,
}

/// Rows and columns past these are not walked (a repeat count can say a million).
const MAX_ROW: u32 = 1_048_576;
const MAX_COL: u32 = 16_384;

/// Formulas, fonts and column widths in `bytes`, an .ods file.
pub fn extras(bytes: &[u8]) -> Result<Extras, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut xml = String::new();
    zip.by_name("content.xml").map_err(|e| e.to_string())?.read_to_string(&mut xml).map_err(|e| e.to_string())?;
    let mut reader = quick_xml::Reader::from_str(&xml);
    let (mut sheet, mut row, mut col) = (None::<usize>, 0u32, 0u32);
    let mut row_repeat = 1u32;
    let mut out = Extras::default();
    // Automatic styles: cell styles' fonts and column styles' widths, by name.
    let mut fonts: std::collections::HashMap<String, (bool, bool, bool)> = Default::default();
    let mut widths: std::collections::HashMap<String, f32> = Default::default();
    let mut style: Option<String> = None;
    let mut column = 0u32;
    // Percentage data styles' decimal places, and the cell styles that use them.
    let mut places: std::collections::HashMap<String, usize> = Default::default();
    let mut percent_style: Option<String> = None;
    let mut cell_percent: std::collections::HashMap<String, usize> = Default::default();
    // Embedded chart object hrefs encountered per sheet: (sheet_idx, href, width_pt, height_pt, cell).
    let mut chart_refs: Vec<(usize, String, f32, f32, (u32, u32))> = Vec::new();
    let mut frame_size: (f32, f32) = (360.0, 216.0);
    // The cell a chart frame sits in: where its anchor goes.
    let mut cell_at: (u32, u32) = (0, 0);
    loop {
        let event = reader.read_event().map_err(|e| e.to_string())?;
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(event, Event::Empty(_));
                match e.local_name().as_ref() {
                    b"style" if sheet.is_none() => {
                        style = attr(e, b"name");
                        if let (Some(name), Some(&d)) = (&style, attr(e, b"data-style-name").and_then(|d| places.get(&d))) { cell_percent.insert(name.clone(), d); }
                    }
                    b"percentage-style" => { percent_style = attr(e, b"name"); if empty { percent_style = None; } }
                    b"number" if percent_style.is_some() => if let Some(name) = &percent_style {
                        places.insert(name.clone(), number(e, b"decimal-places").min(10) as usize);
                    }
                    b"text-properties" => if let Some(name) = &style {
                        let bold = attr(e, b"font-weight").is_some_and(|w| w == "bold" || w.parse::<u32>().is_ok_and(|n| n >= 600));
                        let italic = attr(e, b"font-style").is_some_and(|s| s == "italic" || s == "oblique");
                        let underline = attr(e, b"text-underline-style").is_some_and(|u| u != "none");
                        if bold || italic || underline { fonts.insert(name.clone(), (bold, italic, underline)); }
                    }
                    b"table-column-properties" => if let (Some(name), Some(w)) = (&style, attr(e, b"column-width").as_deref().and_then(length_px)) {
                        widths.insert(name.clone(), w);
                    }
                    b"table" => { sheet = Some(sheet.map_or(0, |s| s + 1)); row = 0; column = 0; }
                    b"table-column" => {
                        let repeat = number(e, b"number-columns-repeated").max(1);
                        if let (Some(s), Some(w)) = (sheet, attr(e, b"style-name").and_then(|n| widths.get(&n).copied())) {
                            for c in column..column.saturating_add(repeat).min(MAX_WIDTHS) { out.widths.push((s, c, w)); }
                        }
                        column = column.saturating_add(repeat);
                    }
                    b"table-row" => {
                        col = 0;
                        row_repeat = number(e, b"number-rows-repeated").max(1);
                        if empty { row = row.saturating_add(row_repeat); }
                    }
                    b"table-cell" | b"covered-table-cell" => {
                        let repeat = number(e, b"number-columns-repeated").max(1);
                        cell_at = (row, col);
                        let cells = || (row..row.saturating_add(row_repeat).min(MAX_ROW)).flat_map(move |r| (col..col.saturating_add(repeat).min(MAX_COL)).map(move |c| (r, c)));
                        if let (Some(s), Some(f)) = (sheet, attr(e, b"formula")) {
                            if let Some(formula) = to_excel(&f) {
                                for (r, c) in cells() { out.formulas.push(Found { sheet: s, row: r, col: c, formula: formula.clone() }); }
                            }
                        }
                        let style_name = attr(e, b"style-name");
                        if let (Some(s), Some(&d), true) = (sheet, style_name.as_ref().and_then(|n| cell_percent.get(n)), d_differs(&style_name, &cell_percent)) {
                            if u64::from(row_repeat) * u64::from(repeat) <= 4096 {
                                let code = if d == 0 { "0%".to_string() } else { format!("0.{}%", "0".repeat(d)) };
                                for (r, c) in cells() { out.percents.push((s, r, c, code.clone())); }
                            }
                        }
                        if let (Some(s), Some(font)) = (sheet, style_name.and_then(|n| fonts.get(&n).copied())) {
                            // A styled run of empty cells repeated down the sheet is not worth a million commands.
                            if u64::from(row_repeat) * u64::from(repeat) <= 4096 {
                                for (r, c) in cells() { out.fonts.push(Styled { sheet: s, row: r, col: c, font }); }
                            }
                        }
                        col = col.saturating_add(repeat);
                    }
                    b"frame" => {
                        let w_pt = attr(e, b"width").as_deref().and_then(length_px).map_or(360.0, |px| px * 72.0 / 96.0);
                        let h_pt = attr(e, b"height").as_deref().and_then(length_px).map_or(216.0, |px| px * 72.0 / 96.0);
                        frame_size = (w_pt, h_pt);
                    }
                    b"object" => {
                        if let (Some(s), Some(href)) = (sheet, attr(e, b"href")) {
                            // LibreOffice writes `./Object 1`; others escape the space (`./Object%201`).
                            let clean = percent_decode(href.trim_start_matches("./").trim_end_matches('/'));
                            if !clean.is_empty() {
                                chart_refs.push((s, clean, frame_size.0, frame_size.1, cell_at));
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::End(ref e) if e.local_name().as_ref() == b"table-row" => row = row.saturating_add(row_repeat),
            Event::End(ref e) if e.local_name().as_ref() == b"style" => style = None,
            Event::End(ref e) if e.local_name().as_ref() == b"percentage-style" => percent_style = None,
            Event::Eof => break,
            _ => {}
        }
    }
    for (idx, (s, obj_dir, w_pt, h_pt, cell)) in chart_refs.into_iter().enumerate() {
        if let Some(chart) = read_chart(&mut zip, &obj_dir, (idx + 1) as u32, w_pt, h_pt, cell) {
            out.charts.push((s, chart));
        }
    }
    Ok(out)
}

/// Whether the cell style's percentage shows other than GridCraft's two places.
fn d_differs(style: &Option<String>, cell_percent: &std::collections::HashMap<String, usize>) -> bool {
    style.as_ref().and_then(|n| cell_percent.get(n)).is_some_and(|&d| d != 2)
}

/// Columns past this keep the default width (a trailing repeat often covers them all).
const MAX_WIDTHS: u32 = 1024;

/// `2.5cm`, `1in`, `72pt`, `25.4mm`, `96px` as pixels at 96 per inch.
fn length_px(s: &str) -> Option<f32> {
    let at = s.find(|c: char| c.is_ascii_alphabetic())?;
    let n: f32 = s[..at].trim().parse().ok()?;
    let per_inch = match &s[at..] { "in" => 1.0, "cm" => 2.54, "mm" => 25.4, "pt" => 72.0, "pc" => 6.0, "px" => 96.0, _ => return None };
    Some(n / per_inch * 96.0).filter(|w| w.is_finite() && *w > 0.0)
}

fn attr(e: &BytesStart, name: &[u8]) -> Option<String> {
    e.attributes().flatten().find(|a| a.key.local_name().as_ref() == name).and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|v| v.into_owned()))
}

fn number(e: &BytesStart, name: &[u8]) -> u32 { attr(e, name).and_then(|v| v.parse().ok()).unwrap_or(1) }

/// `of:=SUM([.B2:.B4];[Other.C1])` -> `=SUM(B2:B4,Other!C1)`. `None` for a namespace the
/// engine cannot read.
pub fn to_excel(formula: &str) -> Option<String> {
    let body = match formula.split_once(':') {
        Some(("of" | "oooc", rest)) => rest,
        Some(("msoxl", rest)) => return Some(rest.to_string()),
        Some((ns, _)) if ns.chars().all(|c| c.is_ascii_alphabetic()) && !ns.is_empty() && !formula.starts_with('=') => return None,
        _ => formula,
    };
    let body = body.strip_prefix('=').unwrap_or(body);
    let mut out = String::from("=");
    let mut chars = body.chars().peekable();
    let mut braces = 0u32;
    while let Some(c) = chars.next() {
        match c {
            // Inline arrays: OpenFormula separates columns with `;` and rows with `|`.
            '{' => { braces += 1; out.push('{'); }
            '}' => { braces = braces.saturating_sub(1); out.push('}'); }
            '|' if braces > 0 => out.push(';'),
            '"' => {
                out.push('"');
                while let Some(s) = chars.next() {
                    out.push(s);
                    if s == '"' {
                        if chars.peek() == Some(&'"') { out.push(chars.next()?); } else { break; }
                    }
                }
            }
            '[' => {
                let mut inner = String::new();
                for s in chars.by_ref() { if s == ']' { break; } inner.push(s); }
                out.push_str(&reference(&inner));
            }
            ';' => out.push(','),
            _ => out.push(c),
        }
    }
    Some(strip_odf_fn_prefixes(&out))
}

/// Strips OpenFormula vendor prefixes (`COM.MICROSOFT.`, `ORG.OPENOFFICE.`, `ORG.LIBREOFFICE.`)
/// before function calls outside string literals so GridCraft evaluates them natively.
fn strip_odf_fn_prefixes(formula: &str) -> String {
    const PREFIXES: &[&str] = &["COM.MICROSOFT.", "ORG.OPENOFFICE.", "ORG.LIBREOFFICE."];
    let bytes = formula.as_bytes();
    let mut out = String::with_capacity(formula.len());
    let mut i = 0;
    let mut in_str = false;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            in_str = !in_str;
            out.push('"');
            i += 1;
            continue;
        }
        if !in_str {
            let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_' && bytes[i - 1] != b'.';
            if prev_ok {
                let rest = &formula[i..];
                if let Some(p) = PREFIXES.iter().find(|p| rest.len() > p.len() && rest.as_bytes()[..p.len()].eq_ignore_ascii_case(p.as_bytes())) {
                    // Only strip when followed by a function name and `(`.
                    let after = &rest[p.len()..];
                    let fn_len = after.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'.').count();
                    if fn_len > 0 && after.as_bytes().get(fn_len) == Some(&b'(') {
                        i += p.len();
                        continue;
                    }
                }
            }
        }
        let ch = formula[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// `.A1`, `$Sheet1.$A$1:.B2`, `'My sheet'.A1` -> `A1`, `Sheet1!$A$1:B2`, `'My sheet'!A1`.
fn reference(inner: &str) -> String {
    inner.split(':').enumerate().map(|(i, part)| {
        let (sheet, cell) = match part.rfind('.') {
            Some(at) => (&part[..at], &part[at + 1..]),
            None => ("", part),
        };
        let sheet = sheet.trim_start_matches('$');
        if sheet.is_empty() || i > 0 { cell.to_string() } else { format!("{sheet}!{cell}") }
    }).collect::<Vec<_>>().join(":")
}


/// `=SUM(B2:B4,Other!C1)` -> `of:=SUM([.B2:.B4];[Other.C1])`: the engine's spelling as
/// OpenFormula, which LibreOffice and other ODF programs read.
pub fn to_odf(formula: &str) -> String {
    let body = formula.strip_prefix('=').unwrap_or(formula);
    let chars: Vec<char> = body.chars().collect();
    let mut out = String::from("of:=");
    let mut braces = 0u32;
    let mut i = 0;
    let word_char = |c: char| c.is_alphanumeric() || matches!(c, '$' | '_' | '.' | '\\');
    // The word starting at `from`, and where it ends.
    let word = |from: usize| -> (String, usize) {
        let mut end = from;
        while end < chars.len() && word_char(chars[end]) { end += 1; }
        (chars[from..end].iter().collect(), end)
    };
    while i < chars.len() {
        let c = chars[i];
        match c {
            '"' => {
                out.push('"');
                i += 1;
                while i < chars.len() {
                    out.push(chars[i]);
                    if chars[i] == '"' {
                        if chars.get(i + 1) == Some(&'"') { out.push('"'); i += 1; } else { break; }
                    }
                    i += 1;
                }
                i += 1;
            }
            '{' => { braces += 1; out.push('{'); i += 1; }
            '}' => { braces = braces.saturating_sub(1); out.push('}'); i += 1; }
            ',' => { out.push(';'); i += 1; }
            ';' if braces > 0 => { out.push('|'); i += 1; }
            '\'' => {
                // A quoted sheet name: 'My sheet'!A1.
                let mut end = i + 1;
                while end < chars.len() {
                    if chars[end] == '\'' { if chars.get(end + 1) == Some(&'\'') { end += 2; continue; } break; }
                    end += 1;
                }
                let sheet: String = chars[i..=end.min(chars.len() - 1)].iter().collect();
                if chars.get(end + 1) == Some(&'!') {
                    let (first, next) = word(end + 2);
                    i = range_ref(&chars, &word, Some(&sheet), first, next, &mut out);
                } else {
                    out.push_str(&sheet);
                    i = end + 1;
                }
            }
            c if word_char(c) => {
                let (first, next) = word(i);
                if chars.get(next) == Some(&'!') {
                    let (cell, after) = word(next + 1);
                    i = range_ref(&chars, &word, Some(&first), cell, after, &mut out);
                } else if chars.get(next) == Some(&'(') {
                    // A function: Excel's future-function prefixes are not OpenFormula's.
                    out.push_str(first.trim_start_matches("_xlfn.").trim_start_matches("_xlws."));
                    i = next;
                } else if is_cell(&first) || (chars.get(next) == Some(&':') && (is_col(&first) || is_row(&first))) {
                    i = range_ref(&chars, &word, None, first, next, &mut out);
                } else {
                    out.push_str(&first);
                    i = next;
                }
            }
            _ => { out.push(c); i += 1; }
        }
    }
    out
}

/// Writes `[Sheet.A1:.B2]` for a reference whose first part `first` ends at `next`; takes a
/// following `:part` too. Returns where the reference ends.
fn range_ref(chars: &[char], word: &dyn Fn(usize) -> (String, usize), sheet: Option<&str>, first: String, next: usize, out: &mut String) -> usize {
    let whole = |p: &str| is_cell(p) || is_col(p) || is_row(p);
    if !whole(&first) {
        // Not a reference after all (a defined name on another sheet, say): leave it be.
        if let Some(s) = sheet { out.push_str(s); out.push('!'); }
        out.push_str(&first);
        return next;
    }
    out.push('[');
    if let Some(s) = sheet { out.push_str(s); }
    out.push('.');
    out.push_str(&first);
    let mut end = next;
    if chars.get(next) == Some(&':') {
        let (second, after) = word(next + 1);
        if whole(&second) {
            out.push_str(":.");
            out.push_str(&second);
            end = after;
        }
    }
    out.push(']');
    end
}

/// `A1`, `$B$7`: one cell.
fn is_cell(s: &str) -> bool {
    let s = s.strip_prefix('$').unwrap_or(s);
    let letters = s.chars().take_while(char::is_ascii_alphabetic).count();
    let rest = s[letters..].strip_prefix('$').unwrap_or(&s[letters..]);
    (1..=3).contains(&letters) && !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) && !rest.starts_with('0')
}
/// `A`, `$AB`: a whole column, in `A:C`.
fn is_col(s: &str) -> bool {
    let s = s.strip_prefix('$').unwrap_or(s);
    (1..=3).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphabetic())
}
/// `3`, `$12`: a whole row, in `3:5`.
fn is_row(s: &str) -> bool {
    let s = s.strip_prefix('$').unwrap_or(s);
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) && !s.starts_with('0')
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 has no place for the other control characters.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// How a number is shown, as far as an ODS file needs to know.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Kind { Plain, Date, Percent(u8) }

/// Decimal places of a percentage format: `0%` 0, `0.00%` 2.
fn percent_places(code: &str) -> u8 {
    code.split_once('.').map_or(0, |(_, after)| after.chars().take_while(|&c| c == '0').count().min(10) as u8)
}

/// The workbook as an .ods file: every sheet, its values and formulas (with their results,
/// so a reader that does not recalculate shows them), dates and percentages, bold, italic
/// and underline, and column widths.
pub fn write(wb: &gridcraft_engine::model::Workbook) -> Result<Vec<u8>, String> {
    use gridcraft_engine::core::date::datetime_from_serial;
    use gridcraft_engine::model::Underline;
    use gridcraft_engine::numfmt::NumberFormat;
    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    let mut cell_styles: BTreeMap<(bool, bool, bool, Kind), String> = BTreeMap::new();
    let mut col_styles: BTreeMap<u32, String> = BTreeMap::new();
    let mut chart_objects: Vec<(String, String, String)> = Vec::new();
    let mut body = String::new();
    for sheet in &wb.sheets {
        let _ = write!(body, "<table:table table:name=\"{}\">", escape(&sheet.name));
        let used = sheet.used_range();
        let cols = used.map_or(0, |r| r.end.col + 1);
        // Columns, with runs of one width written once.
        let mut c = 0;
        while c < cols.max(1) {
            let px = sheet.col_width(c).round().max(1.0) as u32;
            let mut run = 1;
            while c + run < cols && sheet.col_width(c + run).round().max(1.0) as u32 == px { run += 1; }
            let n = col_styles.len();
            let name = col_styles.entry(px).or_insert_with(|| format!("co{}", n + 1)).clone();
            let repeat = if run > 1 { format!(" table:number-columns-repeated=\"{run}\"") } else { String::new() };
            let _ = write!(body, "<table:table-column table:style-name=\"{name}\"{repeat}/>");
            c += run;
        }
        // Only the cells the sheet holds (and spilled array values), row by row: a lone value
        // at XFD1048576 must not walk seventeen billion empty cells.
        let mut occupied: BTreeMap<u32, std::collections::BTreeSet<u32>> = BTreeMap::new();
        for at in sheet.cells.iter().map(|(at, _)| at).chain(sheet.spill.keys().copied()) {
            occupied.entry(at.row).or_default().insert(at.col);
        }
        let mut next_row = 0u32;
        for (&r, in_row) in &occupied {
            let mut row = String::new();
            let mut next_col = 0u32;
            for &c in in_row {
                let at = gridcraft_engine::core::CellRef::new(r, c);
                let cell = sheet.cell(at);
                let style = wb.styles.get(sheet.style_id(at));
                let font = (style.font.bold, style.font.italic, style.font.underline != Underline::None);
                let value = sheet.value(at);
                let formula = cell.and_then(|x| x.formula.as_ref()).map(|f| format!("={}", f.text));
                if matches!(value, Value::Empty) && formula.is_none() && font == (false, false, false) { continue; }
                let blanks = c - next_col;
                if blanks > 0 { let _ = write!(row, "<table:table-cell table:number-columns-repeated=\"{blanks}\"/>"); }
                next_col = c + 1;
                let fmt = NumberFormat::parse(style.num_fmt.as_str());
                let kind = match value {
                    Value::Number(_) if fmt.is_date() => Kind::Date,
                    Value::Number(_) if fmt.is_percent() => Kind::Percent(percent_places(style.num_fmt.as_str())),
                    _ => Kind::Plain,
                };
                let mut open = String::from("<table:table-cell");
                if font != (false, false, false) || kind != Kind::Plain {
                    let n = cell_styles.len();
                    let name = cell_styles.entry((font.0, font.1, font.2, kind)).or_insert_with(|| format!("ce{}", n + 1));
                    let _ = write!(open, " table:style-name=\"{name}\"");
                }
                if let Some(f) = &formula { let _ = write!(open, " table:formula=\"{}\"", escape(&to_odf(f))); }
                let shown = gridcraft_engine::display::value_text(wb, sheet, at);
                match &value {
                    Value::Number(n) => match kind {
                        Kind::Date => match datetime_from_serial(wb.date_system, *n) {
                            Some(d) if d.hour + d.minute + d.second + d.milli == 0 => { let _ = write!(open, " office:value-type=\"date\" office:date-value=\"{:04}-{:02}-{:02}\"", d.year, d.month, d.day); }
                            Some(d) => { let _ = write!(open, " office:value-type=\"date\" office:date-value=\"{:04}-{:02}-{:02}T{:02}:{:02}:{:02}\"", d.year, d.month, d.day, d.hour, d.minute, d.second); }
                            None => { let _ = write!(open, " office:value-type=\"float\" office:value=\"{n}\""); }
                        },
                        Kind::Percent(_) => { let _ = write!(open, " office:value-type=\"percentage\" office:value=\"{n}\""); }
                        Kind::Plain => { let _ = write!(open, " office:value-type=\"float\" office:value=\"{n}\""); }
                    },
                    Value::Bool(b) => { let _ = write!(open, " office:value-type=\"boolean\" office:boolean-value=\"{b}\""); }
                    Value::Text(_) | Value::Error(_) | Value::Array(_) => { let _ = write!(open, " office:value-type=\"string\""); }
                    Value::Empty => {}
                }
                let text = match &value { Value::Text(t) => t.to_string(), Value::Empty => String::new(), _ => shown };
                if text.is_empty() {
                    let _ = write!(row, "{open}/>");
                } else {
                    let paragraphs: String = text.split('\n').map(|line| format!("<text:p>{}</text:p>", escape(line))).collect();
                    let _ = write!(row, "{open}>{paragraphs}</table:table-cell>");
                }
            }
            if row.is_empty() { continue; }
            let blank_rows = r - next_row;
            if blank_rows > 0 {
                let _ = write!(body, "<table:table-row table:number-rows-repeated=\"{blank_rows}\"><table:table-cell/></table:table-row>");
            }
            next_row = r + 1;
            let _ = write!(body, "<table:table-row>{row}</table:table-row>");
        }
        if next_row == 0 { body.push_str("<table:table-row><table:table-cell/></table:table-row>"); }
        if !sheet.charts.is_empty() {
            body.push_str("<table:shapes>");
            for chart in &sheet.charts {
                let dir = format!("Object {}", chart_objects.len() + 1);
                let w_in = (chart.anchor.width / 72.0).max(0.5);
                let h_in = (chart.anchor.height / 72.0).max(0.5);
                let x_in = (chart.anchor.dx / 72.0).max(0.0);
                let y_in = (chart.anchor.dy / 72.0).max(0.0);
                let _ = write!(
                    body,
                    "<draw:frame svg:width=\"{w_in:.4}in\" svg:height=\"{h_in:.4}in\" svg:x=\"{x_in:.4}in\" svg:y=\"{y_in:.4}in\">\
                     <draw:object xlink:href=\"./{dir}\" xlink:type=\"simple\" xlink:show=\"embed\" xlink:actuate=\"onLoad\"/>\
                     </draw:frame>"
                );
                let content_xml = chart_content_xml(chart, &sheet.name);
                let meta_xml = chart_meta_xml(chart);
                chart_objects.push((dir, content_xml, meta_xml));
            }
            body.push_str("</table:shapes>");
        }
        body.push_str("</table:table>");
    }

    let mut styles = String::new();
    for (px, name) in &col_styles {
        let _ = write!(styles, "<style:style style:name=\"{name}\" style:family=\"table-column\"><style:table-column-properties style:column-width=\"{:.4}in\"/></style:style>", *px as f32 / 96.0);
    }
    for ((bold, italic, underline, kind), name) in &cell_styles {
        let data = match kind { Kind::Date => " style:data-style-name=\"N1\"".to_string(), Kind::Percent(d) => format!(" style:data-style-name=\"P{d}\""), Kind::Plain => String::new() };
        let _ = write!(styles, "<style:style style:name=\"{name}\" style:family=\"table-cell\" style:parent-style-name=\"Default\"{data}>");
        if *bold || *italic || *underline {
            styles.push_str("<style:text-properties");
            if *bold { styles.push_str(" fo:font-weight=\"bold\" style:font-weight-asian=\"bold\" style:font-weight-complex=\"bold\""); }
            if *italic { styles.push_str(" fo:font-style=\"italic\" style:font-style-asian=\"italic\" style:font-style-complex=\"italic\""); }
            if *underline { styles.push_str(" style:text-underline-style=\"solid\" style:text-underline-width=\"auto\" style:text-underline-color=\"font-color\""); }
            styles.push_str("/>");
        }
        styles.push_str("</style:style>");
    }

    const NS: &str = concat!(
        "xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" ",
        "xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" ",
        "xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" ",
        "xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" ",
        "xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\" ",
        "xmlns:xlink=\"http://www.w3.org/1999/xlink\" ",
        "xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\" ",
        "xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" ",
        "xmlns:number=\"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0\" ",
        "xmlns:of=\"urn:oasis:names:tc:opendocument:xmlns:of:1.2\" ",
        "office:version=\"1.3\"");
    let data_styles = concat!(
        "<number:date-style style:name=\"N1\"><number:year number:style=\"long\"/><number:text>-</number:text>",
        "<number:month number:style=\"long\"/><number:text>-</number:text><number:day number:style=\"long\"/></number:date-style>",
        "");
    let mut places: Vec<u8> = cell_styles.keys().filter_map(|k| if let Kind::Percent(d) = k.3 { Some(d) } else { None }).collect();
    places.sort_unstable();
    places.dedup();
    let data_styles: String = std::iter::once(data_styles.to_string()).chain(places.iter().map(|d| format!(
        "<number:percentage-style style:name=\"P{d}\"><number:number number:decimal-places=\"{d}\" number:min-decimal-places=\"{d}\" number:min-integer-digits=\"1\"/><number:text>%</number:text></number:percentage-style>"))).collect();
    let content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<office:document-content {NS}><office:automatic-styles>{data_styles}{styles}</office:automatic-styles><office:body><office:spreadsheet>{body}</office:spreadsheet></office:body></office:document-content>");
    let styles_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<office:document-styles {NS}><office:styles><style:default-style style:family=\"table-cell\"/><style:style style:name=\"Default\" style:family=\"table-cell\"/></office:styles></office:document-styles>");
    let meta = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<office:document-meta xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:meta=\"urn:oasis:names:tc:opendocument:xmlns:meta:1.0\" office:version=\"1.3\"><office:meta><meta:generator>Spreadeagle</meta:generator></office:meta></office:document-meta>");
    let mut manifest = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" manifest:version=\"1.3\">",
        "<manifest:file-entry manifest:full-path=\"/\" manifest:version=\"1.3\" manifest:media-type=\"application/vnd.oasis.opendocument.spreadsheet\"/>",
        "<manifest:file-entry manifest:full-path=\"content.xml\" manifest:media-type=\"text/xml\"/>",
        "<manifest:file-entry manifest:full-path=\"styles.xml\" manifest:media-type=\"text/xml\"/>",
        "<manifest:file-entry manifest:full-path=\"meta.xml\" manifest:media-type=\"text/xml\"/>"));
    for (dir, _, _) in &chart_objects {
        let _ = write!(
            manifest,
            "<manifest:file-entry manifest:full-path=\"{dir}/\" manifest:media-type=\"application/vnd.oasis.opendocument.chart\"/>\
             <manifest:file-entry manifest:full-path=\"{dir}/content.xml\" manifest:media-type=\"text/xml\"/>\
             <manifest:file-entry manifest:full-path=\"{dir}/meta.xml\" manifest:media-type=\"text/xml\"/>"
        );
    }
    manifest.push_str("</manifest:manifest>");

    use std::io::Write as _;
    use zip::write::SimpleFileOptions;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let err = |e: &dyn std::fmt::Display| e.to_string();
    // The media type comes first and uncompressed, so a reader can sniff it (ODF part 2, 3.3).
    zip.start_file("mimetype", SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).map_err(|e| err(&e))?;
    zip.write_all(b"application/vnd.oasis.opendocument.spreadsheet").map_err(|e| err(&e))?;
    let deflated = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in [("META-INF/manifest.xml", manifest.as_str()), ("content.xml", content.as_str()), ("styles.xml", styles_xml.as_str()), ("meta.xml", meta.as_str())] {
        zip.start_file(name, deflated).map_err(|e| err(&e))?;
        zip.write_all(text.as_bytes()).map_err(|e| err(&e))?;
    }
    for (dir, chart_xml, chart_meta) in &chart_objects {
        zip.start_file(format!("{dir}/content.xml"), deflated).map_err(|e| err(&e))?;
        zip.write_all(chart_xml.as_bytes()).map_err(|e| err(&e))?;
        zip.start_file(format!("{dir}/meta.xml"), deflated).map_err(|e| err(&e))?;
        zip.write_all(chart_meta.as_bytes()).map_err(|e| err(&e))?;
    }
    Ok(zip.finish().map_err(|e| err(&e))?.into_inner())
}

/// Maps GridCraft's `ChartKind` to ODF 1.3 `chart:class` plus plot-area flags
/// `(class, vertical, stacked, percentage, markers)`.
fn odf_chart_props(kind: gridcraft_engine::model::ChartKind) -> (&'static str, bool, bool, bool, bool) {
    use gridcraft_engine::model::ChartKind as K;
    match kind {
        K::ColumnClustered => ("chart:bar", false, false, false, false),
        K::ColumnStacked => ("chart:bar", false, true, false, false),
        K::ColumnStacked100 => ("chart:bar", false, true, true, false),
        K::BarClustered => ("chart:bar", true, false, false, false),
        K::BarStacked => ("chart:bar", true, true, false, false),
        K::BarStacked100 => ("chart:bar", true, true, true, false),
        K::Line => ("chart:line", false, false, false, false),
        K::LineMarkers => ("chart:line", false, false, false, true),
        K::LineStacked => ("chart:line", false, true, false, false),
        K::Pie => ("chart:circle", false, false, false, false),
        K::Doughnut => ("chart:ring", false, false, false, false),
        K::Area => ("chart:area", false, false, false, false),
        K::AreaStacked => ("chart:area", false, true, false, false),
        K::AreaStacked100 => ("chart:area", false, true, true, false),
        K::Scatter => ("chart:scatter", false, false, false, true),
        K::ScatterLines => ("chart:scatter", false, false, false, false),
        K::Bubble => ("chart:bubble", false, false, false, false),
        K::Radar => ("chart:radar", false, false, false, false),
        K::Stock => ("chart:stock", false, false, false, false),
        // Extended Excel chart types fall back to `chart:bar` in ODF 1.3 while exact
        // ChartKind is preserved in `Object N/meta.xml`.
        K::Histogram | K::Waterfall | K::Funnel | K::Treemap | K::Sunburst | K::BoxWhisker | K::Combo => {
            ("chart:bar", false, false, false, false)
        }
    }
}

/// Converts an Excel range like `Sheet1!$B$2:$B$4` or `'My sheet'!A1:B2` into an ODF
/// cell-range-address like `Sheet1.B2:Sheet1.B4`.
fn excel_range_to_odf(range: &str, default_sheet: &str) -> String {
    let (sheet, cells) = match range.rsplit_once('!') {
        Some((s, c)) => (s, c),
        None => (default_sheet, range),
    };
    match cells.split_once(':') {
        Some((a, b)) => format!("{sheet}.{}:{sheet}.{}", a.replace('$', ""), b.replace('$', "")),
        None => format!("{sheet}.{}", cells.replace('$', "")),
    }
}

/// `%20`-style escapes in an object's href decoded (`Object%201` is `Object 1`).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && s.is_char_boundary(i + 3) {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) { out.push(v); i += 3; continue; }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Converts an ODF cell-range-address like `Sheet1.B2:Sheet1.B4` back to `Sheet1!B2:B4`.
fn odf_range_to_excel(addr: &str) -> String {
    match addr.split_once(':') {
        Some((a, b)) => {
            let (sa, ca) = a.rsplit_once('.').unwrap_or(("", a));
            let sa = sa.trim_start_matches('$');
            let (_, cb) = b.rsplit_once('.').unwrap_or(("", b));
            if sa.is_empty() { format!("{ca}:{cb}") } else { format!("{sa}!{ca}:{cb}") }
        }
        None => match addr.rsplit_once('.') {
            Some((s, c)) if !s.trim_start_matches('$').is_empty() => format!("{}!{c}", s.trim_start_matches('$')),
            _ => addr.to_string(),
        },
    }
}

/// Generates a standard ODF 1.3 `Object N/content.xml` for `chart`.
fn chart_content_xml(chart: &gridcraft_engine::model::Chart, sheet_name: &str) -> String {
    use gridcraft_engine::model::LegendPos;
    use std::fmt::Write as _;

    let (class, vertical, stacked, percentage, markers) = odf_chart_props(chart.kind);
    let mut plot_props = String::new();
    if vertical { plot_props.push_str(" chart:vertical=\"true\""); }
    if stacked { plot_props.push_str(" chart:stacked=\"true\""); }
    if percentage { plot_props.push_str(" chart:percentage=\"true\""); }
    if markers { plot_props.push_str(" chart:symbol-type=\"automatic\""); }

    let title_xml = chart.title.as_deref().map_or_else(String::new, |t| {
        format!("<chart:title><text:p>{}</text:p></chart:title>", escape(t))
    });
    let legend_xml = match chart.legend {
        LegendPos::None => String::new(),
        LegendPos::Bottom => "<chart:legend chart:legend-position=\"bottom\"/>".to_string(),
        LegendPos::Top => "<chart:legend chart:legend-position=\"top\"/>".to_string(),
        LegendPos::Left => "<chart:legend chart:legend-position=\"start\"/>".to_string(),
        LegendPos::Right => "<chart:legend chart:legend-position=\"end\"/>".to_string(),
    };
    let categories_xml = chart.series.first().and_then(|s| s.categories.as_deref()).map_or_else(String::new, |cat| {
        format!("<chart:categories table:cell-range-address=\"{}\"/>", escape(&excel_range_to_odf(cat, sheet_name)))
    });
    let mut series_xml = String::new();
    for s in &chart.series {
        let vals = escape(&excel_range_to_odf(&s.values, sheet_name));
        let label = s.name.as_deref().map_or_else(String::new, |n| {
            format!(" chart:label-cell-address=\"{}\"", escape(&excel_range_to_odf(n, sheet_name)))
        });
        let s_class = s.kind.map(|k| odf_chart_props(k).0).unwrap_or(class);
        let odf = |r: &str| escape(&excel_range_to_odf(r, sheet_name));
        let x = s.categories.as_deref().map(|c| format!("<chart:domain table:cell-range-address=\"{}\"/>", odf(c)));
        // ODF puts a bubble's sizes in the values and its y and x in domains; a scatter's x
        // is its domain.
        match (s.kind.unwrap_or(chart.kind), s.bubble_sizes.as_deref()) {
            (gridcraft_engine::model::ChartKind::Bubble, Some(sizes)) => {
                let _ = write!(series_xml, "<chart:series chart:class=\"{s_class}\" chart:values-cell-range-address=\"{}\"{label}><chart:domain table:cell-range-address=\"{vals}\"/>{}</chart:series>", odf(sizes), x.unwrap_or_default());
            }
            (gridcraft_engine::model::ChartKind::Scatter | gridcraft_engine::model::ChartKind::ScatterLines, _) if x.is_some() => {
                let _ = write!(series_xml, "<chart:series chart:class=\"{s_class}\" chart:values-cell-range-address=\"{vals}\"{label}>{}</chart:series>", x.unwrap_or_default());
            }
            _ => { let _ = write!(series_xml, "<chart:series chart:class=\"{s_class}\" chart:values-cell-range-address=\"{vals}\"{label}/>"); }
        }
    }
    let w_in = (chart.anchor.width / 72.0).max(0.5);
    let h_in = (chart.anchor.height / 72.0).max(0.5);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <office:document-content \
         xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
         xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" \
         xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
         xmlns:chart=\"urn:oasis:names:tc:opendocument:xmlns:chart:1.0\" \
         xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\" \
         office:version=\"1.3\">\
         <office:automatic-styles>\
         <style:style style:name=\"ch1\" style:family=\"chart\"><style:chart-properties{plot_props}/></style:style>\
         </office:automatic-styles>\
         <office:body><office:chart>\
         <chart:chart chart:class=\"{class}\" svg:width=\"{w_in:.4}in\" svg:height=\"{h_in:.4}in\">\
         {title_xml}{legend_xml}\
         <chart:plot-area chart:style-name=\"ch1\">\
         <chart:axis chart:dimension=\"x\">{categories_xml}</chart:axis>\
         <chart:axis chart:dimension=\"y\"/>\
         {series_xml}\
         </chart:plot-area>\
         </chart:chart>\
         </office:chart></office:body></office:document-content>"
    )
}

/// Generates `Object N/meta.xml` preserving exact GridCraft `Chart` metadata for lossless
/// round-trips of all 26 chart kinds, anchors, and styling.
fn chart_meta_xml(chart: &gridcraft_engine::model::Chart) -> String {
    let json = serde_json::to_string(chart).unwrap_or_default();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <office:document-meta \
         xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:meta=\"urn:oasis:names:tc:opendocument:xmlns:meta:1.0\" \
         office:version=\"1.3\">\
         <office:meta>\
         <meta:user-defined meta:name=\"spreadeagle:chart\">{}</meta:user-defined>\
         </office:meta></office:document-meta>",
        escape(&json)
    )
}

/// Reads an embedded ODF chart from `Object N/`: prefers exact `meta.xml` if present,
/// otherwise parses standard ODF `content.xml` (e.g. charts saved by LibreOffice Calc).
fn read_chart<R: Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    obj_dir: &str,
    fallback_id: u32,
    w_pt: f32,
    h_pt: f32,
    cell: (u32, u32),
) -> Option<gridcraft_engine::model::Chart> {
    if let Ok(mut f) = zip.by_name(&format!("{obj_dir}/meta.xml")) {
        let mut xml = String::new();
        if f.read_to_string(&mut xml).is_ok() {
            if let Some(chart) = parse_chart_meta(&xml) {
                return Some(chart);
            }
        }
    }
    let mut f = zip.by_name(&format!("{obj_dir}/content.xml")).ok()?;
    let mut xml = String::new();
    f.read_to_string(&mut xml).ok()?;
    parse_chart_content(&xml, fallback_id, w_pt, h_pt, cell)
}

fn parse_chart_meta(xml: &str) -> Option<gridcraft_engine::model::Chart> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut in_tag = false;
    let mut buf = String::new();
    loop {
        match reader.read_event().ok()? {
            Event::Start(ref e) if e.local_name().as_ref() == b"user-defined" => {
                if attr(e, b"name").as_deref() == Some("spreadeagle:chart") {
                    in_tag = true;
                    buf.clear();
                }
            }
            Event::Text(ref t) if in_tag => {
                buf.push_str(&t.xml_content(quick_xml::XmlVersion::Implicit1_0).ok()?);
            }
            Event::GeneralRef(ref r) if in_tag => {
                if let Some(ch) = r.resolve_char_ref().ok().flatten() {
                    buf.push(ch);
                } else {
                    match r.decode().ok()?.as_ref() {
                        "amp" => buf.push('&'),
                        "lt" => buf.push('<'),
                        "gt" => buf.push('>'),
                        "quot" => buf.push('"'),
                        "apos" => buf.push('\''),
                        _ => {}
                    }
                }
            }
            Event::End(ref e) if in_tag && e.local_name().as_ref() == b"user-defined" => {
                return serde_json::from_str(&buf).ok();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    None
}

/// Parses a standard ODF 1.3 `Object N/content.xml` into a GridCraft `Chart`.
fn parse_chart_content(xml: &str, id: u32, w_pt: f32, h_pt: f32, cell: (u32, u32)) -> Option<gridcraft_engine::model::Chart> {
    use gridcraft_engine::core::CellRef;
    use gridcraft_engine::model::{Anchor, Chart, ChartKind, LegendPos, Series};

    let mut reader = quick_xml::Reader::from_str(xml);
    let mut class: Option<String> = None;
    let mut vertical = false;
    let mut stacked = false;
    let mut percentage = false;
    let mut markers = false;
    let mut in_title = false;
    let mut title: Option<String> = None;
    let mut legend = LegendPos::None;
    let mut categories: Option<String> = None;
    let mut series: Vec<Series> = Vec::new();
    // Each series' `chart:domain` ranges: x for scatter; y then x for bubble.
    let mut domains: Vec<Vec<String>> = Vec::new();

    loop {
        match reader.read_event().ok()? {
            Event::Start(ref e) | Event::Empty(ref e) => match e.local_name().as_ref() {
                b"chart-properties" => {
                    if attr(e, b"vertical").as_deref() == Some("true") { vertical = true; }
                    if attr(e, b"stacked").as_deref() == Some("true") { stacked = true; }
                    if attr(e, b"percentage").as_deref() == Some("true") { percentage = true; }
                    if attr(e, b"symbol-type").is_some_and(|s| s != "none") { markers = true; }
                }
                b"chart" => {
                    if class.is_none() { class = attr(e, b"class"); }
                }
                b"title" => { in_title = true; }
                b"legend" => {
                    legend = match attr(e, b"legend-position").as_deref() {
                        Some("top") => LegendPos::Top,
                        Some("start") | Some("left") => LegendPos::Left,
                        Some("end") | Some("right") => LegendPos::Right,
                        _ => LegendPos::Bottom,
                    };
                }
                b"categories" => {
                    if let Some(addr) = attr(e, b"cell-range-address") {
                        categories = Some(odf_range_to_excel(&addr));
                    }
                }
                b"series" => {
                    if let Some(vals) = attr(e, b"values-cell-range-address") {
                        let name = attr(e, b"label-cell-address").map(|a| odf_range_to_excel(&a));
                        series.push(Series {
                            name,
                            categories: categories.clone(),
                            values: odf_range_to_excel(&vals),
                            ..Series::default()
                        });
                        domains.push(Vec::new());
                    }
                }
                b"domain" => {
                    if let (Some(addr), Some(d)) = (attr(e, b"cell-range-address"), domains.last_mut()) {
                        d.push(odf_range_to_excel(&addr));
                    }
                }
                _ => {}
            },
            Event::Text(ref t) if in_title => {
                let s = t.xml_content(quick_xml::XmlVersion::Implicit1_0).ok()?.into_owned();
                if !s.is_empty() {
                    title.get_or_insert_with(String::new).push_str(&s);
                }
            }
            // quick-xml hands `&amp;` and friends over on their own.
            Event::GeneralRef(ref r) if in_title => {
                let ch = match r.resolve_char_ref().ok().flatten() {
                    Some(ch) => Some(ch),
                    None => match r.decode().ok()?.as_ref() { "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'), "quot" => Some('"'), "apos" => Some('\''), _ => None },
                };
                if let Some(ch) = ch { title.get_or_insert_with(String::new).push(ch); }
            }
            Event::End(ref e) if e.local_name().as_ref() == b"title" => { in_title = false; }
            Event::Eof => break,
            _ => {}
        }
    }
    let class = class?;
    let kind = match class.strip_prefix("chart:").unwrap_or(&class) {
        "bar" => match (vertical, stacked, percentage) {
            (true, true, true) => ChartKind::BarStacked100,
            (true, true, false) => ChartKind::BarStacked,
            (true, false, _) => ChartKind::BarClustered,
            (false, true, true) => ChartKind::ColumnStacked100,
            (false, true, false) => ChartKind::ColumnStacked,
            (false, false, _) => ChartKind::ColumnClustered,
        },
        "line" => if stacked { ChartKind::LineStacked } else if markers { ChartKind::LineMarkers } else { ChartKind::Line },
        "circle" => ChartKind::Pie,
        "ring" => ChartKind::Doughnut,
        "area" => if percentage { ChartKind::AreaStacked100 } else if stacked { ChartKind::AreaStacked } else { ChartKind::Area },
        "scatter" => if markers { ChartKind::Scatter } else { ChartKind::ScatterLines },
        "bubble" => ChartKind::Bubble,
        "radar" | "filled-radar" => ChartKind::Radar,
        "stock" => ChartKind::Stock,
        _ => ChartKind::ColumnClustered,
    };
    for (s, d) in series.iter_mut().zip(domains) {
        match (kind, d.as_slice()) {
            // A bubble series' values are the sizes; its domains are y, then x.
            (ChartKind::Bubble, [y, rest @ ..]) => {
                s.bubble_sizes = Some(core::mem::replace(&mut s.values, y.clone()));
                if let Some(x) = rest.first() { s.categories = Some(x.clone()); }
            }
            (ChartKind::Scatter | ChartKind::ScatterLines, [x, ..]) => s.categories = Some(x.clone()),
            _ => {}
        }
        if s.categories.is_none() { s.categories = categories.clone(); }
    }
    Some(Chart {
        id,
        kind,
        anchor: Anchor { cell: CellRef::new(cell.0, cell.1), dx: 0.0, dy: 0.0, width: w_pt, height: h_pt, ..Anchor::default() },
        title,
        series,
        legend,
        data_labels: false,
        data_table: None,
        gridlines: true,
        style: 0,
        hole_size: 75,
        first_slice_angle: 0,
        x_title: None,
        y_title: None,
        source: None,
        by_rows: false,
        pivot: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openformula_becomes_excel() {
        assert_eq!(to_excel("of:=SUM([.B2:.B4])").as_deref(), Some("=SUM(B2:B4)"));
        assert_eq!(to_excel("of:=IF([.A1]>0;\"a;b\";[$Other.$C$3])").as_deref(), Some("=IF(A1>0,\"a;b\",Other!$C$3)"));
        assert_eq!(to_excel("of:=['My sheet'.A1:.B2]").as_deref(), Some("='My sheet'!A1:B2"));
        assert_eq!(to_excel("msoxl:=A1+1").as_deref(), Some("=A1+1"));
        assert_eq!(to_excel("of:=\"say \"\"hi\"\";\"").as_deref(), Some("=\"say \"\"hi\"\";\""));
        assert_eq!(to_excel("foo:=X()"), None);
        assert_eq!(to_excel("of:={1;2|3;4}").as_deref(), Some("={1,2;3,4}"));
    }

    #[test]
    fn far_corner_writes_quickly() {
        let mut s = gridcraft_engine::Session::new();
        s.new_workbook();
        s.execute_headless("cell.set", serde_json::json!({ "cell": "XFD1048576", "input": "far" })).unwrap();
        s.execute_headless("cell.set", serde_json::json!({ "cell": "B2", "input": "=1+1" })).unwrap();
        let started = std::time::Instant::now();
        let bytes = write(&s.doc().unwrap().wb).unwrap();
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
        let found = extras(&bytes).unwrap().formulas;
        assert_eq!(found, [Found { sheet: 0, row: 1, col: 1, formula: "=1+1".into() }]);
    }

    #[test]
    fn excel_becomes_openformula_and_back() {
        assert_eq!(to_odf("=SUM(B2:B4)"), "of:=SUM([.B2:.B4])");
        assert_eq!(to_odf("=IF(A1>0,\"a,b\",Other!$C$3)"), "of:=IF([.A1]>0;\"a,b\";[Other.$C$3])");
        assert_eq!(to_odf("='My sheet'!A1:B2*2"), "of:=['My sheet'.A1:.B2]*2");
        assert_eq!(to_odf("=_xlfn.XLOOKUP(A1,A:A,3:3)"), "of:=XLOOKUP([.A1];[.A:.A];[.3:.3])");
        assert_eq!(to_odf("=LOG10(A1)+1.5E+3"), "of:=LOG10([.A1])+1.5E+3");
        assert_eq!(to_odf("={1,2;3,4}"), "of:={1;2|3;4}");
        assert_eq!(to_odf("=Rate*2"), "of:=Rate*2");
        for f in ["=SUM(B2:B4)", "=IF(A1>0,\"a,b\",Other!$C$3)", "='My sheet'!A1:B2*2", "=SUM(A:A)", "={1,2;3,4}", "=\"say \"\"hi\"\"\"&A1", "=AVERAGE($A$1:$A$9)/COUNT(B1:B9)"] {
            assert_eq!(to_excel(&to_odf(f)).as_deref(), Some(f), "{f}");
        }
    }

    #[test]
    fn finds_formulas_with_repeats() {
        let found = extras(include_bytes!("../assets/sample.ods")).unwrap().formulas;
        assert_eq!(found, [Found { sheet: 0, row: 4, col: 1, formula: "=SUM(B2:B4)".into() }]);
    }

    #[test]
    fn strips_openformula_vendor_prefixes() {
        assert_eq!(
            to_excel("of:=COM.MICROSOFT.XLOOKUP([.A1];[.B1:.B5];[.C1:.C5])").as_deref(),
            Some("=XLOOKUP(A1,B1:B5,C1:C5)")
        );
        assert_eq!(
            to_excel("of:=ORG.OPENOFFICE.DATEDIF([.E1];[.E2];\"Y\")").as_deref(),
            Some("=DATEDIF(E1,E2,\"Y\")")
        );
        assert_eq!(
            to_excel("of:=COM.MICROSOFT.TEXTJOIN(\"-\";TRUE();[.A1:.A3])").as_deref(),
            Some("=TEXTJOIN(\"-\",TRUE(),A1:A3)")
        );
        // Inside a string literal, the text stays untouched.
        assert_eq!(
            to_excel("of:=\"COM.MICROSOFT.XLOOKUP(x)\"").as_deref(),
            Some("=\"COM.MICROSOFT.XLOOKUP(x)\"")
        );
        // Multibyte text where a prefix would end mid-character must not panic.
        assert!(to_excel("of:=['日本語日本語'.A1]").is_some());
        assert_eq!(strip_odf_fn_prefixes("日本語日本語+1"), "日本語日本語+1");
    }

    #[test]
    fn parses_standard_odf_chart_content_xml_without_meta() {
        use gridcraft_engine::model::{ChartKind, LegendPos};
        let cases = [
            ("chart:bar", " chart:vertical=\"true\"", ChartKind::BarClustered),
            ("chart:bar", " chart:stacked=\"true\"", ChartKind::ColumnStacked),
            ("chart:bar", " chart:stacked=\"true\" chart:percentage=\"true\"", ChartKind::ColumnStacked100),
            ("chart:line", " chart:symbol-type=\"automatic\"", ChartKind::LineMarkers),
            ("chart:circle", "", ChartKind::Pie),
            ("chart:ring", "", ChartKind::Doughnut),
            ("chart:area", " chart:stacked=\"true\"", ChartKind::AreaStacked),
            ("chart:scatter", " chart:symbol-type=\"automatic\"", ChartKind::Scatter),
            ("chart:radar", "", ChartKind::Radar),
        ];
        for (class, props, expected) in cases {
            let xml = format!(
                "<?xml version=\"1.0\"?>\
                 <office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
                 xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
                 xmlns:chart=\"urn:oasis:names:tc:opendocument:xmlns:chart:1.0\" \
                 xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
                 xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\">\
                 <office:automatic-styles>\
                 <style:style style:name=\"ch1\" style:family=\"chart\"><style:chart-properties{props}/></style:style>\
                 </office:automatic-styles>\
                 <office:body><office:chart>\
                 <chart:chart chart:class=\"{class}\">\
                 <chart:title><text:p>Sales</text:p></chart:title>\
                 <chart:legend chart:legend-position=\"end\"/>\
                 <chart:plot-area chart:style-name=\"ch1\">\
                 <chart:axis chart:dimension=\"x\"><chart:categories table:cell-range-address=\"Sheet1.A2:Sheet1.A4\"/></chart:axis>\
                 <chart:series chart:values-cell-range-address=\"Sheet1.B2:Sheet1.B4\" chart:label-cell-address=\"Sheet1.B1\"/>\
                 </chart:plot-area></chart:chart></office:chart></office:body></office:document-content>"
            );
            let chart = parse_chart_content(&xml, 1, 360.0, 216.0, (1, 3)).expect("parses");
            assert_eq!(chart.kind, expected, "class={class} props={props}");
            assert_eq!(chart.title.as_deref(), Some("Sales"));
            assert_eq!(chart.legend, LegendPos::Right);
            assert_eq!(chart.series.len(), 1);
            assert_eq!(chart.series[0].values, "Sheet1!B2:B4");
            assert_eq!(chart.series[0].categories.as_deref(), Some("Sheet1!A2:A4"));
            assert_eq!(chart.series[0].name.as_deref(), Some("Sheet1!B1"));
        }
    }

    #[test]
    fn scatter_x_comes_from_its_domain_and_hrefs_are_unescaped() {
        let xml = "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:chart=\"urn:oasis:names:tc:opendocument:xmlns:chart:1.0\" xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\"><office:body><office:chart><chart:chart chart:class=\"chart:scatter\"><chart:plot-area><chart:series chart:values-cell-range-address=\"$'My data'.B1:$'My data'.B3\"><chart:domain table:cell-range-address=\"$'My data'.A1:$'My data'.A3\"/></chart:series></chart:plot-area></chart:chart></office:chart></office:body></office:document-content>";
        let chart = parse_chart_content(xml, 1, 360.0, 216.0, (4, 2)).expect("parses");
        assert_eq!(chart.series[0].values, "'My data'!B1:B3");
        assert_eq!(chart.series[0].categories.as_deref(), Some("'My data'!A1:A3"));
        assert_eq!((chart.anchor.cell.row, chart.anchor.cell.col), (4, 2));
        assert_eq!(percent_decode("Object%201"), "Object 1");
        assert_eq!(percent_decode("100%"), "100%");
    }
}
