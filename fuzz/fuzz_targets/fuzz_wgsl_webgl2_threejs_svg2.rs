// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_canvas::svg2_canvas2d_gpu::{
    Canvas2dContext, CanvasError, CanvasStyle, ColorStop, CompositeOp, ConicGradient, CornerRadii,
    CornerRadius, FillRule, GradientSpread, ImageBitmap, LinearGradient, Path2D, PixelFormat,
    PreserveAspectRatio, RadialGradient, Rgba, SpriteRect, Svg2Defs, Svg2Document, Svg2Node,
    Svg2NodeKind, SvgClipPathDef, SvgFilterDef, SvgFilterPrimitive, SvgLowerError, SvgStyle,
    SvgViewBox, Transform2D,
};
use sex_gl::threejs_scene_graph::{
    blend_morph_targets, compute_csm_splits, compute_skin_matrices, pack_skin_matrices_std140,
    skin_vertex, Aabb, Bone, Camera, DepthRange, InstancedMesh, Mat4, MorphTarget, PbrLight,
    PbrLightList, Quat, SceneError, SceneGraph, Skeleton, Transform3D, Vec3,
};
use sex_gl::webgl2_glsl300::{
    link_program, parse_glsl300, GlslError, GlslType, ShaderStage as GlslStage, Std140Block,
    Std140FieldSpec, WebGl2Context, ARRAY_BUFFER, COLOR_ATTACHMENT0, DEPTH24_STENCIL8,
    DEPTH_STENCIL_ATTACHMENT, ELEMENT_ARRAY_BUFFER, FLOAT, FRAMEBUFFER, INTERLEAVED_ATTRIBS,
    RGBA8, TEXTURE_2D, TRIANGLES, UNIFORM_BUFFER, UNSIGNED_SHORT,
};
use sex_gl::wgsl_webgpu_render::{
    compute_wgsl_type_layout, parse_wgsl, BufferUsage, ComputePassDescriptor,
    ComputePipelineDescriptor, GpuBindGroupEntry, GpuBindGroupLayoutEntry, GpuBindingResource,
    GpuBindingResourceType, GpuCommandEncoder, GpuDevice, GpuTextureDescriptor, ShaderStageFlags,
    TextureFormat, WgslError, WgslScalar, WgslType,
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
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_f32_finite(&mut self, min: f32, max: f32) -> f32 {
        let u = f32::from(self.next_u16()) / f32::from(u16::MAX);
        min + u * (max - min)
    }

    fn next_f32_raw(&mut self) -> f32 {
        f32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let want = self.next_u8() as usize;
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (want).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn fuzz_wgsl_webgpu_render(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let raw_str = String::from_utf8_lossy(&raw[..raw.len().min(2048)]);
    let _ = parse_wgsl(&raw_str);
    let sub_str = c.next_string(256);
    let _ = parse_wgsl(&sub_str);

    // WGSL layout invariant: vec3<f32> has align=16, size=12.
    let empty_structs = std::collections::BTreeMap::new();
    let vec3_layout = compute_wgsl_type_layout(&WgslType::Vec3(WgslScalar::F32), &empty_structs)
        .expect("vec3<f32> layout must succeed");
    assert_eq!(vec3_layout.align, 16);
    assert_eq!(vec3_layout.size, 12);

    // Adversarial WGSL invariants: duplicate bindings and oversized workgroups must fail.
    let dup_wgsl = "@group(0) @binding(0) var<uniform> a: vec4<f32>;\n\
                    @group(0) @binding(0) var<uniform> b: vec4<f32>;\n\
                    @compute @workgroup_size(1) fn main() {}";
    assert!(
        matches!(
            parse_wgsl(dup_wgsl),
            Err(WgslError::DuplicateBinding { group: 0, binding: 0 })
        ),
        "duplicate WGSL @group/@binding must be rejected"
    );

    let big_wg_wgsl = "@compute @workgroup_size(16, 16, 2) fn main() {}";
    assert!(
        matches!(
            parse_wgsl(big_wg_wgsl),
            Err(WgslError::WorkgroupLimitExceeded { .. })
        ),
        "WGSL workgroup > 256 invocations must be rejected"
    );

    // Exercise GpuDevice resource creation & compute pass submission.
    let mut dev = GpuDevice::new();
    let _ = dev.create_shader_module(&raw_str);

    let valid_compute = "@group(0) @binding(0) var<storage, read_write> buf: array<u32>;\n\
                         @compute @workgroup_size(8, 1, 1) fn cs_main() {}";
    if let Ok(sm) = dev.create_shader_module(valid_compute) {
        let buf_size = ((u64::from(c.next_u16()) % 1024) + 16) * 4;
        let buf_id = dev.create_buffer("fuzz_buf", buf_size, BufferUsage::STORAGE.union(BufferUsage::COPY_DST));
        let payload = c.next_bytes(64);
        let _ = dev.write_buffer(buf_id, u64::from(c.next_u8()), payload);

        let _ = dev.create_texture(GpuTextureDescriptor {
            label: String::from("fuzz_tex"),
            width: u32::from(c.next_u8()).min(64),
            height: u32::from(c.next_u8()).min(64),
            sample_count: match c.next_u8() % 3 {
                0 => 1,
                1 => 4,
                _ => 2,
            },
            format: match c.next_u8() % 3 {
                0 => TextureFormat::Bgra8UnormSrgb,
                1 => TextureFormat::Rgba16Float,
                _ => TextureFormat::Depth24PlusStencil8,
            },
        });
        let _ = dev.create_sampler("fuzz_sampler");

        if let Ok(bgl) = dev.create_bind_group_layout(
            "fuzz_bgl",
            vec![GpuBindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStageFlags::COMPUTE,
                resource_type: GpuBindingResourceType::StorageBuffer { read_only: false },
                min_binding_size: 0,
            }],
        ) {
            if let Ok(bg) = dev.create_bind_group(
                bgl,
                vec![GpuBindGroupEntry {
                    binding: 0,
                    resource: GpuBindingResource::Buffer {
                        buffer_id: buf_id,
                        offset: 0,
                        size: buf_size,
                    },
                }],
            ) {
                if let Ok(pipe) = dev.create_compute_pipeline(ComputePipelineDescriptor {
                    label: String::from("fuzz_cp"),
                    bind_group_layouts: vec![bgl],
                    module: sm,
                    entry_point: String::from("cs_main"),
                }) {
                    let mut enc = GpuCommandEncoder::new("fuzz_enc");
                    {
                        let mut pass = enc.begin_compute_pass(ComputePassDescriptor {
                            label: String::from("fuzz_pass"),
                        });
                        pass.set_pipeline(pipe);
                        pass.set_bind_group(0, bg);
                        pass.dispatch_workgroups(
                            u32::from(c.next_u8() % 8),
                            u32::from(c.next_u8() % 4),
                            u32::from(c.next_u8() % 2),
                        );
                        pass.end();
                    }
                    let cmd = enc.finish();
                    let _ = dev.submit_and_execute(&cmd);
                }
            }
        }
    }
}

fn fuzz_webgl2_glsl300(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let raw_str = String::from_utf8_lossy(&raw[..raw.len().min(2048)]);
    let vs_res = parse_glsl300(&raw_str, GlslStage::Vertex);
    let fs_res = parse_glsl300(&raw_str, GlslStage::Fragment);
    if let (Ok(vs), Ok(fs)) = (&vs_res, &fs_res) {
        let _ = link_program(vs, fs);
    }

    // Std140Block layout invariants.
    let field_count = usize::from(c.next_u8() % 6) + 1;
    let types = [
        GlslType::Float,
        GlslType::Vec2,
        GlslType::Vec3,
        GlslType::Vec4,
        GlslType::Mat4,
        GlslType::Int,
        GlslType::Sampler2D,
    ];
    let mut specs = Vec::with_capacity(field_count);
    for i in 0..field_count {
        let ty = types[usize::from(c.next_u8()) % types.len()];
        let array_len = match c.next_u8() % 4 {
            0 => None,
            1 => Some(0),
            2 => Some(2),
            _ => Some(4),
        };
        specs.push(Std140FieldSpec {
            name: format!("f{}", i),
            ty,
            array_len,
        });
    }
    if let Ok(block) = Std140Block::compute("FuzzBlock", None, Some(0), &specs) {
        assert_eq!(block.byte_size % 16, 0, "std140 block size must be 16-byte aligned");
        for f in &block.fields {
            assert!(f.offset + f.size <= block.byte_size);
        }
    }
    assert!(
        matches!(
            Std140Block::compute("Empty", None, None, &[]),
            Err(GlslError::EmptyUniformBlock { .. })
        ),
        "empty std140 block must be rejected"
    );

    // Exercise WebGl2Context state machine with valid shader pair + fuzzed draw/FBO ops.
    let mut gl = WebGl2Context::new();
    gl.set_color_buffer_float_enabled(c.next_bool());
    let vs_id = gl.create_shader(GlslStage::Vertex);
    let fs_id = gl.create_shader(GlslStage::Fragment);
    let vs_src = "#version 300 es\nprecision highp float;\nlayout(location = 0) in vec3 aPos;\nout vec3 vPos;\nlayout(std140) uniform Camera { mat4 uViewProj; };\nvoid main() { vPos = aPos; gl_Position = uViewProj * vec4(aPos, 1.0); }";
    let fs_src = "#version 300 es\nprecision highp float;\nin vec3 vPos;\nout vec4 fragColor;\nlayout(std140) uniform Camera { mat4 uViewProj; };\nvoid main() { fragColor = vec4(vPos, 1.0); }";
    let _ = gl.compile_shader(vs_id, vs_src);
    let _ = gl.compile_shader(fs_id, fs_src);
    let prog = gl.create_program();
    let _ = gl.attach_shader(prog, vs_id);
    let _ = gl.attach_shader(prog, fs_id);
    let _ = gl.transform_feedback_varyings(prog, &["vPos"], INTERLEAVED_ATTRIBS);
    if gl.link_program_id(prog).is_ok() {
        let _ = gl.use_program(Some(prog));
        let vao = gl.create_vertex_array();
        let _ = gl.bind_vertex_array(Some(vao));
        let vbo = gl.create_buffer();
        let _ = gl.bind_buffer(ARRAY_BUFFER, Some(vbo));
        let _ = gl.buffer_data(ARRAY_BUFFER, c.next_bytes(128));
        let _ = gl.enable_vertex_attrib_array(0);
        let _ = gl.vertex_attrib_pointer(0, 3, FLOAT, false, 12, 0);
        let _ = gl.vertex_attrib_divisor(0, u32::from(c.next_u8() % 3));

        let ebo = gl.create_buffer();
        let _ = gl.bind_buffer(ELEMENT_ARRAY_BUFFER, Some(ebo));
        let _ = gl.buffer_data(ELEMENT_ARRAY_BUFFER, c.next_bytes(64));

        let ubo = gl.create_buffer();
        let _ = gl.bind_buffer(UNIFORM_BUFFER, Some(ubo));
        let _ = gl.buffer_data_size(UNIFORM_BUFFER, 64);
        let _ = gl.bind_buffer_base(UNIFORM_BUFFER, 0, Some(ubo));
        let block_idx = gl.get_uniform_block_index(prog, "Camera");
        let _ = gl.uniform_block_binding(prog, block_idx, 0);

        let tex = gl.create_texture();
        let _ = gl.bind_texture(TEXTURE_2D, Some(tex));
        let _ = gl.tex_storage_2d(TEXTURE_2D, 1, RGBA8, 16, 16);
        let dtex = gl.create_texture();
        let _ = gl.bind_texture(TEXTURE_2D, Some(dtex));
        let _ = gl.tex_storage_2d(TEXTURE_2D, 1, DEPTH24_STENCIL8, 16, 16);

        let fbo = gl.create_framebuffer();
        let _ = gl.bind_framebuffer(FRAMEBUFFER, Some(fbo));
        let _ = gl.framebuffer_texture_2d(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, Some(tex), 0);
        let _ = gl.framebuffer_texture_2d(FRAMEBUFFER, DEPTH_STENCIL_ATTACHMENT, TEXTURE_2D, Some(dtex), 0);
        let _ = gl.check_framebuffer_status(FRAMEBUFFER);

        let _ = gl.draw_arrays_instanced(
            TRIANGLES,
            0,
            u32::from(c.next_u8() % 12),
            u32::from(c.next_u8() % 4),
        );
        let _ = gl.draw_elements_instanced(
            TRIANGLES,
            u32::from(c.next_u8() % 12),
            UNSIGNED_SHORT,
            0,
            u32::from(c.next_u8() % 4),
        );
    }
}

fn assert_mat4_finite(m: &Mat4, label: &str) {
    for (idx, &v) in m.as_slice().iter().enumerate() {
        assert!(
            v.is_finite(),
            "{} produced non-finite entry at [{}]: {}",
            label,
            idx,
            v
        );
    }
}

fn fuzz_threejs_scene_graph(c: &mut ByteCursor<'_>) {
    let mut graph = SceneGraph::new();
    let count = usize::from(c.next_u8() % 8) + 3;
    let mut ids = Vec::with_capacity(count);

    for i in 0..count {
        let pos = Vec3::new(
            c.next_f32_finite(-50.0, 50.0),
            c.next_f32_finite(-50.0, 50.0),
            c.next_f32_finite(-50.0, 50.0),
        );
        let rot = Quat::from_euler_xyz(
            c.next_f32_finite(-3.14, 3.14),
            c.next_f32_finite(-3.14, 3.14),
            c.next_f32_finite(-3.14, 3.14),
        );
        let scale = Vec3::new(
            c.next_f32_finite(0.1, 4.0),
            c.next_f32_finite(0.1, 4.0),
            c.next_f32_finite(0.1, 4.0),
        );
        let id = graph.add_node(format!("n{}", i), Transform3D::from_trs(pos, rot, scale));
        let _ = graph.attach_renderable(
            id,
            i as u32,
            (i % 3) as u32,
            c.next_bool(),
            0,
            Some(Aabb::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(1.0, 1.0, 1.0))),
        );
        ids.push(id);
    }

    // Build a valid chain ids[0] -> ids[1] -> ids[2] and assert cycle rejection!
    assert_eq!(graph.set_parent(ids[1], Some(ids[0])), Ok(()));
    assert_eq!(graph.set_parent(ids[2], Some(ids[1])), Ok(()));
    assert!(
        matches!(
            graph.set_parent(ids[0], Some(ids[2])),
            Err(SceneError::CycleDetected { .. })
        ),
        "SceneGraph must reject ancestor-under-descendant cycle"
    );
    assert!(
        matches!(
            graph.set_parent(ids[0], Some(ids[0])),
            Err(SceneError::CycleDetected { .. })
        ),
        "SceneGraph must reject self-parenting cycle"
    );

    // Random valid/invalid reparenting attempts.
    for _ in 0..4 {
        let p = ids[usize::from(c.next_u8()) % ids.len()];
        let ch = ids[usize::from(c.next_u8()) % ids.len()];
        let _ = graph.set_parent(ch, Some(p));
    }

    let _ = graph.update_world_matrices();
    for &id in &ids {
        let wm = graph.world_matrix(id).expect("node world_matrix must exist");
        assert_mat4_finite(&wm, "SceneGraph::world_matrix");
    }

    // Camera, Frustum, DrawQueue, InstancedMesh, PbrLightList, CSM, Skeleton & MorphTargets.
    let cam_pos = Vec3::new(
        c.next_f32_finite(-20.0, 20.0),
        c.next_f32_finite(1.0, 20.0),
        c.next_f32_finite(5.0, 30.0),
    );
    let mut cam = if c.next_bool() {
        Camera::perspective(
            cam_pos,
            Vec3::ZERO,
            Vec3::Y,
            c.next_f32_finite(0.4, 1.6),
            c.next_f32_finite(0.5, 2.5),
            0.1,
            200.0,
        )
    } else {
        Camera::orthographic(cam_pos, Vec3::ZERO, Vec3::Y, -10.0, 10.0, -10.0, 10.0, 0.1, 200.0)
    };
    if c.next_bool() {
        cam = cam.with_depth_range(DepthRange::WebGpu);
    }
    assert_mat4_finite(&cam.view_projection_matrix(), "Camera::view_projection_matrix");
    let frustum = cam.frustum();
    let _ = graph.build_draw_queue(&cam);

    let mut inst = InstancedMesh::new(
        1,
        1,
        Aabb::new(Vec3::new(-0.5, -0.5, -0.5), Vec3::new(0.5, 0.5, 0.5)),
    );
    for _ in 0..4 {
        inst.add_instance(
            Transform3D::from_position(Vec3::new(
                c.next_f32_finite(-10.0, 10.0),
                c.next_f32_finite(-10.0, 10.0),
                c.next_f32_finite(-10.0, 10.0),
            )),
            [1.0, 0.5, 0.25, 1.0],
        );
    }
    let packed_inst = inst.pack_culled(&Mat4::IDENTITY, &frustum);
    assert!(packed_inst.data.iter().all(|v| v.is_finite()));

    let mut lights = PbrLightList::new([0.1, 0.1, 0.1], 0.5);
    lights.add_light(PbrLight::directional(Vec3::new(-0.3, -1.0, -0.2), [1.0, 1.0, 1.0], 2.0, true));
    lights.add_light(PbrLight::point(Vec3::new(2.0, 3.0, 4.0), [1.0, 0.8, 0.6], 3.0, 15.0));
    lights.add_light(PbrLight::spot(
        Vec3::new(0.0, 5.0, 0.0),
        Vec3::new(0.0, -1.0, 0.0),
        [0.8, 0.9, 1.0],
        4.0,
        20.0,
        0.3,
        0.6,
    ));
    let packed_lights = lights.pack_std140(8);
    assert!(packed_lights.data.iter().all(|v| v.is_finite()));

    let cascades = compute_csm_splits(&cam, Vec3::new(-0.4, -1.0, -0.3), c.next_f32_finite(0.0, 1.0), 10.0);
    for cas in &cascades {
        assert_mat4_finite(&cas.light_view_proj, "CsmCascade::light_view_proj");
    }

    let skel = Skeleton::new(vec![
        Bone::new("root", ids[0], Mat4::IDENTITY),
        Bone::new("child", ids[1], Mat4::IDENTITY),
    ]);
    if let Ok(palette) = compute_skin_matrices(&skel, &mut graph) {
        for m in &palette {
            assert_mat4_finite(m, "skin_matrix");
        }
        let flat = pack_skin_matrices_std140(&palette);
        assert!(flat.iter().all(|v| v.is_finite()));
        let (sp, sn) = skin_vertex(Vec3::ONE, Vec3::Y, [0, 1, 0, 0], [0.5, 0.5, 0.0, 0.0], &palette);
        assert!(sp.x.is_finite() && sp.y.is_finite() && sp.z.is_finite());
        assert!(sn.x.is_finite() && sn.y.is_finite() && sn.z.is_finite());
    }

    let base_pos = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let base_norm = [[0.0, 1.0, 0.0], [0.0, 1.0, 0.0]];
    let mt = MorphTarget::new(
        "smile",
        vec![[0.0, 0.2, 0.0], [0.1, 0.0, 0.0]],
        Some(vec![[0.0, 0.0, 0.0], [0.0, 0.0, 0.0]]),
    );
    let _ = blend_morph_targets(&base_pos, Some(&base_norm), &[mt], &[c.next_f32_finite(-2.0, 2.0)]);
}

fn fuzz_svg2_canvas2d_gpu(c: &mut ByteCursor<'_>) {
    // 1. Path2D + round_rect finite bounds invariant.
    let rx = c.next_f32_finite(-200.0, 200.0);
    let ry = c.next_f32_finite(-200.0, 200.0);
    let rw = c.next_f32_finite(-200.0, 200.0);
    let rh = c.next_f32_finite(-200.0, 200.0);
    let radii = CornerRadii::new(
        CornerRadius::elliptical(c.next_f32_finite(0.0, 150.0), c.next_f32_finite(0.0, 150.0)),
        CornerRadius::elliptical(c.next_f32_finite(0.0, 150.0), c.next_f32_finite(0.0, 150.0)),
        CornerRadius::elliptical(c.next_f32_finite(0.0, 150.0), c.next_f32_finite(0.0, 150.0)),
        CornerRadius::elliptical(c.next_f32_finite(0.0, 150.0), c.next_f32_finite(0.0, 150.0)),
    );
    let mut rr_path = Path2D::new();
    rr_path
        .round_rect(rx, ry, rw, rh, radii)
        .expect("finite non-negative round_rect radii must succeed");
    if let Some(bb) = rr_path.bounding_box() {
        assert!(
            bb.min_x.is_finite() && bb.min_y.is_finite() && bb.max_x.is_finite() && bb.max_y.is_finite(),
            "round_rect bounding_box must be finite: {:?}",
            bb
        );
        let lo_x = rx.min(rx + rw) - 1e-2;
        let hi_x = rx.max(rx + rw) + 1e-2;
        let lo_y = ry.min(ry + rh) - 1e-2;
        let hi_y = ry.max(ry + rh) + 1e-2;
        assert!(
            bb.min_x >= lo_x && bb.max_x <= hi_x && bb.min_y >= lo_y && bb.max_y <= hi_y,
            "round_rect bounding_box {:?} escaped rect [{}, {}]x[{}, {}]",
            bb,
            lo_x,
            hi_x,
            lo_y,
            hi_y
        );
    }

    // Negative / NaN radii must be rejected.
    let mut bad_path = Path2D::new();
    assert!(matches!(
        bad_path.round_rect(0.0, 0.0, 100.0, 50.0, CornerRadii::uniform(-1.0)),
        Err(CanvasError::InvalidRadius(_))
    ));
    assert!(matches!(
        bad_path.round_rect(0.0, 0.0, 100.0, 50.0, CornerRadii::uniform(f32::NAN)),
        Err(CanvasError::InvalidRadius(_))
    ));

    // Fuzz general Path2D ops + flattening + hit testing.
    let mut path = Path2D::new();
    path.move_to(c.next_f32_raw(), c.next_f32_raw());
    path.line_to(c.next_f32_finite(-50.0, 50.0), c.next_f32_finite(-50.0, 50.0));
    path.quadratic_curve_to(
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_finite(-50.0, 50.0),
    );
    path.bezier_curve_to(
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_finite(-50.0, 50.0),
    );
    let _ = path.arc_to(
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_finite(-50.0, 50.0),
        c.next_f32_raw(),
    );
    let _ = path.arc(0.0, 0.0, c.next_f32_finite(-5.0, 25.0), 0.0, 3.14, c.next_bool());
    path.close_path();
    let _ = path.flatten(0.5);
    let _ = path.bounding_box();
    let _ = path.is_point_in_path(0.0, 0.0, FillRule::NonZero);
    let _ = path.is_point_in_path(0.0, 0.0, FillRule::EvenOdd);

    // 2. Gradients, Canvas2dContext, ImageBitmap.
    let mut lg = LinearGradient::new(0.0, 0.0, 100.0, 100.0);
    let _ = lg.add_color_stop(0.0, Rgba::new(255, 0, 0, 255));
    let _ = lg.add_color_stop(1.0, Rgba::new(0, 0, 255, 255));
    let _ = lg.sample_at(c.next_f32_raw(), c.next_f32_raw());
    let _ = ColorStop::new(c.next_f32_raw(), Rgba::BLACK);
    if let Ok(mut rg) = RadialGradient::new(0.0, 0.0, 5.0, 10.0, 10.0, 50.0) {
        let _ = rg.add_color_stop(0.5, Rgba::new(0, 255, 0, 255));
        let _ = rg.sample_at(c.next_f32_finite(-20.0, 20.0), c.next_f32_finite(-20.0, 20.0));
    }
    let mut cg = ConicGradient::new(0.0, 50.0, 50.0);
    let _ = cg.add_color_stop(0.25, Rgba::new(255, 255, 0, 255));
    let _ = cg.sample_at(c.next_f32_finite(0.0, 100.0), c.next_f32_finite(0.0, 100.0));
    let _ = CompositeOp::from_css_name(&c.next_string(24));

    let mut ctx = Canvas2dContext::new(256.0, 256.0);
    ctx.save();
    ctx.translate(c.next_f32_finite(-50.0, 50.0), c.next_f32_finite(-50.0, 50.0));
    ctx.rotate(c.next_f32_finite(-3.14, 3.14));
    ctx.set_fill_style(CanvasStyle::LinearGradient(lg));
    ctx.restore();

    if let Ok(mut bmp) = ImageBitmap::new(1, 64, 64, PixelFormat::Rgba8Unorm) {
        let _ = bmp.validate_blit(
            SpriteRect::new(0.0, 0.0, 32.0, 32.0),
            SpriteRect::new(0.0, 0.0, 64.0, 64.0),
        );
        bmp.close();
        assert!(matches!(
            bmp.validate_blit(bmp.full_rect(), bmp.full_rect()),
            Err(CanvasError::BitmapClosed(1))
        ));
    }

    // 3. SVG 2.0 lowering + <use> cycle refusal invariant.
    let mut cyclic_doc = Svg2Document::new(200.0, 200.0);
    cyclic_doc.defs.add_node(
        "a",
        Svg2Node::new(Svg2NodeKind::Use {
            href: String::from("#b"),
            x: 0.0,
            y: 0.0,
        }),
    );
    cyclic_doc.defs.add_node(
        "b",
        Svg2Node::new(Svg2NodeKind::Use {
            href: String::from("#a"),
            x: 0.0,
            y: 0.0,
        }),
    );
    cyclic_doc.root_nodes.push(Svg2Node::new(Svg2NodeKind::Use {
        href: String::from("#a"),
        x: 10.0,
        y: 10.0,
    }));
    assert!(
        matches!(
            cyclic_doc.lower_to_commands(),
            Err(SvgLowerError::UseCycleDetected(_))
        ),
        "SVG2 lowering must refuse indirect <use> cycles"
    );

    // Non-cyclic SVG2 document with viewBox, clipPath, filter, and <use>.
    let mut doc = Svg2Document::new(320.0, 240.0);
    doc.view_box = Some(SvgViewBox {
        min_x: 0.0,
        min_y: 0.0,
        width: 160.0,
        height: 120.0,
    });
    doc.preserve_aspect_ratio = match c.next_u8() % 3 {
        0 => PreserveAspectRatio::Meet,
        1 => PreserveAspectRatio::Slice,
        _ => PreserveAspectRatio::None,
    };
    let mut clip_shape = Path2D::new();
    clip_shape.rect(0.0, 0.0, 100.0, 100.0);
    doc.defs.add_clip_path(SvgClipPathDef {
        id: String::from("clip1"),
        shapes: vec![clip_shape],
        fill_rule: FillRule::EvenOdd,
        transform: Transform2D::identity(),
    });
    doc.defs.add_filter(SvgFilterDef {
        id: String::from("blur1"),
        primitives: vec![SvgFilterPrimitive::FeGaussianBlur {
            std_dev_x: c.next_f32_finite(0.0, 8.0),
            std_dev_y: c.next_f32_finite(0.0, 8.0),
        }],
        region: None,
    });
    doc.defs.add_node(
        "badge",
        Svg2Node::new(Svg2NodeKind::Rect {
            x: 4.0,
            y: 4.0,
            width: 40.0,
            height: 20.0,
            rx: c.next_f32_finite(0.0, 20.0),
            ry: c.next_f32_finite(0.0, 20.0),
        }),
    );
    let mut style = SvgStyle::default();
    style.clip_path_ref = Some(String::from("url(#clip1)"));
    style.filter_ref = Some(String::from("url(#blur1)"));
    style.fill = Some(CanvasStyle::Solid(Rgba::new(255, 128, 64, 255)));
    let _ = Svg2Defs::new();
    let _ = GradientSpread::Pad;
    doc.root_nodes.push(
        Svg2Node::new(Svg2NodeKind::Use {
            href: String::from("#badge"),
            x: c.next_f32_finite(-20.0, 20.0),
            y: c.next_f32_finite(-20.0, 20.0),
        })
        .with_style(style),
    );
    let _ = doc.lower_to_commands();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 5 {
        0 => fuzz_wgsl_webgpu_render(&mut cursor, payload),
        1 => fuzz_webgl2_glsl300(&mut cursor, payload),
        2 => fuzz_threejs_scene_graph(&mut cursor),
        3 => fuzz_svg2_canvas2d_gpu(&mut cursor),
        _ => {
            fuzz_wgsl_webgpu_render(&mut cursor, payload);
            fuzz_webgl2_glsl300(&mut cursor, payload);
            fuzz_threejs_scene_graph(&mut cursor);
            fuzz_svg2_canvas2d_gpu(&mut cursor);
        }
    }
});
