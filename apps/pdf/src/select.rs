// SPDX-License-Identifier: GPL-3.0-only
//! Text selection on a PDF page: hit-testing shown-space coordinates against extracted
//! character boxes, dragging a selection range, double-click word selection, copying
//! selected text, and turning a selection into line rectangles for drawing or highlights.
use crate::marks;
use crate::text::PageText;

/// An active character-range selection on a single page.
/// `anchor` is where the drag began; `focus` is where the pointer currently is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub page: usize,
    pub anchor: usize,
    pub focus: usize,
}

impl Selection {
    /// Ordered inclusive character index range `(start, end)`.
    pub fn ordered(&self) -> (usize, usize) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    /// The selected text from `page`, clamped to the page's character length.
    pub fn text(&self, page: &PageText) -> String {
        if page.chars.is_empty() {
            return String::new();
        }
        let (start, end) = self.ordered();
        let end = end.min(page.chars.len() - 1);
        if start > end {
            return String::new();
        }
        page.chars[start..=end].iter().collect()
    }

    /// Merged per-line rectangles in shown coordinates `[left, top, right, bottom]`
    /// for painting the selection highlight or creating a PDF Highlight annotation.
    pub fn rects(&self, page: &PageText) -> Vec<[f64; 4]> {
        if page.boxes.is_empty() {
            return Vec::new();
        }
        let (start, end) = self.ordered();
        let end = end.min(page.boxes.len() - 1);
        if start > end {
            return Vec::new();
        }
        let boxes: Vec<[f64; 4]> = (start..=end)
            .filter(|&i| !page.chars.get(i).is_some_and(|c| *c == '\n'))
            .map(|i| {
                let b = page.boxes[i];
                [b.x0, b.y0, b.x1, b.y1]
            })
            .collect();
        marks::line_rects(&boxes)
    }

    /// Selects the whole word surrounding character index `at` (for double-click).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn word_at(page: usize, text: &PageText, at: usize) -> Option<Self> {
        let c = *text.chars.get(at)?;
        let is_word = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '-';
        if !is_word(c) {
            return Some(Selection { page, anchor: at, focus: at });
        }
        let mut start = at;
        while start > 0 && is_word(text.chars[start - 1]) {
            start -= 1;
        }
        let mut end = at;
        while end + 1 < text.chars.len() && is_word(text.chars[end + 1]) {
            end += 1;
        }
        Some(Selection { page, anchor: start, focus: end })
    }

    /// Selects every character on the page (`Ctrl+A`).
    pub fn all(page: usize, text: &PageText) -> Option<Self> {
        if text.chars.is_empty() {
            return None;
        }
        Some(Selection { page, anchor: 0, focus: text.chars.len() - 1 })
    }
}

/// Finds the character index closest to shown-space point `(x, y)` (in PDF points).
///
/// Prefers an exact (or 1.5 pt padded) hit inside a character's box, then the closest
/// character on the same line, and finally the nearest character within `max_dist` points
/// so dragging across inter-line gaps stays smooth.
pub fn hit_test(page: &PageText, x: f64, y: f64) -> Option<usize> {
    if page.boxes.is_empty() {
        return None;
    }
    const PAD: f64 = 1.5;
    const LINE_TOL: f64 = 4.0;
    const MAX_DIST_SQ: f64 = 36.0 * 36.0;

    let mut best_inside: Option<(usize, bool, f64)> = None;
    let mut best_line: Option<(usize, f64)> = None;
    let mut best_any: Option<(usize, f64)> = None;

    for (i, (&ch, b)) in page.chars.iter().zip(&page.boxes).enumerate() {
        if ch == '\n' {
            continue;
        }
        // Direct hit inside padded glyph box: among overlapping boxes, prefer non-whitespace
        // and the box whose center is closest to (x, y).
        if x >= b.x0 - PAD && x <= b.x1 + PAD && y >= b.y0 - PAD && y <= b.y1 + PAD {
            let cx = (b.x0 + b.x1) * 0.5;
            let cy = (b.y0 + b.y1) * 0.5;
            let d2 = (x - cx) * (x - cx) + (y - cy) * (y - cy);
            let visible = !ch.is_whitespace();
            let better = match best_inside {
                None => true,
                Some((_, b_vis, b_d2)) => (visible && !b_vis) || (visible == b_vis && d2 < b_d2),
            };
            if better {
                best_inside = Some((i, visible, d2));
            }
            continue;
        }
        let dx = if x < b.x0 { b.x0 - x } else if x > b.x1 { x - b.x1 } else { 0.0 };
        let dy = if y < b.y0 { b.y0 - y } else if y > b.y1 { y - b.y1 } else { 0.0 };
        if y >= b.y0 - LINE_TOL && y <= b.y1 + LINE_TOL {
            let d = dx;
            if best_line.is_none_or(|(_, bd)| d < bd) {
                best_line = Some((i, d));
            }
        }
        let d2 = dx * dx + dy * dy;
        if d2 <= MAX_DIST_SQ && best_any.is_none_or(|(_, bd)| d2 < bd) {
            best_any = Some((i, d2));
        }
    }

    best_inside
        .map(|(i, _, _)| i)
        .or_else(|| best_line.map(|(i, _)| i))
        .or_else(|| best_any.map(|(i, _)| i))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hayro::hayro_syntax::Pdf;
    use vellum_edit::{AnnotKind, AnnotStyle, Editor, NewAnnot, NoteIcon};

    const FIND10: &[u8] = include_bytes!("../../../tests/fixtures/pdf/find10.pdf");
    const FORM: &[u8] = include_bytes!("../../../tests/fixtures/pdf/form1.pdf");

    #[test]
    fn hit_tests_selects_words_and_lines() {
        let pdf = Pdf::new(FIND10.to_vec()).expect("parses");
        let text = crate::text::page_text(&pdf.pages()[6]);
        let hits = crate::search::hits(&[text.chars.clone()], "zanzibar");
        assert_eq!(hits.len(), 1);
        let at = hits[0].at;
        let first_box = text.boxes[at];
        let last_box = text.boxes[at + 7];

        // Clicking inside the first letter of "zanzibar" hits that character.
        let hit_start = hit_test(&text, (first_box.x0 + first_box.x1) * 0.5, (first_box.y0 + first_box.y1) * 0.5).unwrap();
        let hit_end = hit_test(&text, (last_box.x0 + last_box.x1) * 0.5, (last_box.y0 + last_box.y1) * 0.5).unwrap();
        let sel = Selection { page: 6, anchor: hit_start, focus: hit_end };
        assert_eq!(sel.text(&text).to_ascii_lowercase(), "zanzibar");

        // Backward drag (focus < anchor) produces the exact same text and rects.
        let rev = Selection { page: 6, anchor: hit_end, focus: hit_start };
        assert_eq!(rev.text(&text), sel.text(&text));
        assert_eq!(rev.rects(&text), sel.rects(&text));
        assert_eq!(sel.rects(&text).len(), 1);

        // Double-click word selection selects the full word from any interior character.
        let word = Selection::word_at(6, &text, at + 3).unwrap();
        assert_eq!(word.text(&text).to_ascii_lowercase(), "zanzibar");

        // Select all covers the entire page.
        let all = Selection::all(6, &text).unwrap();
        assert!(all.text(&text).contains("Page 7 of 10"));
        assert!(all.rects(&text).len() >= 3);
    }

    #[test]
    fn drag_selection_persists_as_highlight_underline_and_note() {
        let pdf = Pdf::new(FORM.to_vec()).expect("parses");
        let text = crate::text::page_text(&pdf.pages()[0]);
        let hits = crate::search::hits(&[text.chars.clone()], "parakeet");
        assert_eq!(hits.len(), 1);
        let sel = Selection::word_at(0, &text, hits[0].at + 2).unwrap();
        assert_eq!(sel.text(&text).to_ascii_lowercase(), "parakeet");
        let shown_rects = sel.rects(&text);
        assert_eq!(shown_rects.len(), 1);

        let mut ed = Editor::open(FORM.to_vec()).unwrap();
        let info = ed.page_info(0).unwrap();
        let user_rects: Vec<[f64; 4]> = shown_rects.iter().map(|r| marks::rect_to_user(&info, *r)).collect();

        // Persist Highlight, Underline, StrikeOut, and Note from the selection.
        let style = AnnotStyle {
            author: Some("Vellum".into()),
            contents: Some(sel.text(&text)),
            date: Some(marks::date(1_794_648_605)),
            ..AnnotStyle::default()
        };
        ed.add_annotation(0, &NewAnnot { kind: AnnotKind::Highlight { rects: user_rects.clone() }, style: style.clone() }).unwrap();
        ed.add_annotation(0, &NewAnnot { kind: AnnotKind::Underline { rects: user_rects.clone() }, style: style.clone() }).unwrap();
        ed.add_annotation(0, &NewAnnot { kind: AnnotKind::StrikeOut { rects: user_rects }, style: style.clone() }).unwrap();
        let note_at = marks::to_user(&info, (shown_rects[0][2] + 2.0, shown_rects[0][1]));
        ed.add_annotation(0, &NewAnnot {
            kind: AnnotKind::Note { at: note_at, icon: NoteIcon::Comment },
            style: AnnotStyle { contents: Some("selected note".into()), ..style },
        }).unwrap();

        let saved = ed.save_incremental().unwrap();
        assert!(saved.starts_with(FORM));

        // Reopen and verify every annotation and its metadata survived intact.
        let reopened = Editor::open(saved).unwrap();
        let annots = reopened.annotations(0).unwrap();
        let subtypes: Vec<&str> = annots.iter().map(|a| a.subtype.as_str()).collect();
        assert!(subtypes.contains(&"Highlight"), "{subtypes:?}");
        assert!(subtypes.contains(&"Underline"), "{subtypes:?}");
        assert!(subtypes.contains(&"StrikeOut"), "{subtypes:?}");
        assert!(subtypes.contains(&"Text"), "{subtypes:?}");
        let note = annots.iter().find(|a| a.subtype == "Text").unwrap();
        assert_eq!(note.contents.as_deref(), Some("selected note"));
        assert_eq!(note.author.as_deref(), Some("Vellum"));
        let hl = annots.iter().find(|a| a.subtype == "Highlight").unwrap();
        assert_eq!(hl.quad_points.len(), 8);
    }
}
