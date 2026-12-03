// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_canvas::path_fast::Canvas2DFast;
use sex_canvas::text_canvas::{
    blit_coverage_glyph, compute_text_anchor, compute_text_anchor_with_direction, fill_text,
    measure_text, GlyphCoverage, TextAlign, TextBaseline, TextDirection,
};
use sex_canvas::Color;
use sex_gl::canvas_gl_bridge::{
    Canvas3dAttributes, Canvas3dContext, CanvasContextKind, ContextLossReason, ThreeJsMesh,
    ThreeJsPassParams, ThreeJsVertex,
};
use sex_gl::threejs_materials::{
    mat4_identity, AmbientLight, DirectionalLight, MeshBasicMaterial, MeshLambertMaterial,
    MeshPhongMaterial, MeshStandardMaterial, RenderOutputConfig, SceneLights, ShadowMap2D,
    ThreeMaterial, ToneMapping,
};
use sex_gl::webgpu_compute::{
    BindGroup, BindGroupEntry, BindGroupLayout, BindGroupLayoutEntry, BindingResource, BindingType,
    BufferUsage, ComputePass, ComputePipeline, IndexFormat, RenderBundleDescriptor,
    RenderBundleEncoder, ShaderStage, TextureFormat,
};
use sex_gl::webxr_stereo::{
    FoveationConfig, ProjectionZMode, XrReferenceSpace, XrRigidTransform, XrSession, XrSessionMode,
};
use sex_webaudio::audio_worklet::{
    AnalyserNode, AudioParam, AudioWorkletNode, AudioWorkletProcessor, AutomationRate, MessagePort,
    WorkletContext, WorkletMessage,
};
use sex_webaudio::quantum_graph::{RenderQuantum, RENDER_QUANTUM_FRAMES};
use sex_webaudio::spatial_panner::{
    AudioListener, DistanceModel, PannerNode, PanningModel, Vec3,
};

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
        let b0 = self.next_u8();
        let b1 = self.next_u8();
        u16::from_le_bytes([b0, b1])
    }

    fn next_i16(&mut self) -> i16 {
        self.next_u16() as i16
    }

    fn next_u32(&mut self) -> u32 {
        let mut buf = [0u8; 4];
        for slot in &mut buf {
            *slot = self.next_u8();
        }
        u32::from_le_bytes(buf)
    }

    fn next_raw_f32(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_scaled_f32(&mut self, scale: f32) -> f32 {
        (self.next_i16() as f32 / 32768.0) * scale
    }

    fn next_unit_f32(&mut self) -> f32 {
        self.next_u8() as f32 / 255.0
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (self.next_u8() as usize).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

struct FuzzWorkletProcessor {
    gain: f32,
    stop_after: u8,
    quanta: u8,
}

impl AudioWorkletProcessor for FuzzWorkletProcessor {
    fn process(
        &mut self,
        input: &RenderQuantum,
        output: &mut RenderQuantum,
        params: &[[f32; RENDER_QUANTUM_FRAMES]],
        port: &MessagePort<WorkletMessage>,
        context: &WorkletContext,
    ) -> bool {
        while let Some(msg) = port.recv_from_main() {
            match msg {
                WorkletMessage::SetParam { value, .. } => {
                    if value.is_finite() {
                        self.gain = value.clamp(-4.0, 4.0);
                    }
                }
                WorkletMessage::Event { code, args } => {
                    let _ = port.post_to_main(WorkletMessage::Telemetry {
                        code,
                        values: [args[0], args[1], context.current_frame as f32, self.gain],
                    });
                }
                WorkletMessage::Bytes { data, len } => {
                    let _ = port.post_to_main(WorkletMessage::from_bytes(
                        &data[..(len as usize).min(32)],
                    ));
                }
                _ => {}
            }
        }

        if input.silent {
            output.clear();
        } else {
            output.silent = false;
            let p0 = params.first();
            for i in 0..RENDER_QUANTUM_FRAMES {
                let g = p0.map_or(1.0, |b| b[i]) * self.gain;
                output.left[i] = input.left[i] * g;
                output.right[i] = input.right[i] * g;
            }
        }

        self.quanta = self.quanta.saturating_add(1);
        self.quanta < self.stop_after
    }
}

fn fill_quantum(c: &mut ByteCursor<'_>) -> RenderQuantum {
    let mut q = RenderQuantum::default();
    if c.next_bool() {
        q.clear();
        return q;
    }
    q.silent = false;
    let use_raw = (c.next_u8() & 7) == 0;
    for i in 0..RENDER_QUANTUM_FRAMES {
        if use_raw && (i & 7) == 0 {
            q.left[i] = c.next_raw_f32();
            q.right[i] = c.next_raw_f32();
        } else {
            q.left[i] = c.next_scaled_f32(2.0);
            q.right[i] = c.next_scaled_f32(2.0);
        }
    }
    q
}

fn fuzz_webaudio(c: &mut ByteCursor<'_>) {
    // 1. AudioWorkletNode + AudioParam + MessagePort
    let sample_rate = match c.next_u8() % 5 {
        0 => 48_000.0,
        1 => 44_100.0,
        2 => 22_050.0,
        3 => 0.0,
        _ => f64::NAN,
    };
    let proc = FuzzWorkletProcessor {
        gain: c.next_scaled_f32(2.0),
        stop_after: (c.next_u8() % 6).max(1),
        quanta: 0,
    };
    let mut node: AudioWorkletNode<FuzzWorkletProcessor> = AudioWorkletNode::new(proc, sample_rate);

    let param_count = (c.next_u8() % 4) as usize + 1;
    for p_idx in 0..param_count {
        let rate = if c.next_bool() {
            AutomationRate::ARate
        } else {
            AutomationRate::KRate
        };
        let min_v = -2.0;
        let max_v = 2.0;
        let def_v = c.next_scaled_f32(2.0).clamp(min_v, max_v);
        let mut param = AudioParam::new(def_v, min_v, max_v, rate);
        param.set_value(c.next_raw_f32());
        param.set_automation_rate(rate);

        let ev_count = (c.next_u8() % 8) as usize;
        for _ in 0..ev_count {
            let t = (c.next_u16() as f64) * 0.001;
            let v = if (c.next_u8() & 7) == 0 {
                c.next_raw_f32()
            } else {
                c.next_scaled_f32(2.0)
            };
            match c.next_u8() % 4 {
                0 => {
                    let _ = param.set_value_at_time(v, t);
                }
                1 => {
                    let _ = param.linear_ramp_to_value_at_time(v, t);
                }
                2 => {
                    let _ = param.exponential_ramp_to_value_at_time(v, t);
                }
                _ => {
                    param.cancel_scheduled_values(t);
                }
            }
        }
        let _ = param.value_at_time((c.next_u16() as f64) * 0.0005);
        let _ = node.add_param(param);
        let _ = node.param(p_idx);
        if let Some(pm) = node.param_mut(p_idx) {
            let _ = pm.scheduled_event_count();
        }
    }

    let msg_count = (c.next_u8() % 8) as usize;
    for _ in 0..msg_count {
        let msg = match c.next_u8() % 6 {
            0 => WorkletMessage::SetParam {
                id: c.next_u16(),
                value: c.next_raw_f32(),
            },
            1 => WorkletMessage::SetValueAtTime {
                id: c.next_u16(),
                value: c.next_scaled_f32(2.0),
                start_time: c.next_u16() as f64 * 0.001,
            },
            2 => WorkletMessage::LinearRampToValueAtTime {
                id: c.next_u16(),
                value: c.next_scaled_f32(2.0),
                end_time: c.next_u16() as f64 * 0.001,
            },
            3 => WorkletMessage::ExponentialRampToValueAtTime {
                id: c.next_u16(),
                value: c.next_scaled_f32(2.0),
                end_time: c.next_u16() as f64 * 0.001,
            },
            4 => WorkletMessage::Event {
                code: c.next_u32(),
                args: [
                    c.next_scaled_f32(1.0),
                    c.next_scaled_f32(1.0),
                    c.next_scaled_f32(1.0),
                    c.next_scaled_f32(1.0),
                ],
            },
            _ => WorkletMessage::from_bytes(c.next_bytes(40)),
        };
        let _ = node.port().post_to_audio(msg);
    }

    // 2. AnalyserNode
    let fft_candidates: [usize; 8] = [0, 17, 32, 64, 128, 256, 512, 65536];
    let init_fft = fft_candidates[(c.next_u8() as usize) % fft_candidates.len()];
    let mut analyser = AnalyserNode::new(init_fft);
    analyser.set_smoothing_time_constant(c.next_raw_f32());
    let _ = analyser.set_decibel_range(c.next_scaled_f32(120.0), c.next_scaled_f32(120.0));

    // 3. PannerNode + AudioListener
    let mut listener = AudioListener::new();
    listener.set_position(
        c.next_scaled_f32(20.0),
        c.next_scaled_f32(20.0),
        c.next_scaled_f32(20.0),
    );
    listener.set_orientation(
        Vec3::new(
            c.next_scaled_f32(2.0),
            c.next_scaled_f32(2.0),
            c.next_scaled_f32(2.0),
        ),
        Vec3::new(
            c.next_scaled_f32(2.0),
            c.next_scaled_f32(2.0),
            c.next_scaled_f32(2.0),
        ),
    );
    let _ = listener.basis();

    let mut panner = PannerNode::new(if c.next_bool() { 48_000.0 } else { -1.0 });
    panner.set_position(
        c.next_scaled_f32(50.0),
        c.next_scaled_f32(50.0),
        c.next_scaled_f32(50.0),
    );
    panner.set_orientation(
        c.next_scaled_f32(2.0),
        c.next_scaled_f32(2.0),
        c.next_scaled_f32(2.0),
    );
    panner.distance_model = match c.next_u8() % 3 {
        0 => DistanceModel::Linear,
        1 => DistanceModel::Inverse,
        _ => DistanceModel::Exponential,
    };
    panner.panning_model = if c.next_bool() {
        PanningModel::Hrtf
    } else {
        PanningModel::EqualPower
    };
    panner.ref_distance = c.next_unit_f32() * 10.0;
    panner.max_distance = c.next_unit_f32() * 100.0;
    panner.rolloff_factor = c.next_unit_f32() * 4.0;
    panner.set_cone(
        c.next_unit_f32() * 360.0,
        c.next_unit_f32() * 360.0,
        c.next_unit_f32(),
    );
    let angles = panner.compute_angles(&listener);
    let _ = panner.distance_gain(angles.distance);
    let _ = panner.cone_gain(&listener);
    let _ = panner.itd_delay_samples(angles.azimuth_deg);

    // Run 2..=4 quanta through worklet -> panner -> analyser
    let quanta = (c.next_u8() % 3) as usize + 2;
    for q_idx in 0..quanta {
        let input = fill_quantum(c);
        let mut worklet_out = RenderQuantum::default();
        let mut panned_out = RenderQuantum::default();

        let _ = node.process_quantum(&input, &mut worklet_out);
        panner.process(&listener, &worklet_out, &mut panned_out);
        analyser.push_quantum(&panned_out);

        if q_idx == 1 {
            let next_fft = fft_candidates[(c.next_u8() as usize) % fft_candidates.len()];
            let _ = analyser.set_fft_size(next_fft);
            let mono = [c.next_scaled_f32(1.5); 32];
            analyser.push_mono(&mono);
        }
    }

    while node.port().recv_from_audio().is_some() {}
    let _ = node.current_frame();
    let _ = node.current_time();
    let _ = node.is_active();

    let bins = analyser.frequency_bin_count().min(256);
    let mut freq_f32 = vec![0.0f32; bins];
    let mut freq_u8 = vec![0u8; bins];
    let td_len = analyser.fft_size().min(256);
    let mut time_f32 = vec![0.0f32; td_len];
    let mut time_u8 = vec![0u8; td_len];
    analyser.get_float_frequency_data(&mut freq_f32);
    analyser.get_byte_frequency_data(&mut freq_u8);
    analyser.get_float_time_domain_data(&mut time_f32);
    analyser.get_byte_time_domain_data(&mut time_u8);
    panner.reset();
}

fn fuzz_canvas_gl_bridge(c: &mut ByteCursor<'_>) {
    // Exercise context-id string parsing (arbitrary + canonical)
    let arbitrary_id = c.next_string(24);
    let _ = CanvasContextKind::from_context_id(&arbitrary_id);
    let kind = match c.next_u8() % 3 {
        0 => CanvasContextKind::WebGl2,
        1 => CanvasContextKind::WebGpu,
        _ => CanvasContextKind::WebXr,
    };

    let attrs = Canvas3dAttributes {
        alpha: c.next_bool(),
        depth: c.next_bool(),
        antialias: c.next_bool(),
        preserve_drawing_buffer: c.next_bool(),
        xr_compatible: c.next_bool(),
        output_config: RenderOutputConfig {
            tone_mapping: match c.next_u8() % 4 {
                0 => ToneMapping::NoToneMapping,
                1 => ToneMapping::LinearToneMapping,
                2 => ToneMapping::ReinhardToneMapping,
                _ => ToneMapping::AcesFilmicToneMapping,
            },
            exposure: (c.next_unit_f32() * 3.0).max(0.05),
            output_srgb: c.next_bool(),
        },
    };

    // Exercise invalid dimension error paths
    let _ = Canvas3dContext::new(kind, 0, 16, 1.0, attrs);
    let _ = Canvas3dContext::new(kind, 16, 16, f32::NAN, attrs);

    let css_w = (c.next_u8() % 24) as u32 + 4;
    let css_h = (c.next_u8() % 24) as u32 + 4;
    let dpr = 0.5 + (c.next_u8() % 4) as f32 * 0.5;
    let Ok(mut ctx) = Canvas3dContext::from_context_id(kind.as_str(), css_w, css_h, dpr, attrs)
        .and_then(|opt| opt.ok_or(sex_gl::canvas_gl_bridge::Canvas3dError::ContextLost))
    else {
        return;
    };

    // Build a small triangle mesh with fuzz-driven vertices & indices (including OOB indices)
    let vert_count = (c.next_u8() % 5) as usize + 3;
    let mut verts = Vec::with_capacity(vert_count);
    for _ in 0..vert_count {
        verts.push(ThreeJsVertex {
            position: [
                c.next_scaled_f32(2.0),
                c.next_scaled_f32(2.0),
                c.next_scaled_f32(2.0) - 1.5,
            ],
            normal: [
                c.next_scaled_f32(1.0),
                c.next_scaled_f32(1.0),
                c.next_scaled_f32(1.0),
            ],
            color: [c.next_unit_f32(), c.next_unit_f32(), c.next_unit_f32()],
            ao: c.next_unit_f32(),
        });
    }
    let tri_count = (c.next_u8() % 4) as usize + 1;
    let mut indices = Vec::with_capacity(tri_count);
    for _ in 0..tri_count {
        indices.push([
            (c.next_u8() % (vert_count as u8 + 2)) as u32,
            (c.next_u8() % (vert_count as u8 + 2)) as u32,
            (c.next_u8() % (vert_count as u8 + 2)) as u32,
        ]);
    }

    let material = match c.next_u8() % 4 {
        0 => ThreeMaterial::Basic(MeshBasicMaterial::default()),
        1 => ThreeMaterial::Lambert(MeshLambertMaterial::default()),
        2 => ThreeMaterial::Phong(MeshPhongMaterial::default()),
        _ => ThreeMaterial::Standard(MeshStandardMaterial::default()),
    };
    let mesh = ThreeJsMesh {
        vertices: &verts,
        indices: &indices,
        model_matrix: mat4_identity(),
        material,
        cast_shadow: c.next_bool(),
        env_radiance: if c.next_bool() {
            Some([c.next_unit_f32(), c.next_unit_f32(), c.next_unit_f32()])
        } else {
            None
        },
    };
    let meshes = [mesh];

    let mut lights = SceneLights::default();
    lights.ambient.push(AmbientLight {
        color: [c.next_unit_f32(), c.next_unit_f32(), c.next_unit_f32()],
        intensity: c.next_unit_f32(),
    });
    lights.directional.push(DirectionalLight {
        direction: [
            c.next_scaled_f32(1.0),
            c.next_scaled_f32(1.0),
            c.next_scaled_f32(1.0),
        ],
        color: [1.0, 0.95, 0.9],
        intensity: c.next_unit_f32() * 2.0,
        shadow_map: Some(0),
    });
    lights.shadow_maps.push(ShadowMap2D::new(8, 8));

    // 1. Three.js shading pass
    ctx.begin_frame();
    let params = ThreeJsPassParams {
        view_proj: mat4_identity(),
        camera_position: [0.0, 0.0, 2.0],
        meshes: &meshes,
        clear_color: Some([c.next_u8(), c.next_u8(), c.next_u8(), 255]),
        clear_depth: c.next_bool(),
        update_shadow_maps: c.next_bool(),
        viewport: if c.next_bool() {
            Some([0, 0, css_w, css_h])
        } else {
            None
        },
    };
    let _ = ctx.render_threejs_pass(&params, &mut lights);
    let _ = ctx.present();
    let _ = ctx.front_buffer_rgba8().len();
    let _ = ctx.display_surface_view();

    // 2. WebGPU compute + render bundle dispatch
    if let (Ok(lw), Ok(lr)) = (
        BindGroupLayout::new(
            1,
            vec![BindGroupLayoutEntry::new(
                0,
                ShaderStage::Compute,
                BindingType::StorageBuffer { read_only: false },
            )],
        ),
        BindGroupLayout::new(
            2,
            vec![BindGroupLayoutEntry::new(
                0,
                ShaderStage::Compute,
                BindingType::StorageBuffer { read_only: true },
            )],
        ),
    ) {
        if let (Ok(bg_w), Ok(bg_r), Ok(pw), Ok(pr)) = (
            BindGroup::new(
                11,
                lw.clone(),
                vec![BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer {
                        buffer_id: 10,
                        offset: 0,
                        size: 256,
                        usage: BufferUsage::STORAGE,
                    },
                }],
            ),
            BindGroup::new(
                12,
                lr.clone(),
                vec![BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer {
                        buffer_id: 10,
                        offset: 0,
                        size: 256,
                        usage: BufferUsage::STORAGE,
                    },
                }],
            ),
            ComputePipeline::new(100, [8, 8, 1], vec![lw]),
            ComputePipeline::new(101, [8, 8, 1], vec![lr]),
        ) {
            let mut cpass = ComputePass::new();
            cpass.set_pipeline(pw);
            let _ = cpass.set_bind_group(0, bg_w);
            let _ = cpass.dispatch_workgroups((c.next_u8() % 8) as u32 + 1, 1, 1);
            cpass.set_pipeline(pr);
            let _ = cpass.set_bind_group(0, bg_r);
            let _ = cpass.dispatch_workgroups((c.next_u8() % 8) as u32 + 1, 1, 1);

            let desc = RenderBundleDescriptor::single_color(
                TextureFormat::Rgba8Unorm,
                attrs.depth.then_some(TextureFormat::Depth24Plus),
            );
            if let Ok(mut enc) = RenderBundleEncoder::new(desc.clone()) {
                let _ = enc.set_pipeline(50);
                let _ = enc.set_vertex_buffer(0, 20, 0, Some(512));
                let _ = enc.set_index_buffer(21, IndexFormat::Uint16, 0, Some(128));
                let _ = enc.draw((c.next_u8() % 18) as u32, 0);
                let _ = enc.draw_indexed_instanced(
                    (c.next_u8() % 18) as u32,
                    (c.next_u8() % 4) as u32 + 1,
                    0,
                    0,
                    0,
                );
                let bundle = enc.finish();
                let _ = ctx.dispatch_webgpu_bundles(Some(cpass), Some(&desc), &[&bundle]);
                let bad_desc =
                    RenderBundleDescriptor::single_color(TextureFormat::Bgra8Unorm, None);
                let _ = ctx.dispatch_webgpu_bundles(None, Some(&bad_desc), &[&bundle]);
            }
        }
    }

    // 3. WebXR stereo pair pass
    let xr_mode = match c.next_u8() % 3 {
        0 => XrSessionMode::Inline,
        1 => XrSessionMode::ImmersiveVr,
        _ => XrSessionMode::ImmersiveAr,
    };
    let mut session = XrSession::new(xr_mode);
    session.render_state.projection_z_mode = match c.next_u8() % 4 {
        0 => ProjectionZMode::StandardOpenGl,
        1 => ProjectionZMode::StandardZeroToOne,
        2 => ProjectionZMode::ReverseZ,
        _ => ProjectionZMode::ReverseZInfinite,
    };
    session.set_head_pose(XrRigidTransform::from_translation([
        c.next_scaled_f32(1.0),
        c.next_scaled_f32(1.0),
        c.next_scaled_f32(1.0),
    ]));
    let space = match c.next_u8() % 4 {
        0 => XrReferenceSpace::Viewer,
        1 => XrReferenceSpace::Local,
        2 => XrReferenceSpace::LocalFloor,
        _ => XrReferenceSpace::BoundedFloor,
    };
    let foveation = FoveationConfig {
        foveation_level: c.next_unit_f32(),
        inner_radius: c.next_unit_f32(),
        mid_radius: c.next_unit_f32(),
        gaze_center: [c.next_unit_f32(), c.next_unit_f32()],
    };
    let _ = ctx.render_webxr_stereo_pair(
        &mut session,
        c.next_u16() as f64 * 0.1,
        space,
        foveation,
        (c.next_u8() % 8) as u32,
        &meshes,
        &mut lights,
        Some([0, 0, 0, 255]),
    );

    // 4. Resize + Context-loss & recovery state machine
    let new_w = (c.next_u8() % 24) as u32 + 2;
    let new_h = (c.next_u8() % 24) as u32 + 2;
    let _ = ctx.resize(new_w, new_h, 0.5 + c.next_unit_f32() * 1.5);
    let _ = ctx.resize(0, new_h, -1.0);

    let reason = match c.next_u8() % 5 {
        0 => ContextLossReason::GpuReset,
        1 => ContextLossReason::DriverTimeout,
        2 => ContextLossReason::OutOfMemory,
        3 => ContextLossReason::ExplicitSimulation,
        _ => ContextLossReason::DisplayModeChange,
    };
    let _ = ctx.lose_context(reason);
    let _ = ctx.present();
    let _ = ctx.render_threejs_pass(&params, &mut lights);
    let _ = ctx.restore_context();
    let _ = ctx.drain_events();
    let _ = ctx.stats();
}

fn fuzz_text_canvas(c: &mut ByteCursor<'_>) {
    let text = c.next_string(48);
    let font_size = match c.next_u8() % 6 {
        0 => 0.0,
        1 => -12.0,
        2 => f32::NAN,
        3 => f32::INFINITY,
        4 => 0.5 + c.next_unit_f32() * 24.0,
        _ => 12.0,
    };
    let metrics = measure_text(&text, font_size);

    let align = match c.next_u8() % 5 {
        0 => TextAlign::Start,
        1 => TextAlign::End,
        2 => TextAlign::Left,
        3 => TextAlign::Right,
        _ => TextAlign::Center,
    };
    let baseline = match c.next_u8() % 5 {
        0 => TextBaseline::Top,
        1 => TextBaseline::Hanging,
        2 => TextBaseline::Middle,
        3 => TextBaseline::Alphabetic,
        _ => TextBaseline::Bottom,
    };
    let direction = if c.next_bool() {
        TextDirection::Ltr
    } else {
        TextDirection::Rtl
    };
    let max_width = match c.next_u8() % 5 {
        0 => None,
        1 => Some(0.0),
        2 => Some(-10.0),
        3 => Some(f32::NAN),
        _ => Some(1.0 + c.next_unit_f32() * 64.0),
    };

    let x = c.next_scaled_f32(64.0);
    let y = c.next_scaled_f32(64.0);
    let _ = compute_text_anchor(x, y, &metrics, align, baseline, max_width);
    let _ = compute_text_anchor_with_direction(x, y, &metrics, align, baseline, direction, max_width);

    let w = (c.next_u8() % 48) as usize + 4;
    let h = (c.next_u8() % 48) as usize + 4;
    let mut pixels = vec![0u32; w * h];
    let Some(mut canvas) = Canvas2DFast::new(&mut pixels, w, h) else {
        return;
    };

    if c.next_bool() {
        canvas.translate(c.next_scaled_f32(16.0), c.next_scaled_f32(16.0));
        canvas.scale(0.5 + c.next_unit_f32() * 1.5, 0.5 + c.next_unit_f32() * 1.5);
    }

    let color = Color::rgba(c.next_u8(), c.next_u8(), c.next_u8(), c.next_u8());
    let _ = fill_text(
        &mut canvas,
        &text,
        x,
        y,
        font_size,
        align,
        baseline,
        max_width,
        color,
    );

    let gw = (c.next_u8() % 12) as usize;
    let gh = (c.next_u8() % 12) as usize;
    let cov = c.next_bytes(64);
    let glyph = GlyphCoverage {
        width: gw,
        height: gh,
        coverage: cov,
    };
    blit_coverage_glyph(
        &mut canvas,
        c.next_i16() as i32 % 64,
        c.next_i16() as i32 % 64,
        &glyph,
        color,
    );
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut c = ByteCursor::new(data);
    let mode = c.next_u8();
    match mode & 3 {
        0 => fuzz_webaudio(&mut c),
        1 => fuzz_canvas_gl_bridge(&mut c),
        2 => fuzz_text_canvas(&mut c),
        _ => {
            fuzz_webaudio(&mut c);
            fuzz_canvas_gl_bridge(&mut c);
            fuzz_text_canvas(&mut c);
        }
    }
});
