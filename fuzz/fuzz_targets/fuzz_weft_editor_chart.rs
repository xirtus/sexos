// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use weft::chart_widget::{
    compute_nice_scale, AxisBounds, ChartSeries, ChartWidget, DataPoint, LegendPosition,
    SeriesKind,
};
use weft::code_editor::{tokenize, CodeEditorModel, Cursor, IndentConfig, Language};
use weft::geom::{Point, Rect};
use weft::theme::Color;

const MAX_INPUT_LEN: usize = 4096;
const MAX_DOC_BYTES: usize = 8192;
const MAX_CURSORS: usize = 16;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_u16(&mut self) -> u16 {
        let lo = self.next_u8() as u16;
        let hi = self.next_u8() as u16;
        lo | (hi << 8)
    }

    fn next_i16(&mut self) -> i16 {
        self.next_u16() as i16
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_str(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len + 1);
        let take = len.min(self.remaining());
        let slice = &self.data[self.pos..self.pos + take];
        self.pos += take;
        String::from_utf8_lossy(slice).into_owned()
    }

    fn rest_str(&mut self) -> String {
        let slice = &self.data[self.pos..];
        self.pos = self.data.len();
        String::from_utf8_lossy(slice).into_owned()
    }

    /// Generates a mix of finite, extreme, and special f64 values for axis/data fuzzing.
    fn next_f64_mixed(&mut self) -> f64 {
        let tag = self.next_u8();
        match tag % 16 {
            0 => 0.0,
            1 => -0.0,
            2 => f64::NAN,
            3 => f64::INFINITY,
            4 => f64::NEG_INFINITY,
            5 => 1e-12,
            6 => -1e-12,
            7 => 1e12,
            8 => -1e12,
            _ => (self.next_i16() as f64) / 16.0,
        }
    }

    /// Generates finite UI geometry coordinates in a bounded range.
    fn next_finite_f32(&mut self, min: f32, max: f32) -> f32 {
        let t = (self.next_u16() as f32) / (u16::MAX as f32);
        min + t * (max - min)
    }
}

fn pick_language(sel: u8) -> Language {
    match sel % 5 {
        0 => Language::Plain,
        1 => Language::Rust,
        2 => Language::JavaScript,
        3 => Language::Json,
        _ => Language::Toml,
    }
}

fn pick_series_kind(sel: u8) -> SeriesKind {
    match sel % 4 {
        0 => SeriesKind::Line,
        1 => SeriesKind::Area,
        2 => SeriesKind::Bar,
        _ => SeriesKind::Sparkline,
    }
}

fn pick_legend_pos(sel: u8) -> LegendPosition {
    match sel % 4 {
        0 => LegendPosition::Top,
        1 => LegendPosition::Bottom,
        2 => LegendPosition::Right,
        _ => LegendPosition::Hidden,
    }
}

fn fuzz_code_editor(cur: &mut ByteCursor<'_>) {
    let lang = pick_language(cur.next_u8());
    let init_text = cur.next_str(128);
    let mut model = CodeEditorModel::new(&init_text, lang);

    let mut ts: u64 = 100;
    let ops = (cur.next_u8() as usize % 64).max(1);

    for _ in 0..ops {
        if cur.remaining() == 0 {
            break;
        }
        let op = cur.next_u8() % 17;
        ts = ts.saturating_add((cur.next_u16() as u64) % 1200);
        let doc_len = model.len();

        match op {
            0 => {
                // Insert text at all cursors (bounded doc size).
                let text = cur.next_str(24);
                let projected = doc_len.saturating_add(text.len().saturating_mul(model.cursors().len()));
                if projected <= MAX_DOC_BYTES {
                    let _ = model.insert(&text, ts);
                }
            }
            1 => {
                // Insert auto-indented newline.
                if doc_len.saturating_add(model.cursors().len() * 16) <= MAX_DOC_BYTES {
                    let _ = model.insert_newline(ts);
                }
            }
            2 => {
                let _ = model.backspace(ts);
            }
            3 => {
                let _ = model.delete_forward(ts);
            }
            4 => {
                // Set single cursor/selection.
                let a = (cur.next_u16() as usize) % doc_len.saturating_add(2);
                let h = (cur.next_u16() as usize) % doc_len.saturating_add(2);
                model.set_cursor(Cursor::selection(a, h));
            }
            5 => {
                // Add additional cursor (bounded count).
                if model.cursors().len() < MAX_CURSORS {
                    let a = (cur.next_u16() as usize) % doc_len.saturating_add(2);
                    let h = if cur.next_bool() {
                        a
                    } else {
                        (cur.next_u16() as usize) % doc_len.saturating_add(2)
                    };
                    model.add_cursor(Cursor::selection(a, h));
                }
            }
            6 => {
                // Add cursor at (line, col).
                if model.cursors().len() < MAX_CURSORS {
                    let line = (cur.next_u8() as usize) % model.line_count().saturating_add(2);
                    let col = cur.next_u8() as usize;
                    model.add_cursor_at_line_col(line, col);
                }
            }
            7 => {
                model.clear_extra_cursors();
            }
            8 => {
                model.select_all();
            }
            9 => {
                let _ = model.undo();
            }
            10 => {
                let _ = model.redo();
            }
            11 => {
                model.break_undo_group();
                model.set_coalesce_window_ms((cur.next_u16() as u64) % 2000);
            }
            12 => {
                let new_lang = pick_language(cur.next_u8());
                model.set_language(new_lang);
                let tab_width = ((cur.next_u8() as usize) % 8).max(1);
                model.set_indent_config(IndentConfig {
                    tab_width,
                    use_tabs: cur.next_bool(),
                });
            }
            13 => {
                // Bracket matching at arbitrary offset.
                let off = (cur.next_u16() as usize) % doc_len.saturating_add(4);
                let _ = model.match_bracket_at(off);
            }
            14 => {
                // Configure gutter metrics.
                let min_digits = ((cur.next_u8() as usize) % 6).max(1);
                let digit_w = cur.next_finite_f32(1.0, 24.0);
                let pad_x = cur.next_finite_f32(0.0, 16.0);
                let line_h = cur.next_finite_f32(-4.0, 48.0);
                let scroll_y = cur.next_finite_f32(-50.0, 5000.0);
                let vp_h = cur.next_finite_f32(-10.0, 2000.0);
                model.configure_gutter(min_digits, digit_w, pad_x, line_h, scroll_y, vp_h);
                let _ = model.gutter_metrics();
            }
            15 => {
                // PieceTable queries & char-boundary clamped slicing.
                let buf = model.buffer();
                let off = (cur.next_u16() as usize) % buf.len().saturating_add(4);
                let _ = buf.offset_to_line_col(off);
                let prev = buf.prev_char_boundary(off);
                let next = buf.next_char_boundary(off);
                let _ = buf.char_at(prev);
                let _ = buf.slice(prev, next);
                let line = (cur.next_u8() as usize) % buf.line_count().saturating_add(2);
                let _ = model.line_text(line);
                let _ = (buf.piece_count(), model.undo_len(), model.redo_len());
            }
            _ => {
                model.merge_cursors();
            }
        }
    }

    // Exercise tokenizer on final document across its language.
    let final_text = model.text();
    let tokens = tokenize(model.language(), &final_text);
    let _ = tokens.len();
}

fn fuzz_tokenizer_and_brackets(cur: &mut ByteCursor<'_>) {
    let source = cur.rest_str();
    for lang in [
        Language::Plain,
        Language::Rust,
        Language::JavaScript,
        Language::Json,
        Language::Toml,
    ] {
        let tokens = tokenize(lang, &source);
        let _ = tokens.len();
    }

    let model = CodeEditorModel::new(&source, Language::Rust);
    let len = model.len();
    let step = (len / 16).max(1);
    let mut off = 0usize;
    while off <= len {
        let _ = model.match_bracket_at(off);
        off = off.saturating_add(step);
    }
    let _ = model.match_bracket_at(len.saturating_add(10));
}

fn fuzz_chart_widget(cur: &mut ByteCursor<'_>) {
    let title = cur.next_str(24);
    let mut chart = ChartWidget::new(title);
    chart.set_legend_position(pick_legend_pos(cur.next_u8()));
    chart.set_target_ticks(
        (cur.next_u8() as usize) % 24,
        (cur.next_u8() as usize) % 24,
    );
    chart.set_include_zero_y(cur.next_bool());
    chart.show_axes = cur.next_bool();

    if cur.next_bool() {
        let a = cur.next_f64_mixed();
        let b = cur.next_f64_mixed();
        if a.is_finite() && b.is_finite() {
            chart.set_x_bounds(Some(AxisBounds::new(a, b)));
        }
    }
    if cur.next_bool() {
        let a = cur.next_f64_mixed();
        let b = cur.next_f64_mixed();
        if a.is_finite() && b.is_finite() {
            chart.set_y_bounds(Some(AxisBounds::new(a, b)));
        }
    }

    // Direct nice-scale fuzzing with arbitrary mixed floats (including NaN/Inf).
    for _ in 0..4 {
        let lo = cur.next_f64_mixed();
        let hi = cur.next_f64_mixed();
        let target = (cur.next_u8() as usize) % 32;
        let (bounds, ticks) = compute_nice_scale(lo, hi, target);
        let _ = bounds.normalize(cur.next_f64_mixed());
        let _ = ticks.len();
    }

    let series_count = (cur.next_u8() as usize) % 6;
    for s_idx in 0..series_count {
        if cur.remaining() == 0 {
            break;
        }
        let kind = pick_series_kind(cur.next_u8());
        let color = Color::rgb(cur.next_u8(), cur.next_u8(), cur.next_u8());
        let label = cur.next_str(16);
        let pt_count = (cur.next_u8() as usize) % 24;
        let mut points = Vec::with_capacity(pt_count);
        for _ in 0..pt_count {
            if cur.remaining() == 0 {
                break;
            }
            points.push(DataPoint::new(cur.next_f64_mixed(), cur.next_f64_mixed()));
        }
        let mut s = ChartSeries::new(format!("s{s_idx}"), label, kind, color, points);
        s.visible = cur.next_bool();
        s.stroke_width = cur.next_finite_f32(0.0, 12.0);
        chart.add_series(s);
    }

    // Toggle a couple of series (including out-of-bounds index).
    let _ = chart.toggle_series(cur.next_u8() as usize);
    let _ = chart.toggle_series(0);

    // Layout with varied finite bounds (including zero/negative/tiny/large).
    let bx = cur.next_finite_f32(-200.0, 200.0);
    let by = cur.next_finite_f32(-200.0, 200.0);
    let bw = cur.next_finite_f32(-50.0, 1600.0);
    let bh = cur.next_finite_f32(-50.0, 1200.0);
    let bounds = Rect::new(bx, by, bw, bh);

    let layout = chart.layout(bounds);

    // Hit-test legend, nearest_point, and crosshair_at with varied probes.
    for _ in 0..8 {
        if cur.remaining() == 0 {
            break;
        }
        let px = cur.next_finite_f32(-250.0, 1800.0);
        let py = cur.next_finite_f32(-250.0, 1400.0);
        let probe = Point::new(px, py);
        let radius = cur.next_finite_f32(-10.0, 500.0);
        let _ = layout.nearest_point(probe, radius);
        let _ = layout.crosshair_at(probe, radius);
        let _ = layout.hit_test_legend(probe);
    }

    // Also probe center of plot_rect and each legend item center directly.
    let center = Point::new(
        layout.plot_rect.x + layout.plot_rect.w * 0.5,
        layout.plot_rect.y + layout.plot_rect.h * 0.5,
    );
    let _ = layout.crosshair_at(center, 24.0);
    for item in &layout.legend.items {
        let lp = Point::new(
            item.bounds.x + item.bounds.w * 0.5,
            item.bounds.y + item.bounds.h * 0.5,
        );
        let _ = layout.hit_test_legend(lp);
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    let bounded = &data[..data.len().min(MAX_INPUT_LEN)];
    let mut cur = ByteCursor::new(bounded);
    let mode = cur.next_u8() % 4;
    match mode {
        0 => fuzz_code_editor(&mut cur),
        1 => fuzz_tokenizer_and_brackets(&mut cur),
        2 => fuzz_chart_widget(&mut cur),
        _ => {
            fuzz_code_editor(&mut cur);
            let mut cur2 = ByteCursor::new(bounded);
            let _ = cur2.next_u8();
            fuzz_chart_widget(&mut cur2);
        }
    }
});
