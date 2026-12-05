// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use weft::{
    Button, Color, Key, Pointer, PointerKind, QuickOpen, QuickOpenItem, QuickOpenKind, Rect,
    ShortcutBinding, ShortcutCategory, ShortcutRegistry, SplitAxis, SplitPane, SplitView, Theme,
    ThemePreset,
};

const EPS: f32 = 1e-2;

fn assert_rect_finite_nonneg(r: Rect, label: &str) {
    assert!(
        r.x.is_finite() && r.y.is_finite() && r.w.is_finite() && r.h.is_finite(),
        "{label} has non-finite coordinates: {r:?}"
    );
    assert!(r.w >= 0.0 && r.h >= 0.0, "{label} has negative extent: {r:?}");
}

fn assert_rect_within(inner: Rect, bounds: Rect, label: &str) {
    assert_rect_finite_nonneg(inner, label);
    assert!(
        inner.x >= bounds.x - EPS && inner.y >= bounds.y - EPS,
        "{label} {inner:?} starts outside bounds {bounds:?}"
    );
    assert!(
        inner.right() <= bounds.right() + EPS && inner.bottom() <= bounds.bottom() + EPS,
        "{label} {inner:?} extends past bounds {bounds:?}"
    );
}

fn check_split_layout(split: &SplitView, bounds: Rect) {
    let ratio = split.ratio();
    assert!(
        ratio.is_finite() && (0.0..=1.0).contains(&ratio),
        "SplitView ratio out of [0, 1]: {ratio}"
    );

    let layout = split.layout(bounds);
    if bounds.is_empty() {
        assert_eq!(layout.primary, Rect::ZERO);
        assert_eq!(layout.divider, Rect::ZERO);
        assert_eq!(layout.secondary, Rect::ZERO);
        return;
    }

    assert_rect_within(layout.primary, bounds, "primary");
    assert_rect_within(layout.divider, bounds, "divider");
    assert_rect_within(layout.secondary, bounds, "secondary");

    let hit = split.divider_hit_rect(bounds);
    if !hit.is_empty() {
        assert_rect_within(hit, bounds, "divider_hit_rect");
    }
}

fn fuzz_split_view(data: &[u8]) {
    if data.len() < 8 {
        return;
    }

    let axis = if data[0] & 1 == 0 {
        SplitAxis::Horizontal
    } else {
        SplitAxis::Vertical
    };
    let init_ratio = (data[1] as f32) / 255.0;
    let min_primary = f32::from(data[2]) * 2.0;
    let min_secondary = f32::from(data[3]) * 2.0;
    let divider_px = f32::from(data[4] % 32);
    let hit_slop = f32::from(data[5] % 16);

    let mut split = SplitView::new(axis)
        .with_ratio(init_ratio)
        .with_min_panes(min_primary, min_secondary)
        .with_divider_thickness(divider_px)
        .with_hit_slop(hit_slop);

    let mut bounds = Rect::new(
        f32::from(data[6]) - 64.0,
        f32::from(data[7]) - 64.0,
        f32::from(data[6]) * 4.0,
        f32::from(data[7]) * 4.0,
    );
    check_split_layout(&split, bounds);

    let mut now_ms: u64 = 100;
    for chunk in data[8..].chunks(4).take(48) {
        let op = chunk[0] % 10;
        let a = chunk.get(1).copied().unwrap_or(0);
        let b = chunk.get(2).copied().unwrap_or(0);
        let c = chunk.get(3).copied().unwrap_or(0);
        now_ms = now_ms.saturating_add(u64::from(c) * 4);

        match op {
            0 => {
                // Resize container bounds (including zero-size edge cases).
                let w = if a == 0 { 0.0 } else { f32::from(a) * 6.0 };
                let h = if b == 0 { 0.0 } else { f32::from(b) * 6.0 };
                bounds = Rect::new(bounds.x, bounds.y, w, h);
            }
            1 => {
                // Arbitrary ratio update including NaN/out-of-range inputs.
                let r = match a {
                    0 => f32::NAN,
                    1 => f32::INFINITY,
                    2 => f32::NEG_INFINITY,
                    _ => (f32::from(a) - 64.0) / 128.0,
                };
                let _ = split.set_ratio(r, bounds);
            }
            2 => {
                // Pointer down on or near divider.
                let hit = split.divider_hit_rect(bounds);
                let (x, y) = if !hit.is_empty() && (a & 1 == 0) {
                    (hit.x + hit.w * 0.5, hit.y + hit.h * 0.5)
                } else {
                    (bounds.x + f32::from(a) * 4.0, bounds.y + f32::from(b) * 4.0)
                };
                let btn = match c % 3 {
                    0 => Button::Left,
                    1 => Button::Right,
                    _ => Button::Middle,
                };
                let _ = split.handle_pointer(
                    Pointer { x, y, kind: PointerKind::Down(btn) },
                    bounds,
                    now_ms,
                );
            }
            3 => {
                // Pointer move across or outside bounds.
                let x = bounds.x - 100.0 + f32::from(a) * 6.0;
                let y = bounds.y - 100.0 + f32::from(b) * 6.0;
                let _ = split.handle_pointer(
                    Pointer { x, y, kind: PointerKind::Move },
                    bounds,
                    now_ms,
                );
            }
            4 => {
                let x = bounds.x + f32::from(a) * 4.0;
                let y = bounds.y + f32::from(b) * 4.0;
                let _ = split.handle_pointer(
                    Pointer { x, y, kind: PointerKind::Up(Button::Left) },
                    bounds,
                    now_ms,
                );
            }
            5 => {
                let _ = split.handle_pointer(
                    Pointer { x: 0.0, y: 0.0, kind: PointerKind::Leave },
                    bounds,
                    now_ms,
                );
            }
            6 => {
                let pane = if a & 1 == 0 { SplitPane::Primary } else { SplitPane::Secondary };
                let _ = split.collapse(pane);
            }
            7 => {
                let _ = split.expand();
            }
            8 => {
                let pane = if a & 1 == 0 { SplitPane::Primary } else { SplitPane::Secondary };
                let _ = split.toggle_collapse(pane);
            }
            _ => {
                if a & 1 == 0 {
                    let _ = split.snap_to_center(bounds);
                } else {
                    let _ = split.cancel_drag();
                }
            }
        }

        check_split_layout(&split, bounds);
    }
}

fn check_quick_open_invariants(qo: &QuickOpen) {
    let items = qo.items();
    let results = qo.results();
    assert!(results.len() <= items.len());

    let commands_only = qo.query().starts_with('>');
    for w in results.windows(2) {
        assert!(
            w[0].score > w[1].score || (w[0].score == w[1].score && w[0].index < w[1].index),
            "QuickOpen results not deterministically sorted"
        );
    }
    for m in results {
        let item = &items[m.index];
        if commands_only {
            assert_eq!(
                item.kind,
                QuickOpenKind::Command,
                "command-only query matched non-command item"
            );
        }
        let title_chars = item.title.chars().count();
        let mut prev: Option<usize> = None;
        for &pos in &m.matched_positions {
            assert!(pos < title_chars, "matched position {pos} >= title_chars {title_chars}");
            if let Some(p) = prev {
                assert!(pos > p, "matched positions must be strictly increasing");
            }
            prev = Some(pos);
        }
    }

    if results.is_empty() {
        assert_eq!(qo.selected_index(), 0);
        assert!(qo.selected_item().is_none());
    } else {
        assert!(qo.selected_index() < results.len());
        assert!(qo.selected_item().is_some());
    }
}

fn fuzz_quick_open(data: &[u8]) {
    let text = String::from_utf8_lossy(&data[..data.len().min(512)]);
    let mut qo = QuickOpen::new();
    let mut items = vec![
        QuickOpenItem::file("src/kernel/scheduler.rs").with_keywords("task cpu"),
        QuickOpenItem::file("crates/weft/src/split_view.rs").with_keywords("pane divider"),
        QuickOpenItem::command("weft.cheatsheet", "Keyboard Shortcuts").with_keywords("help keys"),
        QuickOpenItem::command("app.save", "Save Document").with_subtitle("Ctrl+S"),
        QuickOpenItem::file("README.md").with_kind(QuickOpenKind::Recent),
    ];
    for (idx, part) in text.split('\n').take(8).enumerate() {
        let trimmed = &part[..part.len().min(64)];
        if idx % 2 == 0 {
            items.push(QuickOpenItem::file(trimmed).with_keywords(trimmed));
        } else {
            items.push(QuickOpenItem::command(format!("fuzz.{idx}"), trimmed));
        }
    }
    qo.set_items(items);
    check_quick_open_invariants(&qo);

    if data.first().copied().unwrap_or(0) & 1 == 0 {
        qo.open();
    } else {
        qo.open_commands();
    }
    check_quick_open_invariants(&qo);

    // Direct fuzzy query test (both normal and `>` command-mode).
    let q_slice = &text[..text.len().min(48)];
    qo.set_query(q_slice);
    check_quick_open_invariants(&qo);
    qo.set_query(&format!(">{q_slice}"));
    check_quick_open_invariants(&qo);

    // Nav and typing event sequence.
    qo.open();
    for &b in data.iter().take(64) {
        let key = match b % 12 {
            0 => Key::new(weft::input::code::UP),
            1 => Key::new(weft::input::code::DOWN),
            2 => Key::new(weft::input::code::BACKSPACE),
            3 => Key::new(weft::input::code::ENTER),
            4 => Key::new(weft::input::code::ESCAPE),
            5 => Key::new(weft::input::code::TAB),
            6 => Key::typed('>'),
            _ => {
                let ch = (b'a' + (b % 26)) as char;
                Key::typed(ch)
            }
        };
        let _ = qo.handle_key(key);
        if !qo.is_open() {
            qo.open();
        }
        if b & 0x40 != 0 {
            qo.move_selection(if b & 0x80 != 0 { -3 } else { 3 });
        }
        check_quick_open_invariants(&qo);
    }
}

fn fuzz_shortcut_registry(data: &[u8]) {
    let text = String::from_utf8_lossy(&data[..data.len().min(512)]);
    let mut reg = ShortcutRegistry::with_sexos_defaults();
    let cats = ShortcutCategory::all();

    for (idx, line) in text.lines().take(10).enumerate() {
        let s = &line[..line.len().min(48)];
        let cat = cats[idx % cats.len()];
        let mut binding = ShortcutBinding::new(format!("Ctrl+{idx}"), s, cat).with_description(s);
        if idx % 2 == 0 {
            binding = binding.with_command(format!("fuzz.cmd.{idx}"));
        }
        reg.register(binding);
    }

    let query = &text[..text.len().min(48)];
    let filtered = reg.filter(query);
    assert!(filtered.len() <= reg.len());

    let grouped = reg.grouped(query);
    let grouped_total: usize = grouped.iter().map(|(_, v)| v.len()).sum();
    assert_eq!(grouped_total, filtered.len());

    // Exercise 1-col (narrow / degenerate) and 2-col (wide) layouts.
    let w_fuzz = f32::from(data.first().copied().unwrap_or(0)) * 8.0;
    let h_fuzz = f32::from(data.get(1).copied().unwrap_or(0)) * 6.0;
    let viewports = [
        Rect::new(0.0, 0.0, 0.0, 0.0),
        Rect::new(0.0, 0.0, 520.0, 600.0),
        Rect::new(0.0, 0.0, 1280.0, 800.0),
        Rect::new(16.0, 16.0, w_fuzz, h_fuzz),
    ];

    for vp in viewports {
        let layout = reg.layout(vp, query);
        assert!(layout.columns == 1 || layout.columns == 2);
        assert_eq!(layout.total_matches, filtered.len());
        assert_rect_finite_nonneg(layout.bounds, "cheatsheet.bounds");
        assert_rect_finite_nonneg(layout.search_rect, "cheatsheet.search_rect");
        assert!(
            layout.content_height.is_finite() && layout.content_height >= 0.0,
            "invalid content_height: {}",
            layout.content_height
        );
        assert!(
            layout.bounds.w <= vp.w.max(0.0) + EPS && layout.bounds.h <= vp.h.max(0.0) + EPS,
            "cheatsheet bounds {:?} exceeded viewport {:?}",
            layout.bounds,
            vp
        );
        for sec in &layout.sections {
            assert_rect_finite_nonneg(sec.header_rect, "section.header_rect");
            if layout.bounds.w >= 40.0 {
                assert!(sec.header_rect.x >= layout.bounds.x - EPS);
                assert!(sec.header_rect.right() <= layout.bounds.right() + EPS);
            }
            let mut prev_bottom = sec.header_rect.bottom();
            for row in &sec.rows {
                assert_rect_finite_nonneg(row.rect, "section.row");
                assert!(row.rect.y >= prev_bottom - EPS);
                prev_bottom = row.rect.bottom();
            }
        }
    }
}

fn fuzz_theme_preset(data: &[u8]) {
    let text = String::from_utf8_lossy(&data[..data.len().min(512)]);
    for candidate in core::iter::once(text.as_ref()).chain(text.lines().take(8)) {
        if let Some(preset) = ThemePreset::from_name(candidate) {
            assert_eq!(ThemePreset::from_name(preset.name()), Some(preset));
            assert_eq!(ThemePreset::from_name(preset.label()), Some(preset));
            assert!(Theme::from_preset_name(preset.name()).is_some());
            let pal = preset.palette();
            assert!(pal.text.contrast(pal.window).is_finite());
        }
        let _ = Color::parse(candidate);
    }

    let mut theme = Theme::dark();
    let _ = theme.apply_settings(&text);
    assert!(theme.scale.is_finite() && (0.5..=4.0).contains(&theme.scale));
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    fuzz_split_view(data);
    fuzz_quick_open(data);
    fuzz_shortcut_registry(data);
    fuzz_theme_preset(data);
});
