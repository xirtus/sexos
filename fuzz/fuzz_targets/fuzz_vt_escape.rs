// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_vt::{Parser, Point, Screen, SelectionMode};

fuzz_target!(|data: &[u8]| {
    if data.len() < 3 || data.len() > 32768 {
        return;
    }

    let cols = 2 + ((data[0] as usize) % 96);
    let rows = 1 + ((data[1] as usize) % 32);
    let chunk_seed = (data[2] as usize).max(1);
    let payload = &data[3..];

    let mut screen = Screen::new(cols, rows);
    screen.set_history_max(64);
    let mut parser = Parser::new();

    // Feed bytes in variable chunks to exercise split UTF-8, CSI, OSC, Sixel DCS, and Kitty APC.
    let mut offset = 0usize;
    let mut step = chunk_seed.min(64);
    while offset < payload.len() {
        let end = (offset + step).min(payload.len());
        screen.feed(&mut parser, &payload[offset..end]);
        offset = end;
        step = ((step.wrapping_mul(3) + 1) % 73).max(1);

        let (cx, cy) = screen.cursor();
        assert!(cx < screen.cols());
        assert!(cy < screen.rows());
    }

    // Drain terminal replies, titles, bells, dirty flags, and visible text.
    let _ = screen.take_replies();
    let _ = screen.take_title();
    let _ = screen.take_bells();
    let _ = screen.take_dirty();
    let _ = screen.text();

    // Exercise scrollback view, selection modes, and resize under arbitrary terminal state.
    screen.scroll_view(4);
    let p0 = screen.point_at(0, 0);
    let p1 = screen.point_at(screen.cols().saturating_sub(1), screen.rows().saturating_sub(1));
    for mode in [SelectionMode::Char, SelectionMode::Line, SelectionMode::Block] {
        screen.select_mode(p0, p1, mode);
        let _ = screen.selection_text();
    }
    let _ = screen.word_at(Point { row: p0.row, col: p0.col });
    screen.clear_selection();

    let new_cols = 2 + ((data[1] as usize) % 80);
    let new_rows = 1 + ((data[0] as usize) % 24);
    screen.resize(new_cols, new_rows);
    let (cx, cy) = screen.cursor();
    assert!(cx < screen.cols());
    assert!(cy < screen.rows());
});
