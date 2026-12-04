// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;

use sex_font::glyph_atlas::{AtlasKey, AtlasRegion, GlyphAtlas};
use sex_font::shaper_fast::{KernTable, LigatureRule, ShaperFast, WrapMode};
use weft::arena_layout::{
    AlignItems, ArenaNodeId, EdgeInsets, FlexDirection, JustifyContent, LayoutArena, LayoutStyle,
};
use weft::geom::Rect;
use weft::spring_anim::{MotionCurve, SpringAnimator, SpringConfig};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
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

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_i16(&mut self) -> i16 {
        self.next_u16() as i16
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_raw_f32(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_scaled_f32(&mut self, scale: f32) -> f32 {
        (self.next_i16() as f32 / 32768.0) * scale
    }

    fn next_mixed_f32(&mut self, scale: f32) -> f32 {
        match self.next_u8() % 8 {
            0 => 0.0,
            1 => f32::NAN,
            2 => f32::INFINITY,
            3 => f32::NEG_INFINITY,
            4 => self.next_raw_f32(),
            _ => self.next_scaled_f32(scale),
        }
    }
}

fn fuzz_glyph_atlas(cur: &mut ByteCursor<'_>) {
    let atlas_w = 8 + (cur.next_u8() as u32 % 57);
    let atlas_h = 8 + (cur.next_u8() as u32 % 57);
    let padding = cur.next_u8() as u32 % 4;
    let mut atlas = GlyphAtlas::with_padding(atlas_w, atlas_h, padding);

    let mut copy_buf = vec![0u8; (atlas_w * atlas_h) as usize];
    let ops = 1 + (cur.next_u8() as usize % 48);

    for _ in 0..ops {
        let key = AtlasKey::new(
            cur.next_u8() as u32 % 4,
            cur.next_u8() as u16 % 32,
            64 * (1 + (cur.next_u8() as u32 % 4)),
            cur.next_u8() % 4,
        );

        match cur.next_u8() % 7 {
            0 | 1 => {
                // Insert normal, zero-area, or oversized glyph bitmap.
                let gw = cur.next_u8() as u32 % (atlas_w + 4);
                let gh = cur.next_u8() as u32 % (atlas_h + 4);
                let expected = (gw as usize).saturating_mul(gh as usize);
                let mismatch = cur.next_u8() % 11 == 0;
                let len = if mismatch {
                    expected.saturating_add(1).min(4096)
                } else {
                    expected.min(4096)
                };
                let fill = cur.next_u8();
                let bmp = vec![fill; len];
                if let Ok(region) = atlas.insert(key, gw, gh, &bmp) {
                    assert!(region.right() <= atlas.width());
                    assert!(region.bottom() <= atlas.height());
                    let _ = atlas.copy_region(region, &mut copy_buf);
                }
            }
            2 => {
                // Cache-aside get_or_insert_with.
                let gw = cur.next_u8() as u32 % (atlas_w + 2);
                let gh = cur.next_u8() as u32 % (atlas_h + 2);
                let pattern = cur.next_u8();
                let _ = atlas.get_or_insert_with(key, gw, gh, |buf| {
                    for (i, b) in buf.iter_mut().enumerate() {
                        *b = pattern.wrapping_add(i as u8);
                    }
                });
            }
            3 => {
                let _ = atlas.get(key);
                let _ = atlas.peek(key);
            }
            4 => {
                let _ = atlas.dirty_rect();
                if let Some(dirty) = atlas.take_dirty_rect() {
                    assert!(dirty.right() <= atlas.width());
                    assert!(dirty.bottom() <= atlas.height());
                }
            }
            5 => {
                let t = atlas.telemetry();
                assert_eq!(t.entry_count, atlas.len());
                assert_eq!(t.shelf_count, atlas.shelf_count());
                let _ = (atlas.is_empty(), atlas.hit_rate(), atlas.fill_ratio(), atlas.padding());
            }
            _ => {
                if cur.next_u8() % 8 == 0 {
                    atlas.clear();
                    assert!(atlas.is_empty());
                } else {
                    let r1 = AtlasRegion::new(
                        cur.next_u8() as u32,
                        cur.next_u8() as u32,
                        cur.next_u8() as u32,
                        cur.next_u8() as u32,
                    );
                    let r2 = AtlasRegion::new(
                        cur.next_u8() as u32,
                        cur.next_u8() as u32,
                        cur.next_u8() as u32,
                        cur.next_u8() as u32,
                    );
                    let _ = (r1.intersects(&r2), r1.union(&r2), r1.area());
                }
            }
        }
    }
}

fn fuzz_shaper_fast(raw: &[u8], cur: &mut ByteCursor<'_>) {
    let mut shaper = if cur.next_bool() {
        let cell_adv = (cur.next_i16() as i32).clamp(-4096, 8192);
        let line_h = (cur.next_i16() as i32).clamp(-4096, 16384);
        ShaperFast::monospace(cell_adv, line_h)
    } else {
        let px = cur.next_u8() as u32 % 128;
        ShaperFast::proportional_default(px)
    };

    let lig_enabled = cur.next_bool();
    shaper = shaper.with_ligatures(lig_enabled);
    shaper.set_ligatures(lig_enabled);
    let _ = (shaper.ligatures_enabled(), shaper.line_height_fx(), shaper.ascii_metric(cur.next_u8()));

    if cur.next_bool() {
        shaper.add_ligature(LigatureRule {
            sequence: "===",
            glyph_id: 0xF010,
            advance_fx: if cur.next_bool() {
                Some((cur.next_i16() as i32).clamp(-2048, 8192))
            } else {
                None
            },
        });
    }

    // Mutate kerning table with arbitrary pairs.
    let mut kern = if cur.next_bool() {
        KernTable::default_latin(16)
    } else {
        shaper.kern_table().clone()
    };
    let pair_ops = (cur.next_u8() as usize) % 6;
    for _ in 0..pair_ops {
        kern.set(
            cur.next_u8() as u16,
            cur.next_u8() as u16,
            (cur.next_i16() as i32).clamp(-2048, 2048),
        );
    }
    let _ = (kern.len(), kern.is_empty());
    shaper = shaper.with_kern_table(kern);

    // Build UTF-8 input from raw bytes (bounded) + optional programming ligatures.
    let slice = &raw[..raw.len().min(512)];
    let mut text = String::from_utf8_lossy(slice).into_owned();
    if cur.next_bool() {
        text.push_str(" fn a() -> b => c != d == e <= f >= g::h\nAV To We fi\t");
    }

    let shaped = shaper.shape(&text);
    let mut buf = Vec::new();
    let total_w = shaper.shape_into(&text, &mut buf);
    let measured_w = shaper.measure_width(&text);
    assert_eq!(shaped.len(), buf.len());
    let _ = (total_w, measured_w);

    let max_width_fx = match cur.next_u8() % 5 {
        0 => 0,
        1 => -100,
        2 => 256,
        3 => (cur.next_u16() as i32) * 4,
        _ => i32::MAX,
    };
    let wrapped_wb = shaper.wrap(&text, max_width_fx, WrapMode::WordBoundary);
    let wrapped_gr = shaper.wrap(&text, max_width_fx, WrapMode::Greedy);
    let _ = (
        wrapped_wb.lines.len(),
        wrapped_wb.max_line_width_fx,
        wrapped_wb.total_height_fx,
        wrapped_gr.lines.len(),
    );
}

fn random_layout_style(cur: &mut ByteCursor<'_>) -> LayoutStyle {
    let dir = if cur.next_bool() {
        FlexDirection::Row
    } else {
        FlexDirection::Column
    };
    let justify = match cur.next_u8() % 6 {
        0 => JustifyContent::Start,
        1 => JustifyContent::Center,
        2 => JustifyContent::End,
        3 => JustifyContent::SpaceBetween,
        4 => JustifyContent::SpaceAround,
        _ => JustifyContent::SpaceEvenly,
    };
    let align = match cur.next_u8() % 4 {
        0 => AlignItems::Start,
        1 => AlignItems::Center,
        2 => AlignItems::End,
        _ => AlignItems::Stretch,
    };
    let mut style = if dir == FlexDirection::Row {
        LayoutStyle::row()
    } else {
        LayoutStyle::column()
    };
    style = style
        .with_justify(justify)
        .with_align(align)
        .with_padding(EdgeInsets::new(
            cur.next_mixed_f32(32.0),
            cur.next_mixed_f32(32.0),
            cur.next_mixed_f32(32.0),
            cur.next_mixed_f32(32.0),
        ))
        .with_gap(cur.next_mixed_f32(32.0))
        .with_min_size(cur.next_mixed_f32(100.0), cur.next_mixed_f32(100.0))
        .with_max_size(cur.next_mixed_f32(1000.0), cur.next_mixed_f32(1000.0))
        .with_grow(cur.next_mixed_f32(4.0))
        .with_shrink(cur.next_mixed_f32(4.0));
    if cur.next_bool() {
        style = style.with_width(cur.next_mixed_f32(400.0));
    }
    if cur.next_bool() {
        style = style.with_height(cur.next_mixed_f32(400.0));
    }
    style
}

fn fuzz_weft_arena_layout(cur: &mut ByteCursor<'_>) {
    let mut arena = LayoutArena::with_capacity(32);

    // Run 1..=2 frames to exercise reset() capacity retention + retained dirty skipping.
    let frames = 1 + (cur.next_u8() as usize % 2);
    for _ in 0..frames {
        arena.reset();
        let root_style = random_layout_style(cur);
        let root = arena.alloc(root_style);
        let node_count = 1 + (cur.next_u8() as usize % 28);
        let mut ids = vec![root];

        for _ in 1..node_count {
            let style = random_layout_style(cur);
            let child = if cur.next_bool() {
                arena.alloc_leaf(
                    style,
                    cur.next_mixed_f32(200.0),
                    cur.next_mixed_f32(200.0),
                )
            } else {
                arena.alloc(style)
            };
            // Always attach to an earlier node so the tree is strictly acyclic.
            let parent_idx = (cur.next_u8() as usize) % ids.len();
            arena.add_child(ids[parent_idx], child);
            ids.push(child);
        }

        let vp = Rect::new(
            cur.next_mixed_f32(100.0),
            cur.next_mixed_f32(100.0),
            cur.next_mixed_f32(1920.0),
            cur.next_mixed_f32(1080.0),
        );
        let stats1 = arena.solve(root, vp);
        // Second solve with identical bounds should skip clean subtrees.
        let stats2 = arena.solve(root, vp);

        // Mutate a random node and re-solve incrementally.
        let victim = ids[(cur.next_u8() as usize) % ids.len()];
        arena.set_style(victim, random_layout_style(cur));
        arena.set_intrinsic_size(victim, cur.next_mixed_f32(120.0), cur.next_mixed_f32(120.0));
        arena.mark_dirty(victim);
        let stats3 = arena.solve(root, vp);

        // Out-of-bounds id queries must never panic.
        let oob = ArenaNodeId(9999);
        let oob_stats = arena.solve(oob, vp);
        let _ = (
            arena.rect(victim),
            arena.rect(oob),
            arena.node(oob),
            oob_stats,
            arena.len(),
            arena.is_empty(),
            arena.nodes_capacity(),
            arena.rects_capacity(),
            arena.frame_count(),
            arena.nodes().len(),
            arena.rects().len(),
            stats1,
            stats2,
            stats3,
        );
    }
}

fn fuzz_weft_spring_anim(cur: &mut ByteCursor<'_>) {
    let config = match cur.next_u8() % 6 {
        0 => SpringConfig::Snappy,
        1 => SpringConfig::MacSheet,
        2 => SpringConfig::Gentle,
        3 => SpringConfig::Bouncy,
        4 => SpringConfig::ReducedMotionInstant,
        _ => SpringConfig::Custom {
            stiffness: cur.next_mixed_f32(1000.0),
            damping: cur.next_mixed_f32(200.0),
            mass: cur.next_mixed_f32(20.0),
        },
    };
    let _ = (config.params(), config.damping_ratio());

    let mut spring = SpringAnimator::new(config, cur.next_mixed_f32(500.0))
        .with_epsilon(cur.next_mixed_f32(0.1), cur.next_mixed_f32(0.1));

    let ops = 1 + (cur.next_u8() as usize % 24);
    for _ in 0..ops {
        match cur.next_u8() % 6 {
            0 => spring.set_target(cur.next_mixed_f32(500.0)),
            1 => spring.add_velocity(cur.next_mixed_f32(1000.0)),
            2 => {
                let dt = match cur.next_u8() % 5 {
                    0 => 1.0 / 120.0,
                    1 => 1.0 / 60.0,
                    2 => 0.25,
                    3 => cur.next_mixed_f32(2.0),
                    _ => cur.next_raw_f32(),
                };
                let _ = spring.step(dt);
            }
            3 => {
                let _ = spring.step_f64(cur.next_mixed_f32(10.0) as f64);
            }
            4 => {
                let next_cfg = match cur.next_u8() % 6 {
                    0 => SpringConfig::Snappy,
                    1 => SpringConfig::MacSheet,
                    2 => SpringConfig::Gentle,
                    3 => SpringConfig::Bouncy,
                    4 => SpringConfig::ReducedMotionInstant,
                    _ => SpringConfig::Custom {
                        stiffness: cur.next_mixed_f32(800.0),
                        damping: cur.next_mixed_f32(100.0),
                        mass: cur.next_mixed_f32(10.0),
                    },
                };
                spring.set_config(next_cfg);
            }
            _ => spring.snap_to(cur.next_mixed_f32(500.0)),
        }
        let _ = (
            spring.config(),
            spring.position(),
            spring.position_f64(),
            spring.velocity(),
            spring.velocity_f64(),
            spring.target(),
            spring.is_settled(),
        );
    }

    // MotionCurve evaluation across all variants & arbitrary control points.
    let curves = [
        MotionCurve::Linear,
        MotionCurve::EaseOutExpo,
        MotionCurve::EaseInOutCubic,
        MotionCurve::CubicBezier(
            cur.next_mixed_f32(2.0),
            cur.next_mixed_f32(4.0),
            cur.next_mixed_f32(2.0),
            cur.next_mixed_f32(4.0),
        ),
    ];
    for curve in curves {
        let _ = curve.control_points();
        let t = cur.next_mixed_f32(1.5);
        let _ = curve.sample(t);
        let _ = curve.lerp(cur.next_mixed_f32(100.0), cur.next_mixed_f32(100.0), t);
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 5 {
        0 => fuzz_glyph_atlas(&mut cur),
        1 => fuzz_shaper_fast(data, &mut cur),
        2 => fuzz_weft_arena_layout(&mut cur),
        3 => fuzz_weft_spring_anim(&mut cur),
        _ => {
            fuzz_glyph_atlas(&mut cur);
            fuzz_shaper_fast(data, &mut cur);
            fuzz_weft_arena_layout(&mut cur);
            fuzz_weft_spring_anim(&mut cur);
        }
    }
});
