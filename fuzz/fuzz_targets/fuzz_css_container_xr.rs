// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use std::rc::Rc;

use libfuzzer_sys::fuzz_target;
use sex_gl::webxr_stereo::{
    quat_conjugate, quat_from_axis_angle, quat_mul, quat_normalize, quat_rotate_vec3, quat_slerp,
    xr_mat4_mul, xr_mat4_mul_vec4, FoveationConfig, FoveationGrid, ProjectionZMode, XrFov,
    XrHandJoint, XrHandPose, XrHandedness, XrInputSource, XrReferenceSpace, XrRigidTransform,
    XrSession, XrSessionMode, XrVisibilityState,
};
use sex_html::cascade_layers::{
    parse_subgrid_template, CascadeEntry, LayerId, LayerTree, ParentGridAxis, Specificity,
    SubgridAxis, SubgridItemContribution, SubgridPlacement, SubgridTrackResolver,
};
use sex_html::container_queries::{
    parse_container_length, parse_container_names, ContainerContext, ContainerQuery, ContainerType,
    ContainerUnit, ContainmentRequirement, WritingMode,
};
use sex_html::grid::TrackSize;

const MAX_INPUT_LEN: usize = 4096;

fn read_u16_le(data: &[u8], off: usize) -> u16 {
    let b0 = data.get(off).copied().unwrap_or(0);
    let b1 = data.get(off + 1).copied().unwrap_or(0);
    u16::from_le_bytes([b0, b1])
}

fn read_u32_le(data: &[u8], off: usize) -> u32 {
    let mut buf = [0u8; 4];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(off + i).copied().unwrap_or(0);
    }
    u32::from_le_bytes(buf)
}

fn read_f32_le(data: &[u8], off: usize) -> f32 {
    f32::from_bits(read_u32_le(data, off))
}

fn decode_container_type(b: u8) -> ContainerType {
    match b % 3 {
        0 => ContainerType::Size,
        1 => ContainerType::InlineSize,
        _ => ContainerType::Normal,
    }
}

fn decode_writing_mode(b: u8) -> WritingMode {
    match b % 3 {
        0 => WritingMode::HorizontalTb,
        1 => WritingMode::VerticalRl,
        _ => WritingMode::VerticalLr,
    }
}

fn fuzz_container_queries(data: &[u8]) {
    // Bound raw query text so deeply nested parens cannot blow the stack.
    let text_len = data.len().min(256);
    let text = String::from_utf8_lossy(&data[..text_len]);

    // 1. Direct parsing helpers on arbitrary UTF-8 strings.
    let _ = ContainerType::parse(prefix(&text, 32));
    let _ = parse_container_names(prefix(&text, 64));
    let _ = ContainerUnit::parse(prefix(&text, 16));
    let _ = parse_container_length(prefix(&text, 32));

    // 2. Build a 2-level ContainerContext ancestor chain from fuzz bytes.
    let parent_type = decode_container_type(data[0]);
    let child_type = decode_container_type(data.get(1).copied().unwrap_or(1));
    let parent_mode = decode_writing_mode(data.get(2).copied().unwrap_or(0));
    let child_mode = decode_writing_mode(data.get(3).copied().unwrap_or(0));

    let pw = read_f32_le(data, 4);
    let ph = read_f32_le(data, 8);
    let cw = read_f32_le(data, 12);
    let ch = read_f32_le(data, 16);
    let fs = read_f32_le(data, 20);
    let rfs = read_f32_le(data, 24);

    let parent = Rc::new(
        ContainerContext::named("outer sidebar", parent_type, pw, ph)
            .with_writing_mode(parent_mode)
            .with_font_sizes(fs, rfs)
            .with_style("--theme", "dark")
            .with_styles([("--density", "compact"), ("--flag", "1")]),
    );
    let child = ContainerContext::named("card", child_type, cw, ch)
        .with_parent(Rc::clone(&parent))
        .with_writing_mode(child_mode)
        .with_font_sizes(fs, rfs)
        .with_style("--theme", if (data[0] & 1) == 0 { "dark" } else { "light" });

    let _ = (child.inline_size(), child.block_size(), child.has_name("card"));
    let _ = child.find_container(Some("outer"), ContainmentRequirement::InlineSize);
    let _ = child.find_ancestor(None, ContainmentRequirement::BlockSize);

    // 3. Parse arbitrary `@container` query and evaluate against child & ancestors.
    if let Ok(q) = ContainerQuery::parse(&text) {
        let _ = child.evaluate(&q);
        let _ = child.evaluate_ancestors(&q);
    }

    // 4. Evaluate structured range, legacy min-/max-, orientation, aspect-ratio, and style queries.
    let canned_queries = [
        "@container (width >= 400px)",
        "@container sidebar (300px <= inline-size <= 800px)",
        "card (min-width: 200px) and style(--theme: dark)",
        "not (height < 20cqi) or (orientation: landscape)",
        "(aspect-ratio >= 16/9) and style((--density: compact) and (--flag))",
        "outer (block-size > 10em) and (width <= 50rem)",
    ];
    for q_str in canned_queries {
        if let Ok(q) = ContainerQuery::parse(q_str) {
            let _ = child.evaluate(&q);
            let _ = child.evaluate_ancestors(&q);
        }
    }

    // 5. Resolve all container-query length units (`cqw`, `cqh`, `cqi`, `cqb`, `cqmin`, `cqmax`).
    let unit_val = read_f32_le(data, 28);
    let fallback = (read_f32_le(data, 32), read_f32_le(data, 36));
    for unit in [
        ContainerUnit::Cqw,
        ContainerUnit::Cqh,
        ContainerUnit::Cqi,
        ContainerUnit::Cqb,
        ContainerUnit::Cqmin,
        ContainerUnit::Cqmax,
    ] {
        let _ = child.resolve_unit(unit_val, unit);
        let _ = child.resolve_unit_with_fallback(unit_val, unit, fallback);
    }
    let _ = child.resolve_length(prefix(&text, 32));
    let _ = child.resolve_length("50cqw");
    let _ = child.resolve_length("12.5cqi");
}

fn fuzz_cascade_layers_and_subgrid(data: &[u8]) {
    // 1. LayerTree declaration, nested dotted names, anonymous layers, and cascade precedence.
    let mut tree = LayerTree::new();
    let mut ids: Vec<LayerId> = Vec::new();

    let text_len = data.len().min(256);
    let text = String::from_utf8_lossy(&data[..text_len]);

    // Register raw `@layer` prelude lines split by newlines or semicolons.
    for line in text.split(['\n', ';']).take(16) {
        let parent = if !ids.is_empty() && (line.len() & 1) == 1 {
            Some(ids[line.len() % ids.len()])
        } else {
            None
        };
        let added = tree.register_at_layer(parent, line);
        for id in added {
            if ids.len() < 64 {
                ids.push(id);
            }
        }
    }

    // Also exercise direct declare / declare_anonymous / lookup / full_name.
    for name in ["reset", "base.reset", "theme", "theme.dark", "utilities"] {
        if let Some(id) = tree.declare(name) {
            if ids.len() < 64 {
                ids.push(id);
            }
            let _ = tree.lookup(name);
            let _ = tree.full_name(id);
        }
    }
    let anon = tree.declare_anonymous(ids.first().copied());
    let _ = tree.full_name(anon);
    ids.push(anon);

    let ordered = tree.ordered_layers();
    assert!(ordered.len() >= 1);

    // Build CascadeEntry candidates from fuzz bytes and resolve winner.
    let mut entries: Vec<CascadeEntry<u8>> = Vec::new();
    let mut cursor = 0usize;
    while cursor + 6 <= data.len() && entries.len() < 16 {
        let layer_sel = usize::from(data[cursor]);
        let layer = if layer_sel % 5 == 0 {
            None
        } else {
            Some(ids[layer_sel % ids.len()])
        };
        let important = (data[cursor + 1] & 1) != 0;
        let spec = Specificity(
            u32::from(data[cursor + 2] % 8),
            u32::from(data[cursor + 3] % 8),
            u32::from(data[cursor + 4] % 8),
        );
        let source_order = usize::from(data[cursor + 5]);
        entries.push(CascadeEntry {
            layer,
            important,
            specificity: spec,
            source_order,
            value: data[cursor],
        });
        cursor += 6;
    }
    let _ = tree.normal_rank(None);
    if let Some(&first_id) = ids.first() {
        let _ = tree.normal_rank(Some(first_id));
    }
    let _ = tree.resolve_winner(&entries);

    // 2. SubgridTrackResolver & parse_subgrid_template.
    let parsed_tpl = parse_subgrid_template(&text);
    let local_lines = parsed_tpl
        .map(|t| t.local_line_names)
        .unwrap_or_else(|| vec![vec!["start".into()], vec!["mid".into()], vec!["end".into()]]);

    let track_count = (usize::from(data[0]) % 8).max(1);
    let mut parent_tracks = Vec::with_capacity(track_count);
    let mut parent_sizes = Vec::with_capacity(track_count);
    let mut parent_line_names = Vec::with_capacity(track_count + 1);
    for i in 0..track_count {
        let b = data.get(1 + i * 2).copied().unwrap_or(0);
        let ts = match b % 5 {
            0 => TrackSize::Px(f32::from(data.get(2 + i * 2).copied().unwrap_or(40))),
            1 => TrackSize::Fr(f32::from((data.get(2 + i * 2).copied().unwrap_or(1) % 4).max(1))),
            2 => TrackSize::Auto,
            3 => TrackSize::Pct(f32::from(data.get(2 + i * 2).copied().unwrap_or(25) % 100)),
            _ => TrackSize::minmax(
                TrackSize::Px(f32::from(data.get(2 + i * 2).copied().unwrap_or(20))),
                TrackSize::Fr(1.0),
            ),
        };
        parent_tracks.push(ts);
        parent_sizes.push(f32::from(data.get(2 + i * 2).copied().unwrap_or(50)));
        parent_line_names.push(vec![format!("p{i}")]);
    }
    parent_line_names.push(vec!["p_end".into()]);

    let start_track = usize::from(data.get(20).copied().unwrap_or(0)) % (track_count + 2);
    let span = (usize::from(data.get(21).copied().unwrap_or(1)) % 8).max(1);
    let start_mbp = read_f32_le(data, 22);
    let end_mbp = read_f32_le(data, 26);
    let placement = SubgridPlacement::new(start_track, span).with_mbp(start_mbp, end_mbp);
    let gap = read_f32_le(data, 30);
    let gap_override = if (data.get(34).copied().unwrap_or(0) & 1) == 0 {
        None
    } else {
        Some(read_f32_le(data, 35))
    };

    let parent_axis = ParentGridAxis {
        tracks: parent_tracks.clone(),
        resolved_sizes: parent_sizes,
        line_names: parent_line_names.clone(),
        gap,
    };
    let resolved =
        SubgridTrackResolver::slice_parent_axis(&parent_axis, &placement, &local_lines, gap_override);
    let _ = resolved.line_index_by_name("p0");
    let _ = resolved.all_line_indices_by_name("start");

    let mut items = Vec::new();
    for k in 0..4 {
        let base = 40 + k * 10;
        items.push(SubgridItemContribution {
            start_track: usize::from(data.get(base).copied().unwrap_or(0)) % 8,
            span: usize::from(data.get(base + 1).copied().unwrap_or(1)) % 6,
            min_size: read_f32_le(data, base + 2),
            max_size: read_f32_le(data, base + 6),
        });
    }

    let axis = if (data[0] & 1) == 0 {
        SubgridAxis::Columns
    } else {
        SubgridAxis::Rows
    };
    let avail_px = read_f32_le(data, 80);
    let _ = SubgridTrackResolver::resolve_axis_with_parent(
        axis,
        &parent_tracks,
        &parent_line_names,
        avail_px,
        gap,
        &placement,
        &local_lines,
        gap_override,
        &items,
    );
}

fn fuzz_webxr_stereo(data: &[u8]) {
    // 1. Quaternion & XrRigidTransform math on arbitrary f32 bit patterns (including NaN/Inf/subnormals).
    let q0 = [
        read_f32_le(data, 0),
        read_f32_le(data, 4),
        read_f32_le(data, 8),
        read_f32_le(data, 12),
    ];
    let q1 = [
        read_f32_le(data, 16),
        read_f32_le(data, 20),
        read_f32_le(data, 24),
        read_f32_le(data, 28),
    ];
    let p0 = [
        read_f32_le(data, 32),
        read_f32_le(data, 36),
        read_f32_le(data, 40),
    ];
    let p1 = [
        read_f32_le(data, 44),
        read_f32_le(data, 48),
        read_f32_le(data, 52),
    ];
    let t_slerp = read_f32_le(data, 56);
    let angle = read_f32_le(data, 60);

    let qn0 = quat_normalize(q0);
    let qn1 = quat_normalize(q1);
    let _ = quat_mul(qn0, qn1);
    let _ = quat_conjugate(qn0);
    let _ = quat_rotate_vec3(qn0, p0);
    let _ = quat_from_axis_angle(p0, angle);
    let _ = quat_slerp(qn0, qn1, t_slerp);

    let tf0 = XrRigidTransform::new(p0, q0);
    let tf1 = XrRigidTransform::new(p1, q1);
    let _ = XrRigidTransform::from_rotation_x(angle);
    let _ = XrRigidTransform::from_rotation_y(angle);
    let _ = XrRigidTransform::from_rotation_z(angle);
    let composed = tf0.compose(&tf1);
    let inv = tf0.inverse();
    let _ = composed.transform_point(p1);
    let _ = inv.rotate_vector(p0);
    let _ = tf0.slerp(&tf1, t_slerp);
    let m0 = tf0.to_matrix();
    let m1 = tf1.to_view_matrix();
    let prod = xr_mat4_mul(&m0, &m1);
    let _ = xr_mat4_mul_vec4(&prod, [p0[0], p0[1], p0[2], 1.0]);

    // 2. Asymmetric XrFov & projection matrices across all 4 ProjectionZMode variants.
    let fov_tangents = XrFov::from_tangents(
        read_f32_le(data, 64),
        read_f32_le(data, 68),
        read_f32_le(data, 72),
        read_f32_le(data, 76),
    );
    let fov_angles = XrFov::from_angles(
        read_f32_le(data, 80),
        read_f32_le(data, 84),
        read_f32_le(data, 88),
        read_f32_le(data, 92),
    );
    let fov_sym = XrFov::symmetric(read_f32_le(data, 96), read_f32_le(data, 100));
    let near = read_f32_le(data, 104);
    let far = read_f32_le(data, 108);

    for fov in [
        fov_tangents,
        fov_tangents.mirrored_horizontal(),
        fov_angles,
        fov_sym,
        XrFov::default_left_eye(),
        XrFov::default_right_eye(),
    ] {
        for z_mode in [
            ProjectionZMode::StandardOpenGl,
            ProjectionZMode::StandardZeroToOne,
            ProjectionZMode::ReverseZ,
            ProjectionZMode::ReverseZInfinite,
        ] {
            let _ = fov.projection_matrix(near, far, z_mode);
        }
    }

    // 3. XrSession stereo views, reference spaces, bounds check, and input tracker.
    let mode = match data[0] % 3 {
        0 => XrSessionMode::Inline,
        1 => XrSessionMode::ImmersiveVr,
        _ => XrSessionMode::ImmersiveAr,
    };
    let mut session = XrSession::new(mode);
    session.set_head_pose(tf0);
    session.set_reference_offset(tf1);
    session.set_ipd(read_f32_le(data, 112));
    session.set_floor_height(read_f32_le(data, 116));
    session.set_projection_z_mode(match data.get(1).copied().unwrap_or(0) % 4 {
        0 => ProjectionZMode::StandardOpenGl,
        1 => ProjectionZMode::StandardZeroToOne,
        2 => ProjectionZMode::ReverseZ,
        _ => ProjectionZMode::ReverseZInfinite,
    });
    session.render_state.left_fov = fov_tangents;
    session.render_state.right_fov = fov_tangents.mirrored_horizontal();
    session.render_state.framebuffer_width = u32::from(read_u16_le(data, 120) % 4096);
    session.render_state.framebuffer_height = u32::from(read_u16_le(data, 122) % 2048);

    let _ = session.is_inside_bounds(read_f32_le(data, 124), read_f32_le(data, 128));
    for space in [
        XrReferenceSpace::Viewer,
        XrReferenceSpace::Local,
        XrReferenceSpace::LocalFloor,
        XrReferenceSpace::BoundedFloor,
    ] {
        let _ = session.next_frame(16.6, space);
    }
    session.set_visibility(XrVisibilityState::VisibleBlurred);
    let _ = session.get_viewer_pose(XrReferenceSpace::LocalFloor);
    session.end();
    assert!(session.is_ended());
    assert!(session.next_frame(33.3, XrReferenceSpace::Local).is_none());

    // 4. FoveationGrid (bounded dimensions to prevent OOM while fuzzing all config fields).
    let f_w = u32::from(data.get(132).copied().unwrap_or(64)) + 1;
    let f_h = u32::from(data.get(133).copied().unwrap_or(64)) + 1;
    let tile_sz = u32::from(data.get(134).copied().unwrap_or(16) % 64) + 1;
    let f_cfg = FoveationConfig {
        foveation_level: read_f32_le(data, 136),
        inner_radius: read_f32_le(data, 140),
        mid_radius: read_f32_le(data, 144),
        gaze_center: [read_f32_le(data, 148), read_f32_le(data, 152)],
    };
    let mut grid = FoveationGrid::generate(f_w, f_h, tile_sz, f_cfg);
    let _ = grid.tiles();
    let _ = grid.tier_counts();
    let _ = grid.estimated_shading_cost_ratio();
    let _ = grid.tier_at_tile(
        u32::from(data.get(156).copied().unwrap_or(0)),
        u32::from(data.get(157).copied().unwrap_or(0)),
    );
    let _ = grid.tier_at_pixel(
        u32::from(read_u16_le(data, 158)),
        u32::from(read_u16_le(data, 160)),
    );
    grid.recenter([read_f32_le(data, 162), read_f32_le(data, 166)]);

    // 5. 25-joint XrHandPose & XrInputTracker.
    let handedness = match data.get(170).copied().unwrap_or(0) % 3 {
        0 => XrHandedness::Left,
        1 => XrHandedness::Right,
        _ => XrHandedness::None,
    };
    let mut hand = XrHandPose::new(handedness);
    for (idx, &joint) in XrHandJoint::ALL.iter().enumerate() {
        let _ = (joint.parent(), XrHandJoint::from_index(idx));
        let flag = data.get(171 + idx).copied().unwrap_or(0);
        if (flag & 1) != 0 {
            let j_pos = [
                f32::from(flag as i8) * 0.01,
                f32::from(data.get(196 + idx).copied().unwrap_or(0) as i8) * 0.01,
                -0.25,
            ];
            let radius = read_f32_le(data, 172 + (idx % 8) * 4);
            hand.set_joint(joint, XrRigidTransform::new(j_pos, qn0), radius);
        }
    }
    let _ = (hand.tracked_count(), hand.is_complete());
    let _ = hand.pinch_distance();
    let _ = hand.is_pinching(read_f32_le(data, 172));
    let _ = hand.transformed(&tf0);

    let mut ctrl = XrInputSource::new_controller(1, handedness);
    ctrl.target_ray_pose = tf0;
    let mut hand_src = XrInputSource::new_hand(2, handedness);
    hand_src.hand = Some(hand);
    session.input.upsert_source(ctrl);
    session.input.upsert_source(hand_src);
    let _ = session
        .input
        .update_actions(1, (data[0] & 2) != 0, (data[0] & 4) != 0);
    let _ = session
        .input
        .update_actions(1, (data[0] & 8) != 0, (data[0] & 16) != 0);
    let _ = session.input.remove_source(2);
}

/// Longest prefix of `s` of at most `max` bytes that ends on a char boundary.
fn prefix(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    fuzz_container_queries(data);
    fuzz_cascade_layers_and_subgrid(data);
    fuzz_webxr_stereo(data);
});
