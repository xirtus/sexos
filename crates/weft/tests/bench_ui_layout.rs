// SPDX-License-Identifier: GPL-3.0-only
//! Release-mode microbenchmarks for Weft's 240 Hz UI foundation:
//! 1. Frame-reset `LayoutArena` with a 1,000-node nested flex tree over 2,000 frames.
//! 2. `SpringAnimator` analytical closed-form ODE throughput over 1,000,000 steps.
//! 3. `CodeEditorModel` 10-cursor batch edits + Rust/JS syntax tokenization over 2,000 lines.
//! 4. WCAG 2.1 AA/AAA `DesignTokens` contrast audit across all 5 `ThemePreset`s.

#![forbid(unsafe_code)]

use std::hint::black_box;
use std::time::Instant;

use weft::arena_layout::{
    AlignItems, EdgeInsets, JustifyContent, LayoutArena, LayoutStyle,
};
use weft::code_editor::{tokenize, CodeEditorModel, Language, TokenKind};
use weft::design_tokens::{
    ThemePreset, WCAG_AA_NORMAL_TEXT, WCAG_AAA_NORMAL_TEXT,
};
use weft::geom::Rect;
use weft::spring_anim::{SpringAnimator, SpringConfig};

/// Builds a 1,000-node nested flex tree inside `arena`:
/// - 1 root Column
/// - 9 Row panels (1 + 9 = 10)
/// - 10 Column groups per panel (10 + 90 = 100)
/// - 10 leaf items per group (100 + 900 = 1,000)
fn build_1000_node_tree(arena: &mut LayoutArena, frame_idx: usize) -> weft::arena_layout::ArenaNodeId {
    let root = arena.alloc(
        LayoutStyle::column()
            .with_padding(EdgeInsets::all(12.0))
            .with_gap(6.0)
            .with_align(AlignItems::Stretch),
    );

    let dynamic_gap = 4.0 + (frame_idx % 4) as f32;

    for p in 0..9usize {
        let panel = arena.alloc(
            LayoutStyle::row()
                .with_padding(EdgeInsets::xy(8.0, 4.0))
                .with_gap(dynamic_gap)
                .with_grow(1.0)
                .with_align(AlignItems::Stretch)
                .with_justify(if p % 2 == 0 {
                    JustifyContent::SpaceBetween
                } else {
                    JustifyContent::Start
                }),
        );
        arena.add_child(root, panel);

        for g in 0..10usize {
            let group = arena.alloc(
                LayoutStyle::column()
                    .with_padding(EdgeInsets::all(2.0))
                    .with_gap(2.0)
                    .with_grow(1.0)
                    .with_shrink(1.0)
                    .with_align(AlignItems::Stretch),
            );
            arena.add_child(panel, group);

            for i in 0..10usize {
                let leaf_w = 40.0 + ((p + g + i) % 5) as f32 * 8.0;
                let leaf_h = 16.0 + ((i + frame_idx) % 3) as f32 * 2.0;
                let style = if i % 3 == 0 {
                    LayoutStyle::row()
                        .with_height(leaf_h)
                        .with_grow(1.0)
                        .with_min_size(24.0, 12.0)
                } else {
                    LayoutStyle::row()
                        .with_size(leaf_w, leaf_h)
                        .with_shrink(1.0)
                };
                let leaf = arena.alloc_leaf(style, leaf_w, leaf_h);
                arena.add_child(group, leaf);
            }
        }
    }

    root
}

#[test]
fn bench_layout_arena_1000_nodes_240hz() {
    const NODES_PER_FRAME: usize = 1_000;
    const WARMUP_FRAMES: usize = 16;
    const MEASURED_FRAMES: usize = 2_000;
    const BUDGET_240HZ_US: f64 = 1_000_000.0 / 240.0; // 4,166.67 µs
    const TARGET_MAX_US: f64 = 500.0;

    let viewport = Rect::new(0.0, 0.0, 1920.0, 1080.0);
    let mut arena = LayoutArena::with_capacity(NODES_PER_FRAME);

    // Warmup frames to settle backing buffers and caches.
    for frame in 0..WARMUP_FRAMES {
        arena.reset();
        let root = build_1000_node_tree(&mut arena, frame);
        let stats = arena.solve(root, viewport);
        assert_eq!(arena.len(), NODES_PER_FRAME);
        assert_eq!(stats.solved_nodes, NODES_PER_FRAME);
    }

    // Record backing buffer capacity and pointer addresses to prove zero reallocations.
    let stable_nodes_cap = arena.nodes_capacity();
    let stable_rects_cap = arena.rects_capacity();
    let stable_nodes_ptr = arena.nodes().as_ptr();
    let stable_rects_ptr = arena.rects().as_ptr();

    let mut checksum = 0.0f64;
    let start = Instant::now();

    for frame in 0..MEASURED_FRAMES {
        arena.reset();
        let root = build_1000_node_tree(&mut arena, frame);
        let stats = arena.solve(black_box(root), black_box(viewport));

        debug_assert_eq!(arena.len(), NODES_PER_FRAME);
        debug_assert_eq!(stats.solved_nodes, NODES_PER_FRAME);

        // Verify zero-reallocation capacity & pointer stability on every frame.
        assert_eq!(arena.nodes_capacity(), stable_nodes_cap);
        assert_eq!(arena.rects_capacity(), stable_rects_cap);
        assert_eq!(arena.nodes().as_ptr(), stable_nodes_ptr);
        assert_eq!(arena.rects().as_ptr(), stable_rects_ptr);

        let last_rect = arena.rect(weft::arena_layout::ArenaNodeId((NODES_PER_FRAME - 1) as u32));
        checksum += (last_rect.x + last_rect.y + last_rect.w + last_rect.h) as f64;
    }

    let elapsed = start.elapsed();
    black_box(checksum);

    let total_us = elapsed.as_secs_f64() * 1_000_000.0;
    let us_per_frame = total_us / MEASURED_FRAMES as f64;
    let budget_pct = (us_per_frame / BUDGET_240HZ_US) * 100.0;

    println!(
        "[bench_layout_arena_1000_nodes_240hz] frames={} nodes/frame={} elapsed={:.2} ms | {:.2} µs/frame ({:.2}% of 240Hz 4166.67 µs budget) | zero-realloc=OK (cap={}/{})",
        MEASURED_FRAMES,
        NODES_PER_FRAME,
        elapsed.as_secs_f64() * 1_000.0,
        us_per_frame,
        budget_pct,
        stable_nodes_cap,
        stable_rects_cap,
    );

    assert!(
        us_per_frame < TARGET_MAX_US,
        "LayoutArena 1000-node frame exceeded {TARGET_MAX_US} µs target: {us_per_frame:.2} µs/frame"
    );
}

#[test]
fn bench_spring_animator_throughput() {
    const TOTAL_STEPS: usize = 1_000_000;
    const DT_240HZ: f64 = 1.0 / 240.0;

    let configs = [
        SpringConfig::Snappy,
        SpringConfig::MacSheet,
        SpringConfig::Gentle,
        SpringConfig::Bouncy,
    ];
    let mut springs = [
        SpringAnimator::new(configs[0], 0.0),
        SpringAnimator::new(configs[1], 0.0),
        SpringAnimator::new(configs[2], 0.0),
        SpringAnimator::new(configs[3], 0.0),
    ];
    for (idx, s) in springs.iter_mut().enumerate() {
        s.set_target(1000.0 + (idx as f32) * 100.0);
    }

    let mut active_steps: usize = 0;
    let mut acc = 0.0f64;
    let start = Instant::now();

    for i in 0..TOTAL_STEPS {
        let slot = i & 3;
        let spring = &mut springs[slot];
        if spring.is_settled() {
            // Retarget to keep the spring actively integrating the analytical ODE.
            let next_target = if spring.target() > 500.0 { 0.0 } else { 1000.0 };
            spring.set_target(next_target);
        }
        let pos = spring.step_f64(black_box(DT_240HZ));
        acc += pos;
        active_steps += 1;
    }

    let elapsed = start.elapsed();
    black_box(acc);

    let secs = elapsed.as_secs_f64();
    let m_steps_per_sec = (active_steps as f64 / secs) / 1_000_000.0;
    let ns_per_step = (secs * 1_000_000_000.0) / active_steps as f64;

    println!(
        "[bench_spring_animator_throughput] steps={} elapsed={:.2} ms | {:.2} M steps/s ({:.1} ns/step)",
        active_steps,
        secs * 1_000.0,
        m_steps_per_sec,
        ns_per_step,
    );

    assert_eq!(active_steps, TOTAL_STEPS);
    assert!(m_steps_per_sec > 1.0, "unexpectedly low spring throughput: {m_steps_per_sec:.2} M steps/s");
}

fn generate_rust_source(lines: usize) -> String {
    let mut src = String::with_capacity(lines * 64);
    for i in 0..lines {
        match i % 6 {
            0 => src.push_str(&format!("// Frame pipeline stage {i}: zero-alloc layout pass\n")),
            1 => src.push_str(&format!("pub fn compute_stage_{i}(x: f64, y: f64) -> f64 {{\n")),
            2 => src.push_str(&format!("    let scale = 1.25f64 + ({i} as f64) * 0.001;\n")),
            3 => src.push_str(&format!("    let label = \"stage_{i}_ok\";\n")),
            4 => src.push_str("    if x > y && !label.is_empty() { (x - y) * scale } else { 0.0 }\n"),
            _ => src.push_str("}\n"),
        }
    }
    src
}

fn generate_js_source(lines: usize) -> String {
    let mut src = String::with_capacity(lines * 64);
    for i in 0..lines {
        match i % 6 {
            0 => src.push_str(&format!("// Render node {i} update handler\n")),
            1 => src.push_str(&format!("export function updateNode_{i}(state, dt) {{\n")),
            2 => src.push_str(&format!("  const alpha = 0.85 + ({i} % 10) * 0.01;\n")),
            3 => src.push_str(&format!("  const tag = `node_${{state.id}}_{i}`;\n")),
            4 => src.push_str("  if (dt > 0 && tag.length > 0) { return state.pos + dt * alpha; }\n"),
            _ => src.push_str("  return state.pos;\n}\n"),
        }
    }
    src
}

#[test]
fn bench_code_editor_multicursor_and_tokenize() {
    const DOC_LINES: usize = 2_000;
    const NUM_CURSORS: usize = 10;
    const EDIT_ROUNDS: usize = 250; // 250 insert + 250 backspace = 500 10-cursor batch ops
    const TOKENIZE_ITERS: usize = 100;

    let rust_src = generate_rust_source(DOC_LINES);
    let js_src = generate_js_source(DOC_LINES);

    // 1. Multi-cursor batch edits (10 cursors spread across a 2,000-line Rust document).
    let mut editor = CodeEditorModel::new(&rust_src, Language::Rust);
    assert!(editor.line_count() >= DOC_LINES);

    editor.set_cursor(weft::code_editor::Cursor::caret(
        editor.buffer().line_col_to_offset(10, 4),
    ));
    for c in 1..NUM_CURSORS {
        let line = 10 + c * 180;
        editor.add_cursor_at_line_col(line, 4);
    }
    assert_eq!(editor.cursors().len(), NUM_CURSORS);

    let edit_start = Instant::now();
    let mut ts = 1_000u64;
    for _ in 0..EDIT_ROUNDS {
        ts += 1_000;
        let inserted = editor.insert("/*mc*/", ts);
        debug_assert!(inserted);
        ts += 1_000;
        let deleted = editor.backspace(ts);
        debug_assert!(deleted);
    }
    let edit_elapsed = edit_start.elapsed();
    let total_edit_ops = EDIT_ROUNDS * 2;
    let edit_us_per_op = (edit_elapsed.as_secs_f64() * 1_000_000.0) / total_edit_ops as f64;
    assert_eq!(editor.cursors().len(), NUM_CURSORS);

    // 2. Rust syntax tokenization over 2,000 lines.
    let rs_start = Instant::now();
    let mut rs_tokens = 0usize;
    for _ in 0..TOKENIZE_ITERS {
        let spans = tokenize(Language::Rust, black_box(&rust_src));
        rs_tokens += spans.len();
        black_box(spans);
    }
    let rs_elapsed = rs_start.elapsed();
    let rs_us_per_op = (rs_elapsed.as_secs_f64() * 1_000_000.0) / TOKENIZE_ITERS as f64;
    let rs_mb_per_s = ((rust_src.len() * TOKENIZE_ITERS) as f64 / rs_elapsed.as_secs_f64()) / 1_000_000.0;

    // 3. JavaScript syntax tokenization over 2,000 lines.
    let js_start = Instant::now();
    let mut js_tokens = 0usize;
    for _ in 0..TOKENIZE_ITERS {
        let spans = tokenize(Language::JavaScript, black_box(&js_src));
        js_tokens += spans.len();
        black_box(spans);
    }
    let js_elapsed = js_start.elapsed();
    let js_us_per_op = (js_elapsed.as_secs_f64() * 1_000_000.0) / TOKENIZE_ITERS as f64;
    let js_mb_per_s = ((js_src.len() * TOKENIZE_ITERS) as f64 / js_elapsed.as_secs_f64()) / 1_000_000.0;

    // Sanity-check token classification coverage on both grammars.
    let sample_rs = tokenize(Language::Rust, &rust_src);
    let sample_js = tokenize(Language::JavaScript, &js_src);
    for kind in [
        TokenKind::Keyword,
        TokenKind::String,
        TokenKind::Comment,
        TokenKind::Number,
        TokenKind::Ident,
        TokenKind::Punct,
    ] {
        assert!(sample_rs.iter().any(|t| t.kind == kind), "Rust missing {kind:?}");
        assert!(sample_js.iter().any(|t| t.kind == kind), "JS missing {kind:?}");
    }

    println!(
        "[bench_code_editor_multicursor_and_tokenize] 10-cursor batch edits: ops={} | {:.2} µs/op",
        total_edit_ops, edit_us_per_op,
    );
    println!(
        "[bench_code_editor_multicursor_and_tokenize] Rust tokenize ({} lines, {} bytes, {} tokens/pass): {:.2} µs/op | {:.2} MB/s",
        DOC_LINES,
        rust_src.len(),
        rs_tokens / TOKENIZE_ITERS,
        rs_us_per_op,
        rs_mb_per_s,
    );
    println!(
        "[bench_code_editor_multicursor_and_tokenize] JS tokenize   ({} lines, {} bytes, {} tokens/pass): {:.2} µs/op | {:.2} MB/s",
        DOC_LINES,
        js_src.len(),
        js_tokens / TOKENIZE_ITERS,
        js_us_per_op,
        js_mb_per_s,
    );
}

#[test]
fn bench_wcag_design_tokens_audit() {
    const AUDIT_ITERS: usize = 10_000;
    const PAIRS_PER_PRESET: usize = 22;

    assert_eq!(ThemePreset::ALL.len(), 5);

    // Correctness pass: all 5 presets pass WCAG AA (>= 4.5:1), HighContrast passes WCAG AAA (>= 7.0:1).
    for &preset in ThemePreset::ALL {
        let tokens = preset.tokens();
        let aa_failures = tokens.contrast_failures(WCAG_AA_NORMAL_TEXT);
        assert!(
            aa_failures.is_empty(),
            "preset {:?} failed WCAG AA: {:?}",
            preset,
            aa_failures
        );
        assert!(tokens.verify_wcag_aa());

        if preset == ThemePreset::HighContrast {
            let aaa_failures = tokens.contrast_failures(WCAG_AAA_NORMAL_TEXT);
            assert!(
                aaa_failures.is_empty(),
                "HighContrast failed WCAG AAA: {:?}",
                aaa_failures
            );
            assert!(tokens.verify_wcag_aaa());
        }
    }

    // Latency benchmark: audit all 5 presets (AA + HighContrast AAA) over AUDIT_ITERS iterations.
    let presets: Vec<_> = ThemePreset::ALL.iter().map(|&p| p.tokens()).collect();
    let start = Instant::now();
    let mut passed_checks: usize = 0;

    for _ in 0..AUDIT_ITERS {
        for tokens in &presets {
            if black_box(tokens).verify_wcag_aa() {
                passed_checks += 1;
            }
            if tokens.preset == ThemePreset::HighContrast && black_box(tokens).verify_wcag_aaa() {
                passed_checks += 1;
            }
        }
    }

    let elapsed = start.elapsed();
    let expected_checks = AUDIT_ITERS * (ThemePreset::ALL.len() + 1);
    assert_eq!(passed_checks, expected_checks);

    let total_us = elapsed.as_secs_f64() * 1_000_000.0;
    let us_per_full_audit = total_us / AUDIT_ITERS as f64;
    let us_per_preset_check = total_us / expected_checks as f64;
    let ns_per_pair = (elapsed.as_secs_f64() * 1_000_000_000.0)
        / (expected_checks * PAIRS_PER_PRESET) as f64;

    println!(
        "[bench_wcag_design_tokens_audit] presets=5 (all AA PASS, HighContrast AAA PASS) | iters={} elapsed={:.2} ms | {:.2} µs/full-5-preset-audit ({:.2} µs/preset, {:.1} ns/pair)",
        AUDIT_ITERS,
        elapsed.as_secs_f64() * 1_000.0,
        us_per_full_audit,
        us_per_preset_check,
        ns_per_pair,
    );
}
