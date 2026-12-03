// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../apps/spreadeagle/src/chart_renderer.rs"]
mod chart_renderer;

#[allow(dead_code)]
#[path = "../../apps/spreadeagle/src/formula_audit.rs"]
mod formula_audit;

#[allow(dead_code)]
#[path = "../../apps/pdf/src/pdf_forms.rs"]
mod pdf_forms;

#[allow(dead_code)]
#[path = "../../apps/pdf/src/pdf_redact.rs"]
mod pdf_redact;

use chart_renderer::{
    compute_nice_scale, escape_xml, format_tick, nice_num, render_chart_svg, ChartKind,
    ChartSeries, ChartSpec, ChartTheme,
};
use formula_audit::{format_cycle, parse_formula_refs, CellCoord, FormulaAuditGraph};
use moan::session_launcher::{
    ClipInfo, FollowAction, FollowActionKind, LaunchQuantization, SessionLauncher, SessionScene,
    TimeSignature,
};
use moan::wavetable_fm::{
    AdsrConfig, FmAlgorithm, FmOperatorConfig, InterpolationMode, VoiceStealPolicy,
    WavetableFmSynth, MAX_UNISON,
};
use pdf_forms::{
    escape_json as forms_escape_json, escape_xml as forms_escape_xml, AcroForm, FieldRect,
    FormField, RadioOption,
};
use pdf_redact::{
    fnv1a_64, redact_page, sha256_hex, verify_zero_residue, PdfPageTextLayer, PdfRect,
    RedactionRect, TextSpan,
};
use polyamour::boolean_csg::{CsgPlane, CsgPolygon, CsgSolid, DEFAULT_EPSILON};
use polyamour::subdiv_catmull::SubdivMesh;
use splicy::node_color_grade::{
    rgb_to_hsl, ColorGradeGraph, ColorNode, GraphError, HslQualifier, Lut3d, PowerWindow,
    PrimaryWheels,
};
use splicy::video_scopes::{CbCrVectorscope, ColorSpace, LumaWaveform, RgbParade};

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

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_f32_raw(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_f32_finite(&mut self, min: f32, max: f32) -> f32 {
        let frac = (self.next_u16() as f32) / (u16::MAX as f32);
        min + (max - min) * frac
    }

    fn next_f64_finite(&mut self, min: f64, max: f64) -> f64 {
        let frac = (self.next_u16() as f64) / (u16::MAX as f64);
        min + (max - min) * frac
    }

    fn next_text(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            let ch = match b % 48 {
                0..=25 => (b'a' + (b % 26)) as char,
                26..=35 => (b'0' + (b % 10)) as char,
                36 => '<',
                37 => '>',
                38 => '&',
                39 => '"',
                40 => '\'',
                41 => ' ',
                42 => ':',
                43 => '$',
                44 => '+',
                45 => '(',
                46 => ')',
                _ => '/',
            };
            s.push(ch);
        }
        s
    }

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }
}

fn fuzz_splicy_color_and_scopes(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Direct Adobe .cube 3D LUT parser fuzzing on raw UTF-8 lossy text.
    let cube_text = String::from_utf8_lossy(data);
    if let Ok(lut) = Lut3d::parse_cube(&cube_text) {
        let out = lut.evaluate([
            cur.next_f32_raw(),
            cur.next_f32_raw(),
            cur.next_f32_raw(),
        ]);
        assert!(out.iter().all(|c| c.is_finite()));
    }
    if let Ok(id_lut) = Lut3d::identity(2) {
        let _ = id_lut.evaluate([0.25, 0.5, 0.75]);
    }

    // 2. PrimaryWheels, HslQualifier, PowerWindow with adversarial floats.
    let wheels = PrimaryWheels {
        lift: [cur.next_f32_raw(), cur.next_f32_raw(), cur.next_f32_raw()],
        gamma: [cur.next_f32_raw(), cur.next_f32_raw(), cur.next_f32_raw()],
        gain: [cur.next_f32_raw(), cur.next_f32_raw(), cur.next_f32_raw()],
        exposure_ev: cur.next_f32_raw(),
        contrast: cur.next_f32_raw(),
        pivot: cur.next_f32_raw(),
        saturation: cur.next_f32_raw(),
        temperature: cur.next_f32_raw(),
        tint: cur.next_f32_raw(),
    };
    let graded = wheels.apply([cur.next_f32_raw(), cur.next_f32_raw(), cur.next_f32_raw()]);
    assert!(graded.iter().all(|c| c.is_finite()));

    let qual = HslQualifier {
        hue_center_deg: cur.next_f32_raw(),
        hue_width_deg: cur.next_f32_raw(),
        hue_softness_deg: cur.next_f32_raw(),
        sat_min: cur.next_f32_raw(),
        sat_max: cur.next_f32_raw(),
        sat_softness: cur.next_f32_raw(),
        luma_min: cur.next_f32_raw(),
        luma_max: cur.next_f32_raw(),
        luma_softness: cur.next_f32_raw(),
        invert: cur.next_bool(),
    };
    let qm = qual.evaluate([cur.next_f32_raw(), cur.next_f32_raw(), cur.next_f32_raw()]);
    assert!(qm.is_finite() && (0.0..=1.0).contains(&qm));

    let pw = PowerWindow {
        center_x: cur.next_f32_finite(0.0, 1.0),
        center_y: cur.next_f32_finite(0.0, 1.0),
        rx: cur.next_f32_finite(0.01, 1.0),
        ry: cur.next_f32_finite(0.01, 1.0),
        rotation_deg: cur.next_f32_finite(-180.0, 180.0),
        feather: cur.next_f32_finite(0.0, 0.5),
        invert: cur.next_bool(),
    };
    let pm = pw.evaluate(cur.next_f32_raw(), cur.next_f32_raw());
    assert!(pm.is_finite() && (0.0..=1.0).contains(&pm));
    let _ = rgb_to_hsl([cur.next_f32_raw(), cur.next_f32_raw(), cur.next_f32_raw()]);

    // 3. ColorGradeGraph DAG + cycle safety.
    let mut graph = ColorGradeGraph::new();
    let _ = graph.add_node(ColorNode::source(1, "src"));
    let mut n2 = ColorNode::serial(2, "primary", Some(1));
    n2.primary = wheels;
    n2.qualifier = Some(qual);
    n2.power_window = Some(pw);
    let _ = graph.add_node(n2);
    let _ = graph.add_node(ColorNode::parallel(3, "par", vec![(1, 0.5), (2, 0.5)]));
    let _ = graph.add_node(ColorNode::layer(4, "layer", 1, 2, 0.75));
    let _ = graph.set_output(if cur.next_bool() { 4 } else { 3 });
    if graph.validate().is_ok() {
        let _ = graph.evaluate_pixel([0.4, 0.5, 0.6], 0.5, 0.5);
        let mut rgba = vec![128u8; 4 * 4 * 4];
        for b in rgba.iter_mut().take(32) {
            *b = cur.next_u8();
        }
        let _ = graph.evaluate_frame_rgba8(&mut rgba, 4, 4);
    }

    // Explicitly inject a cycle and verify cycle detection rejects it safely.
    let mut cyclic = ColorGradeGraph::new();
    let _ = cyclic.add_node(ColorNode::serial(10, "a", Some(11)));
    let _ = cyclic.add_node(ColorNode::serial(11, "b", Some(10)));
    let _ = cyclic.set_output(10);
    assert!(matches!(cyclic.validate(), Err(GraphError::CycleDetected(_))));

    // 4. Broadcast video scopes (LumaWaveform, RgbParade, CbCrVectorscope).
    let cs = if cur.next_bool() {
        ColorSpace::Rec709
    } else {
        ColorSpace::Rec2020
    };
    let w = (cur.next_u8() as u32) % 9;
    let h = (cur.next_u8() as u32) % 9;
    let cols = (cur.next_u8() as usize) % 12;
    let bins = (cur.next_u8() as usize) % 16;
    let rgba_len = (w as usize) * (h as usize) * 4;
    let mut rgba = vec![0u8; rgba_len];
    for b in &mut rgba {
        *b = cur.next_u8();
    }
    let _ = LumaWaveform::from_rgba8_range(
        &rgba,
        w,
        h,
        cols,
        bins,
        cur.next_f32_finite(-20.0, 20.0),
        cur.next_f32_finite(80.0, 130.0),
        cs,
    );
    let _ = RgbParade::from_rgba8(&rgba, w, h, cols, bins);
    let _ = CbCrVectorscope::from_rgba8(&rgba, w, h, ((cur.next_u8() as usize) % 16) + 2, cs);
    let _ = CbCrVectorscope::standard_target_boxes(cs);
    let _ = CbCrVectorscope::skin_tone_angle_error_deg(cur.next_f32_raw(), cur.next_f32_raw());

    let px_count = (w as usize) * (h as usize);
    let mut linear = Vec::with_capacity(px_count);
    for _ in 0..px_count {
        linear.push([cur.next_f32_raw(), cur.next_f32_raw(), cur.next_f32_raw()]);
    }
    let _ = LumaWaveform::from_linear_rgb(&linear, w, h, cols, bins, cs);
    let _ = RgbParade::from_linear_rgb(&linear, w, h, cols, bins);
    let _ = CbCrVectorscope::from_linear_rgb(&linear, w, h, 8, cs);
}

fn fuzz_polyamour_subd_and_csg(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Catmull-Clark subdivision with semi-sharp creases.
    let mut mesh = if cur.next_bool() {
        SubdivMesh::cube(cur.next_f32_finite(0.2, 5.0))
    } else {
        SubdivMesh::open_grid(
            ((cur.next_u8() as usize) % 3) + 1,
            ((cur.next_u8() as usize) % 3) + 1,
            cur.next_f32_finite(0.5, 4.0),
            cur.next_f32_finite(0.5, 4.0),
        )
    };
    let n_creases = (cur.next_u8() as usize) % 6;
    let nv = mesh.vertices.len().max(1) as u32;
    for _ in 0..n_creases {
        let a = (cur.next_u8() as u32) % nv;
        let b = (cur.next_u8() as u32) % nv;
        let sharp = if cur.next_u8() % 7 == 0 {
            f32::INFINITY
        } else {
            cur.next_f32_finite(-1.0, 5.0)
        };
        mesh.set_crease(a, b, sharp);
    }
    if cur.next_u8() % 8 == 0 {
        mesh.set_all_creases(cur.next_f32_finite(0.0, 3.0));
    }
    let levels = (cur.next_u8() as u32) % 3;
    let subd = mesh.subdivide(levels);
    if levels >= 1 {
        assert!(subd.faces.iter().all(|f| f.len() == 4));
    }
    let _ = subd.triangulate();
    let _ = subd.compute_flat_normals();
    let _ = subd.compute_smooth_normals();
    let _ = subd.edge_count();
    let _ = subd.boundary_edge_count();
    let _ = subd.euler_characteristic();
    let _ = subd.aabb();
    let _ = subd.signed_volume();
    let sex3d = subd.to_sex3d();
    let _ = SubdivMesh::from_sex3d(&sex3d);

    // 2. BSP-Tree Boolean CSG (union, subtract, intersect).
    // Obtain a concrete `Vec3` value via `SubdivMesh::cube` so we don't need a direct `sex-3d` dep.
    let make_vec3 = |x: f32, y: f32, z: f32| {
        let mut v = SubdivMesh::cube(0.0).vertices[0];
        v.x = x;
        v.y = y;
        v.z = z;
        v
    };
    let make_solid = |cur: &mut ByteCursor<'_>| -> CsgSolid {
        let cx = cur.next_f32_finite(-2.0, 2.0);
        let cy = cur.next_f32_finite(-2.0, 2.0);
        let cz = cur.next_f32_finite(-2.0, 2.0);
        match cur.next_u8() % 3 {
            0 => CsgSolid::box_solid(
                make_vec3(cx, cy, cz),
                make_vec3(
                    cur.next_f32_finite(0.2, 1.5),
                    cur.next_f32_finite(0.2, 1.5),
                    cur.next_f32_finite(0.2, 1.5),
                ),
            ),
            1 => CsgSolid::sphere_solid(
                make_vec3(cx, cy, cz),
                cur.next_f32_finite(0.2, 1.5),
                ((cur.next_u8() as u32) % 4) + 3,
                ((cur.next_u8() as u32) % 3) + 2,
            ),
            _ => CsgSolid::cylinder_solid(
                make_vec3(cx, cy - 0.5, cz),
                make_vec3(cx, cy + 0.5, cz),
                cur.next_f32_finite(0.2, 1.2),
                ((cur.next_u8() as u32) % 4) + 3,
            ),
        }
    };

    let solid_a = make_solid(&mut cur);
    let solid_b = make_solid(&mut cur);
    let result = match cur.next_u8() % 3 {
        0 => solid_a.union(&solid_b),
        1 => solid_a.subtract(&solid_b),
        _ => solid_a.intersect(&solid_b),
    };
    let _ = result.is_empty();
    let _ = result.to_triangles();
    let _ = result.to_sex3d();
    let _ = result.signed_volume();
    let _ = result.aabb();

    // Also exercise CsgPlane classification & splitting directly.
    if let Some(plane) = CsgPlane::from_points(
        make_vec3(0.0, 0.0, 0.0),
        make_vec3(1.0, 0.0, 0.0),
        make_vec3(0.0, 1.0, 0.0),
    ) {
        let _ = plane.classify_point(
            make_vec3(
                cur.next_f32_finite(-2.0, 2.0),
                cur.next_f32_finite(-2.0, 2.0),
                cur.next_f32_finite(-2.0, 2.0),
            ),
            DEFAULT_EPSILON,
        );
        if let Some(poly) = CsgPolygon::from_vertices(vec![
            make_vec3(-1.0, 0.0, -1.0),
            make_vec3(1.0, 0.0, -1.0),
            make_vec3(1.0, 0.0, 1.0),
            make_vec3(-1.0, 0.0, 1.0),
        ]) {
            let mut cf = Vec::new();
            let mut cb = Vec::new();
            let mut f = Vec::new();
            let mut b = Vec::new();
            plane.split_polygon(&poly, DEFAULT_EPSILON, &mut cf, &mut cb, &mut f, &mut b);
        }
    }
}

fn fuzz_moan_wavetable_and_launcher(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. WavetableFmSynth with adversarial parameters & strict no-NaN/Inf audio invariant.
    let sr = match cur.next_u8() % 3 {
        0 => 44_100.0,
        1 => 48_000.0,
        _ => 22_050.0,
    };
    let mut synth = WavetableFmSynth::new(sr);
    synth.config.wt_morph = cur.next_f32_raw();
    synth.config.wt_interp = if cur.next_bool() {
        InterpolationMode::Linear
    } else {
        InterpolationMode::Cubic
    };
    synth.config.wt_level = cur.next_f32_raw();
    synth.config.fm_level = cur.next_f32_raw();
    synth.config.fm.algorithm = FmAlgorithm::from_index(cur.next_u8() as usize);
    synth.config.fm.feedback = cur.next_f32_raw();
    for op in &mut synth.config.fm.operators {
        *op = FmOperatorConfig {
            ratio: cur.next_f32_finite(0.125, 16.0),
            detune_cents: cur.next_f32_finite(-100.0, 100.0),
            level: cur.next_f32_finite(0.0, 1.5),
            env: AdsrConfig {
                attack_s: cur.next_f32_finite(0.0, 0.2),
                decay_s: cur.next_f32_finite(0.0, 0.5),
                sustain: cur.next_f32_finite(0.0, 1.0),
                release_s: cur.next_f32_finite(0.0, 0.5),
            },
        };
    }
    synth.config.unison_voices = ((cur.next_u8() as usize) % MAX_UNISON) + 1;
    synth.config.unison_detune_cents = cur.next_f32_raw();
    synth.config.stereo_width = cur.next_f32_raw();
    synth.config.master_gain = cur.next_f32_raw();
    synth.config.steal_policy = match cur.next_u8() % 3 {
        0 => VoiceStealPolicy::Oldest,
        1 => VoiceStealPolicy::Quietest,
        _ => VoiceStealPolicy::OldestOrQuietest,
    };

    let n_notes = ((cur.next_u8() as usize) % 8) + 1;
    for _ in 0..n_notes {
        let note = cur.next_u8() % 128;
        let vel = cur.next_u8() % 128;
        let _ = synth.note_on(note, vel);
    }

    let frames = ((cur.next_u8() as usize) % 64) + 16;
    let mut out_l = vec![0.0f32; frames];
    let mut out_r = vec![0.0f32; frames];
    synth.render_stereo(&mut out_l, &mut out_r);
    for &s in out_l.iter().chain(out_r.iter()) {
        assert!(
            s.is_finite(),
            "WavetableFmSynth produced non-finite audio sample: {s}"
        );
    }

    synth.note_off(cur.next_u8() % 128);
    synth.render_stereo(&mut out_l, &mut out_r);
    for &s in out_l.iter().chain(out_r.iter()) {
        assert!(
            s.is_finite(),
            "WavetableFmSynth produced non-finite audio sample after note_off: {s}"
        );
    }
    synth.panic();
    assert_eq!(synth.active_voice_count(), 0);

    // 2. Ableton-style SessionLauncher clip grid, quantization & follow actions.
    let tracks = ((cur.next_u8() as usize) % 5) + 1;
    let scenes = ((cur.next_u8() as usize) % 5) + 1;
    let mut launcher = SessionLauncher::new(tracks, scenes, cur.next_u32() as u64);

    let quants = [
        LaunchQuantization::None,
        LaunchQuantization::Quarter,
        LaunchQuantization::Half,
        LaunchQuantization::Bar1,
        LaunchQuantization::Bar2,
        LaunchQuantization::Bar4,
    ];
    let follow_kinds = [
        FollowActionKind::None,
        FollowActionKind::Stop,
        FollowActionKind::PlayAgain,
        FollowActionKind::Next,
        FollowActionKind::Previous,
        FollowActionKind::First,
        FollowActionKind::Last,
        FollowActionKind::Random,
        FollowActionKind::Other,
    ];

    launcher.set_quantization(quants[(cur.next_u8() as usize) % quants.len()]);
    launcher.set_tempo(cur.next_f32_finite(40.0, 240.0));
    launcher.set_time_signature(TimeSignature::new(
        (cur.next_u8() % 7) + 1,
        match cur.next_u8() % 3 {
            0 => 4,
            1 => 8,
            _ => 2,
        },
    ));

    for t in 0..tracks {
        for s in 0..scenes {
            if cur.next_bool() {
                let fa = FollowAction::new(
                    follow_kinds[(cur.next_u8() as usize) % follow_kinds.len()],
                    (cur.next_u8() as u32) % 3,
                );
                let info = ClipInfo::new("clip", ((cur.next_u8() as u32) % 4) + 1)
                    .with_follow_action(fa);
                launcher.set_clip(t, s, info);
            }
        }
    }
    let _ = launcher.set_scene(
        0,
        SessionScene::new("Intro")
            .with_tempo(128.0)
            .with_time_signature(TimeSignature::new(4, 4)),
    );

    let ops = ((cur.next_u8() as usize) % 20) + 1;
    for _ in 0..ops {
        let t = (cur.next_u8() as usize) % (tracks + 1);
        let s = (cur.next_u8() as usize) % (scenes + 1);
        match cur.next_u8() % 8 {
            0 => {
                let _ = launcher.trigger_clip(t, s);
            }
            1 => {
                let _ = launcher.trigger_scene(s);
            }
            2 => {
                let _ = launcher.stop_track(t);
            }
            3 => {
                let _ = launcher.stop_all_clips();
            }
            4 => {
                let _ = launcher.set_track_arm(t, cur.next_bool());
                let _ = launcher.set_track_mute(t, cur.next_bool());
                let _ = launcher.set_track_solo(t, cur.next_bool());
                let _ = launcher.is_track_audible(t);
            }
            5 => {
                let _ = launcher.clear_clip(t, s);
            }
            6 => {
                launcher.set_quantization(quants[(cur.next_u8() as usize) % quants.len()]);
            }
            _ => {
                let delta = ((cur.next_u16() as u64) % 4096) + 1;
                let _ = launcher.advance_ticks(delta);
            }
        }
    }
}

fn fuzz_spreadeagle_charts_and_audit(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. SVG XML escape invariant & chart renderer across all 5 ChartKinds.
    let raw_title = format!("<script>{}</script> & \"quote\" '{}'", cur.next_text(16), cur.next_text(8));
    let escaped = escape_xml(&raw_title);
    assert!(!escaped.contains('<') && !escaped.contains('>'));

    let _ = nice_num(cur.next_f64_finite(-1e6, 1e6), cur.next_bool());
    let scale = compute_nice_scale(
        cur.next_f64_finite(-1e4, 1e4),
        cur.next_f64_finite(-1e4, 1e4),
        (cur.next_u8() as usize) % 16,
        cur.next_bool(),
    );
    for &t in &scale.ticks {
        let _ = format_tick(t);
        let _ = scale.map(t, 0.0, 500.0);
    }

    let kind = match cur.next_u8() % 5 {
        0 => ChartKind::Bar,
        1 => ChartKind::StackedBar,
        2 => ChartKind::Line,
        3 => ChartKind::Scatter,
        _ => ChartKind::Pie,
    };
    let mut spec = ChartSpec::new(kind, raw_title);
    spec.subtitle = Some(cur.next_text(20));
    spec.x_label = Some(cur.next_text(12));
    spec.y_label = Some(cur.next_text(12));
    spec.width = cur.next_f64_finite(100.0, 1200.0);
    spec.height = cur.next_f64_finite(100.0, 900.0);
    spec.theme = if cur.next_bool() {
        ChartTheme::light()
    } else {
        ChartTheme::dark()
    };
    spec.show_legend = cur.next_bool();
    spec.show_grid = cur.next_bool();
    spec.categories = vec![cur.next_text(10), cur.next_text(10), cur.next_text(10)];

    let n_series = ((cur.next_u8() as usize) % 3) + 1;
    for _ in 0..n_series {
        let vals = vec![
            cur.next_f64_finite(-100.0, 100.0),
            if cur.next_u8() % 7 == 0 {
                f64::NAN
            } else {
                cur.next_f64_finite(-100.0, 100.0)
            },
            if cur.next_u8() % 7 == 0 {
                f64::INFINITY
            } else {
                cur.next_f64_finite(-100.0, 100.0)
            },
        ];
        let s = if kind == ChartKind::Scatter && cur.next_bool() {
            ChartSeries::scatter(
                cur.next_text(12),
                vec![(vals[0], vals[1]), (vals[2], vals[0])],
            )
        } else {
            ChartSeries::new(cur.next_text(12), vals)
        };
        spec.series.push(s.with_color("#2563eb"));
    }

    let svg = render_chart_svg(&spec);
    assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
    assert!(
        !svg.contains("<script>"),
        "SVG output must never contain unescaped <script> tags"
    );

    // 2. FormulaAuditGraph parser, precedent/dependent trace & cycle detection invariant.
    let lossy = String::from_utf8_lossy(cur.remaining());
    let _ = parse_formula_refs(&lossy);
    let _ = CellCoord::parse_a1(&cur.next_text(10));

    let mut graph = FormulaAuditGraph::new();
    let cells = [
        CellCoord::new(0, 0),
        CellCoord::new(0, 1),
        CellCoord::new(1, 0),
        CellCoord::new(1, 1),
        CellCoord::new(2, 0),
        CellCoord::new(2, 1),
    ];
    let cell_names = ["A1", "B1", "A2", "B2", "A3", "B3"];
    for &c in &cells {
        let r1 = cell_names[(cur.next_u8() as usize) % cell_names.len()];
        let r2 = cell_names[(cur.next_u8() as usize) % cell_names.len()];
        let formula = match cur.next_u8() % 4 {
            0 => format!("=SUM({r1}:{r2})"),
            1 => format!("={r1}+{r2}"),
            2 => format!("=IF({r1}>0, \"{r2}\", {r2})"),
            _ => "42".to_string(),
        };
        graph.set_cell_input(c, &formula);
    }
    let _ = graph.trace_precedents(cells[0], 4);
    let _ = graph.trace_dependents(cells[0], 4);
    let cycles = graph.detect_cycles();
    for cyc in &cycles {
        let _ = format_cycle(cyc);
    }
    let topo = graph.topological_eval_order();
    assert_eq!(
        cycles.is_empty(),
        topo.is_ok(),
        "detect_cycles() and topological_eval_order() must agree on cycle presence"
    );
}

fn fuzz_pdf_forms_and_redaction(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. AcroForm fields, focus/tab-order, validation & XFDF/JSON export escaping.
    let mut form = AcroForm::new("file:///fuzz.pdf");
    let _ = form.add_field(
        FormField::text("name", "Name", 0, FieldRect::new(10.0, 10.0, 200.0, 30.0))
            .with_tab_index(1)
            .with_required(true)
            .with_max_len(32),
    );
    let _ = form.add_field(
        FormField::checkbox("agree", "Agree", 0, FieldRect::new(10.0, 40.0, 30.0, 60.0))
            .with_tab_index(2)
            .with_required(cur.next_bool()),
    );
    let _ = form.add_field(
        FormField::radio_group(
            "tier",
            "Tier",
            0,
            FieldRect::new(10.0, 70.0, 200.0, 90.0),
            vec![
                RadioOption::new("free", "Free", FieldRect::new(10.0, 70.0, 50.0, 90.0)),
                RadioOption::new("pro", "Pro", FieldRect::new(60.0, 70.0, 120.0, 90.0)),
            ],
        )
        .with_tab_index(3),
    );
    let _ = form.add_field(
        FormField::dropdown(
            "country",
            "Country",
            0,
            FieldRect::new(10.0, 100.0, 200.0, 120.0),
            vec!["US".to_string(), "DE".to_string(), "JP".to_string()],
            cur.next_bool(),
        )
        .with_tab_index(4),
    );
    let _ = form.add_field(
        FormField::signature("sig", "Signature", 0, FieldRect::new(10.0, 130.0, 200.0, 160.0))
            .with_tab_index(5)
            .with_read_only(cur.next_bool()),
    );

    let text_val = cur.next_text(40);
    let _ = form.set_text("name", &text_val);
    let _ = form.set_checkbox("agree", cur.next_bool());
    let _ = form.toggle_checkbox("agree");
    let _ = form.select_radio("tier", if cur.next_bool() { "pro" } else { "invalid" });
    let _ = form.select_dropdown("country", &cur.next_text(8));
    let _ = form.sign_field(
        "sig",
        "Alice",
        Some("Approved".to_string()),
        "2026-12-02T00:00:00Z",
        "deadbeef",
    );
    let _ = form.next_field();
    let _ = form.prev_field();
    let _ = form.focus_field("name");
    let _ = form.hit_test(0, cur.next_f32_finite(0.0, 250.0), cur.next_f32_finite(0.0, 200.0));
    let _ = form.validate_all();
    let xfdf = form.export_xfdf();
    let json = form.export_json();
    assert!(xfdf.contains("<xfdf") && json.starts_with('{') && json.ends_with('}'));
    let _ = forms_escape_xml(&text_val);
    let _ = forms_escape_json(&text_val);
    let _ = form.clear_radio("tier");
    let _ = form.clear_signature("sig");
    form.clear_focus();

    // 2. Cryptographic PDF Redaction & zero-residue invariant.
    let mut layer = PdfPageTextLayer::new(0);
    let secret = "SSN-999-88-7777";
    layer.add_span(TextSpan::new(
        format!("Public {} Tail", secret),
        PdfRect::new(10.0, 100.0, 250.0, 120.0),
    ));
    let extra_text = cur.next_text(24);
    let x0 = cur.next_f32_finite(0.0, 300.0);
    let y0 = cur.next_f32_finite(0.0, 300.0);
    let span_rect = PdfRect::new(x0, y0, x0 + cur.next_f32_finite(10.0, 150.0), y0 + 18.0);
    layer.add_span(TextSpan::new(extra_text, span_rect));
    layer.set_metadata("Author", "Classified");
    layer.set_metadata("Notes", format!("contains {secret}"));

    // Redact the entire first span (covering `secret`) plus a fuzzed second rectangle.
    let rx0 = cur.next_f32_finite(0.0, 320.0);
    let ry0 = cur.next_f32_finite(0.0, 320.0);
    let redactions = vec![
        RedactionRect::new(
            0,
            PdfRect::new(10.0, 100.0, 250.0, 120.0),
            Some("PII".to_string()),
        ),
        RedactionRect::new(
            0,
            PdfRect::new(
                rx0,
                ry0,
                rx0 + cur.next_f32_finite(1.0, 120.0),
                ry0 + cur.next_f32_finite(1.0, 60.0),
            ),
            None,
        ),
    ];

    let report = redact_page(&layer, &redactions, &["Author"], "2026-12-02T00:00:00Z");
    assert!(
        report.certificate.verify_integrity(),
        "redaction certificate seal must verify"
    );

    // Zero-residue invariant: no redacted secret and no surviving glyph intersecting any redaction rect!
    let zero_res = verify_zero_residue(&report.redacted_layer, &[secret], &redactions);
    assert!(
        zero_res.is_ok(),
        "zero-residue redaction invariant violated: {:?}",
        zero_res.err()
    );
    let _ = fnv1a_64(data);
    let _ = sha256_hex(data);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    match data[0] % 5 {
        0 => fuzz_splicy_color_and_scopes(&data[1..]),
        1 => fuzz_polyamour_subd_and_csg(&data[1..]),
        2 => fuzz_moan_wavetable_and_launcher(&data[1..]),
        3 => fuzz_spreadeagle_charts_and_audit(&data[1..]),
        _ => fuzz_pdf_forms_and_redaction(&data[1..]),
    }
});
