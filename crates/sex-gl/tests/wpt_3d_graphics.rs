// SPDX-License-Identifier: GPL-3.0-only
//! Hand-written 3D graphics test cases for `sex-gl`, modelled on WPT and common Three.js
//! usage (not the upstream WPT suite; no pass-rate figure is claimed).
//!
//! Exercises `sex-gl`'s real public crate APIs across:
//! - glTF 2.0 / GLB container parsing, PBR materials, node hierarchy & animation (`gltf_loader_web`)
//! - Three.js PBR GGX/Schlick BRDFs, lights, and `ShadowMap2D` PCF sampling (`threejs_materials`)
//! - HDR Post-Processing: Bloom, SSAO, FXAA, ACES Filmic sanitization (`post_process`)
//! - WebGL2 extensions (`webgl2_ext`) and `Canvas3dContext` (`canvas_gl_bridge`)
//! - WebGPU Compute passes, storage barriers & render bundles (`webgpu_compute`)
//! - WebXR Stereo asymmetric projections, IPD separation & NaN-resilient poses (`webxr_stereo`)

use sex_gl::enums;
use sex_gl::{
    aces_filmic_safe, brdf_ggx, d_ggx, distance_attenuation, encode_output_rgba8, f_schlick,
    f_schlick_roughness, linear_to_srgb, mat4_identity, mat4_look_at, mat4_mul, mat4_ortho,
    parse_glb, quat_from_axis_angle, quat_normalize, quat_slerp, sanitize_hdr_channel,
    shade_physical, shade_standard, shade_surface, spot_attenuation, srgb_to_linear,
    v_ggx_smith_correlated, xr_mat4_mul_vec4, AmbientLight, BindGroup, BindGroupEntry,
    BindGroupLayout, BindGroupLayoutEntry, BindingResource, BindingType, BufferUsage,
    Canvas3dAttributes, Canvas3dContext, Canvas3dError, CanvasContextKind, CanvasLifecycleEvent,
    ComputePass, ComputePipeline, Context, ContextLossReason, CubeFace, CubeMapTexture,
    DirectionalLight, FoveationConfig, FoveationGrid, FoveationTier, GltfAlphaMode, GltfError,
    HazardKind, HemisphereLight, IndexFormat, InstancedDrawCall, MeshBasicMaterial,
    MeshLambertMaterial, MeshPhongMaterial, MeshPhysicalMaterial, MeshStandardMaterial, MipLevel,
    MipTexture, PointLight, PostProcessConfig, PostProcessError, PostProcessPipeline,
    ProjectionZMode, RenderBundleDescriptor, RenderBundleEncoder, RenderOutputConfig, SceneLights,
    ShaderStage, ShaderStageFlags, ShadowMap2D, SpotLight, Std140Layout, Std140Type, SurfaceInput,
    TextureFormat, ThreeJsMesh, ThreeJsPassParams, ThreeJsVertex, ThreeMaterial, ToneMapping,
    UboBindingTable, UboError, VertexArrayTable, WebGpuError, WorkgroupAxis, XrEye, XrFov,
    XrReferenceSpace, XrRigidTransform, XrSession, XrSessionMode, CHUNK_TYPE_BIN, CHUNK_TYPE_JSON,
    GLB_MAGIC, GLB_VERSION, MAX_COMPUTE_WORKGROUPS_PER_DIMENSION,
};

// ============================================================================
// Helpers
// ============================================================================

/// Packs a JSON string and optional BIN buffer into a 4-byte-aligned GLB v2 binary.
fn build_glb(json: &str, bin: Option<&[u8]>) -> Vec<u8> {
    let mut json_bytes = json.as_bytes().to_vec();
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }

    let mut bin_bytes = bin.unwrap_or(&[]).to_vec();
    if bin.is_some() {
        while bin_bytes.len() % 4 != 0 {
            bin_bytes.push(0);
        }
    }

    let total_len = 12 + 8 + json_bytes.len() + if bin.is_some() { 8 + bin_bytes.len() } else { 0 };

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&GLB_VERSION.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());

    // JSON chunk
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_TYPE_JSON.to_le_bytes());
    out.extend_from_slice(&json_bytes);

    // Optional BIN chunk
    if bin.is_some() {
        out.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_TYPE_BIN.to_le_bytes());
        out.extend_from_slice(&bin_bytes);
    }

    out
}

fn push_f32s(buf: &mut Vec<u8>, vals: &[f32]) {
    for &v in vals {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

fn push_u16s(buf: &mut Vec<u8>, vals: &[u16]) {
    for &v in vals {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

// ============================================================================
// 1. glTF 2.0 / GLB Conformance (`gltf_loader_web`)
// ============================================================================

#[test]
fn wpt_gltf_glb_valid_header_chunks_geometry_and_hierarchy() {
    // Binary payload:
    // - 3 positions (3 * 3 * 4 = 36 bytes, offset 0)
    // - 3 normals   (3 * 3 * 4 = 36 bytes, offset 36)
    // - 3 uvs       (3 * 2 * 4 = 24 bytes, offset 72)
    // - 3 u16 indices (6 bytes + 2 pad = 8 bytes, offset 96)
    // - 2 anim times (8 bytes, offset 104)
    // - 2 anim translations (24 bytes, offset 112)
    let mut bin = Vec::new();
    push_f32s(&mut bin, &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    push_f32s(&mut bin, &[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
    push_f32s(&mut bin, &[0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
    push_u16s(&mut bin, &[0, 1, 2]);
    bin.extend_from_slice(&[0, 0]); // 4-byte pad
    push_f32s(&mut bin, &[0.0, 2.0]);
    push_f32s(&mut bin, &[0.0, 0.0, 0.0, 4.0, 6.0, 8.0]);

    let json = format!(
        r#"{{
            "asset": {{ "version": "2.0", "generator": "wpt-3d-conformance" }},
            "scene": 0,
            "scenes": [{{ "nodes": [0] }}],
            "nodes": [
                {{ "name": "parent", "translation": [10.0, 0.0, 0.0], "children": [1] }},
                {{ "name": "child", "translation": [0.0, 2.0, 0.0], "mesh": 0 }}
            ],
            "meshes": [{{
                "name": "tri",
                "primitives": [{{
                    "attributes": {{ "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 }},
                    "indices": 3
                }}]
            }}],
            "buffers": [{{ "byteLength": {} }}],
            "bufferViews": [
                {{ "buffer": 0, "byteOffset": 0,   "byteLength": 36 }},
                {{ "buffer": 0, "byteOffset": 36,  "byteLength": 36 }},
                {{ "buffer": 0, "byteOffset": 72,  "byteLength": 24 }},
                {{ "buffer": 0, "byteOffset": 96,  "byteLength": 6  }},
                {{ "buffer": 0, "byteOffset": 104, "byteLength": 8  }},
                {{ "buffer": 0, "byteOffset": 112, "byteLength": 24 }}
            ],
            "accessors": [
                {{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }},
                {{ "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" }},
                {{ "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2" }},
                {{ "bufferView": 3, "componentType": 5123, "count": 3, "type": "SCALAR" }},
                {{ "bufferView": 4, "componentType": 5126, "count": 2, "type": "SCALAR" }},
                {{ "bufferView": 5, "componentType": 5126, "count": 2, "type": "VEC3" }}
            ],
            "animations": [{{
                "name": "slide",
                "samplers": [{{ "input": 4, "output": 5, "interpolation": "LINEAR" }}],
                "channels": [{{ "sampler": 0, "target": {{ "node": 1, "path": "translation" }} }}]
            }}]
        }}"#,
        bin.len()
    );

    let glb = build_glb(&json, Some(&bin));
    let mut scene = parse_glb(&glb).expect("valid GLB must parse");

    assert_eq!(scene.asset_version, "2.0");
    assert_eq!(scene.generator.as_deref(), Some("wpt-3d-conformance"));
    assert_eq!(scene.nodes.len(), 2);
    assert_eq!(scene.meshes.len(), 1);
    assert_eq!(scene.meshes[0].primitives.len(), 1);

    let prim = &scene.meshes[0].primitives[0];
    assert_eq!(prim.positions.len(), 3);
    assert_eq!(prim.normals.len(), 3);
    assert_eq!(prim.uvs.len(), 3);
    assert_eq!(prim.indices, vec![0, 1, 2]);
    assert_eq!(prim.triangle_indices(), vec![[0, 1, 2]]);

    // World matrix of child = parent(10, 0, 0) * child(0, 2, 0) = (10, 2, 0).
    let worlds = scene.compute_world_matrices();
    assert!(approx_eq(worlds[1][3][0], 10.0, 1e-5));
    assert!(approx_eq(worlds[1][3][1], 2.0, 1e-5));
    assert!(approx_eq(worlds[1][3][2], 0.0, 1e-5));

    // Evaluate animation at t = 1.0 (midpoint between [0,0,0] and [4,6,8] => [2,3,4]).
    scene.apply_animation(1.0);
    let animated_worlds = scene.compute_world_matrices();
    assert!(approx_eq(animated_worlds[1][3][0], 12.0, 1e-5));
    assert!(approx_eq(animated_worlds[1][3][1], 3.0, 1e-5));
    assert!(approx_eq(animated_worlds[1][3][2], 4.0, 1e-5));

    let renderables = scene.build_threejs_renderables();
    assert_eq!(renderables.len(), 1);
    assert_eq!(renderables[0].vertices.len(), 3);
    assert_eq!(renderables[0].indices, vec![[0, 1, 2]]);
}

#[test]
fn wpt_gltf_pbr_metallic_roughness_materials_and_alpha_modes() {
    let json = r#"{
        "asset": { "version": "2.0" },
        "materials": [
            {
                "name": "brushed_gold",
                "pbrMetallicRoughness": {
                    "baseColorFactor": [1.0, 0.76, 0.33, 1.0],
                    "metallicFactor": 0.95,
                    "roughnessFactor": 0.25
                },
                "emissiveFactor": [0.05, 0.02, 0.0],
                "alphaMode": "OPAQUE"
            },
            {
                "name": "foliage_cutout",
                "pbrMetallicRoughness": {
                    "baseColorFactor": [0.2, 0.7, 0.15, 0.8],
                    "metallicFactor": 0.0,
                    "roughnessFactor": 0.85
                },
                "alphaMode": "MASK",
                "alphaCutoff": 0.4,
                "doubleSided": true
            },
            {
                "name": "tinted_glass",
                "pbrMetallicRoughness": {
                    "baseColorFactor": [0.8, 0.9, 1.0, 0.35],
                    "metallicFactor": 0.0,
                    "roughnessFactor": 0.1
                },
                "alphaMode": "BLEND"
            }
        ]
    }"#;

    let glb = build_glb(json, None);
    let scene = parse_glb(&glb).expect("GLB with PBR materials must parse");
    assert_eq!(scene.materials.len(), 3);

    // 1. Opaque conductor
    let gold = &scene.materials[0];
    assert_eq!(gold.alpha_mode, GltfAlphaMode::Opaque);
    assert!(approx_eq(gold.metallic_factor, 0.95, 1e-5));
    assert!(approx_eq(gold.roughness_factor, 0.25, 1e-5));
    match gold.to_three_material() {
        ThreeMaterial::Standard(m) => {
            assert!(approx_eq(m.color[0], 1.0, 1e-5));
            assert!(approx_eq(m.color[1], 0.76, 1e-5));
            assert!(approx_eq(m.metalness, 0.95, 1e-5));
            assert!(approx_eq(m.roughness, 0.25, 1e-5));
            assert!(approx_eq(m.opacity, 1.0, 1e-5));
            assert!(approx_eq(m.alpha_test, 0.0, 1e-5));
            assert!(approx_eq(m.emissive[0], 0.05, 1e-5));
        }
        other => panic!("expected Standard material, got {:?}", other),
    }

    // 2. Alpha-masked dielectric
    let foliage = &scene.materials[1];
    assert_eq!(foliage.alpha_mode, GltfAlphaMode::Mask);
    assert!(foliage.double_sided);
    match foliage.to_three_material() {
        ThreeMaterial::Standard(m) => {
            assert!(approx_eq(m.opacity, 0.8, 1e-5));
            assert!(approx_eq(m.alpha_test, 0.4, 1e-5));
        }
        other => panic!("expected Standard material, got {:?}", other),
    }

    // 3. Alpha-blended translucent
    let glass = &scene.materials[2];
    assert_eq!(glass.alpha_mode, GltfAlphaMode::Blend);
    match glass.to_three_material() {
        ThreeMaterial::Standard(m) => {
            assert!(approx_eq(m.opacity, 0.35, 1e-5));
            assert!(approx_eq(m.alpha_test, 0.0, 1e-5));
        }
        other => panic!("expected Standard material, got {:?}", other),
    }
}

#[test]
fn wpt_gltf_glb_malformed_magic_version_and_chunk_bounds_rejection() {
    // 1. Shorter than 12-byte header
    assert_eq!(parse_glb(&[0u8; 8]), Err(GltfError::TooShort));

    // 2. Bad magic
    let mut bad_magic = build_glb(r#"{"asset":{"version":"2.0"}}"#, None);
    bad_magic[0..4].copy_from_slice(&0xDEADBEEFu32.to_le_bytes());
    assert_eq!(parse_glb(&bad_magic), Err(GltfError::InvalidMagic(0xDEADBEEF)));

    // 3. Unsupported version (v1)
    let mut bad_ver = build_glb(r#"{"asset":{"version":"2.0"}}"#, None);
    bad_ver[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(parse_glb(&bad_ver), Err(GltfError::UnsupportedVersion(1)));

    // 4. Declared length exceeds actual slice
    let mut bad_len = build_glb(r#"{"asset":{"version":"2.0"}}"#, None);
    let actual_len = bad_len.len();
    bad_len[8..12].copy_from_slice(&((actual_len as u32) + 64).to_le_bytes());
    assert_eq!(
        parse_glb(&bad_len),
        Err(GltfError::DeclaredLengthMismatch {
            declared: actual_len + 64,
            actual: actual_len,
        })
    );

    // 5. Missing JSON chunk (first chunk is BIN instead of JSON)
    let mut wrong_chunk = build_glb(r#"{"asset":{"version":"2.0"}}"#, None);
    wrong_chunk[16..20].copy_from_slice(&CHUNK_TYPE_BIN.to_le_bytes());
    assert_eq!(parse_glb(&wrong_chunk), Err(GltfError::MissingJsonChunk));

    // 6. Chunk length overflows container
    let mut trunc_chunk = build_glb(r#"{"asset":{"version":"2.0"}}"#, None);
    trunc_chunk[12..16].copy_from_slice(&9999u32.to_le_bytes());
    assert_eq!(parse_glb(&trunc_chunk), Err(GltfError::TruncatedChunk));

    // 7. Out-of-bounds bufferView in BIN chunk
    let oob_json = r#"{
        "asset": { "version": "2.0" },
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
        "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 4096 }],
        "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }]
    }"#;
    let oob_glb = build_glb(oob_json, Some(&[0u8; 16]));
    assert_eq!(
        parse_glb(&oob_glb),
        Err(GltfError::BufferViewOutOfBounds { index: 0 })
    );
}

// ============================================================================
// 2. Three.js PBR Materials & ShadowMap2D (`threejs_materials`)
// ============================================================================

#[test]
fn wpt_threejs_pbr_ggx_schlick_fresnel_energy_conservation() {
    let f0 = [0.04, 0.04, 0.04];

    // Schlick Fresnel boundary conditions: V·H = 1 -> F0, V·H = 0 -> F90 = 1.0
    let f_normal = f_schlick(f0, 1.0, 1.0);
    let f_mid = f_schlick(f0, 1.0, 0.5);
    let f_grazing = f_schlick(f0, 1.0, 0.0);
    for ch in 0..3 {
        assert!(approx_eq(f_normal[ch], f0[ch], 1e-6));
        assert!(approx_eq(f_grazing[ch], 1.0, 1e-6));
        assert!(f_normal[ch] < f_mid[ch] && f_mid[ch] < f_grazing[ch]);
    }

    // Roughness-aware Fresnel suppresses grazing reflection for rough surfaces.
    let f_smooth_ib = f_schlick_roughness(f0, 0.0, 0.1);
    let f_rough_ib = f_schlick_roughness(f0, 0.0, 0.9);
    assert!(f_smooth_ib[0] > f_rough_ib[0]);

    // GGX NDF & Smith visibility invariants
    let d_sharp = d_ggx(0.04, 1.0);
    let d_broad = d_ggx(0.5, 1.0);
    assert!(d_sharp > d_broad && d_sharp.is_finite() && d_broad > 0.0);

    let vis_a = v_ggx_smith_correlated(0.25, 0.8, 0.5);
    let vis_b = v_ggx_smith_correlated(0.25, 0.5, 0.8);
    assert!(approx_eq(vis_a, vis_b, 1e-6), "Smith visibility must be symmetric");
    assert!(vis_a > 0.0 && vis_a.is_finite());

    // Cook-Torrance GGX BRDF: back-facing light produces zero, front-facing is finite & positive.
    let n = [0.0, 1.0, 0.0];
    let v = [0.0, 1.0, 0.0];
    let (back_spec, _) = brdf_ggx(f0, 0.4, n, v, [0.0, -1.0, 0.0]);
    assert_eq!(back_spec, [0.0, 0.0, 0.0]);

    let (front_spec, fresnel) = brdf_ggx(f0, 0.4, n, v, [0.0, 1.0, 0.0]);
    for ch in 0..3 {
        assert!(front_spec[ch] > 0.0 && front_spec[ch].is_finite());
        assert!(fresnel[ch] >= 0.0 && fresnel[ch] <= 1.0);
    }

    // Energy conservation in MeshStandardMaterial & MeshPhysicalMaterial:
    // High-metalness conductor reflects tinted albedo specularly and suppresses diffuse;
    // clearcoat layer attenuates base layer while adding a dielectric top lobe.
    let mut lights = SceneLights::new();
    lights.directional.push(DirectionalLight {
        direction: [0.0, 1.0, 0.0],
        color: [1.0, 1.0, 1.0],
        intensity: 1.0,
        shadow_map: None,
    });
    let surface = SurfaceInput {
        position: [0.0, 0.0, 0.0],
        normal: [0.0, 1.0, 0.0],
        camera_position: [0.0, 2.0, 2.0],
        ..SurfaceInput::default()
    };
    let output_cfg = RenderOutputConfig::default();

    let dielectric = MeshStandardMaterial {
        color: [0.8, 0.2, 0.1],
        roughness: 0.6,
        metalness: 0.0,
        ..MeshStandardMaterial::default()
    };
    let conductor = MeshStandardMaterial {
        color: [0.8, 0.2, 0.1],
        roughness: 0.6,
        metalness: 1.0,
        ..MeshStandardMaterial::default()
    };
    let out_d = shade_standard(&dielectric, &surface, &lights, &output_cfg);
    let out_m = shade_standard(&conductor, &surface, &lights, &output_cfg);
    // At off-specular angle with rough surface, dielectric has stronger diffuse than pure metal.
    assert!(out_d.linear_rgb[0] > out_m.linear_rgb[0]);
    assert!(out_d.linear_rgb.iter().all(|c| c.is_finite() && *c >= 0.0));
    assert!(out_m.linear_rgb.iter().all(|c| c.is_finite() && *c >= 0.0));

    let clearcoat = MeshPhysicalMaterial {
        base: dielectric,
        clearcoat: 1.0,
        clearcoat_roughness: 0.05,
        ior: 1.5,
        ..MeshPhysicalMaterial::default()
    };
    assert!(approx_eq(clearcoat.dielectric_f0()[0], 0.04, 1e-4));
    let out_cc = shade_physical(&clearcoat, &surface, &lights, &output_cfg);
    assert!(out_cc.linear_rgb.iter().all(|c| c.is_finite() && *c >= 0.0));
}

#[test]
fn wpt_threejs_shadow_map_2d_bias_and_pcf_sampling() {
    // Light directly overhead at (0, 10, 0) looking down at origin.
    let light_view = mat4_look_at([0.0, 10.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    let light_proj = mat4_ortho(-5.0, 5.0, -5.0, 5.0, 1.0, 20.0);
    let light_vp = mat4_mul(&light_proj, &light_view);

    let mut sm = ShadowMap2D::with_matrix(64, 64, light_vp);
    sm.bias = 0.005;
    sm.normal_bias = 0.02;
    sm.radius = 1.0;

    // Rasterize a 2x2 horizontal blocker quad at y = 3.0 centered at (0, 3, 0).
    let q0 = [-1.0, 3.0, -1.0];
    let q1 = [1.0, 3.0, -1.0];
    let q2 = [1.0, 3.0, 1.0];
    let q3 = [-1.0, 3.0, 1.0];
    sm.rasterize_world_triangle(q0, q1, q2);
    sm.rasterize_world_triangle(q0, q2, q3);

    // Point on ground directly underneath blocker -> fully shadowed (0.0).
    let occluded = sm.sample_world_position([0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    assert!(approx_eq(occluded, 0.0, 1e-5), "center under blocker must be shadowed, got {}", occluded);

    // Point on ground well outside blocker -> fully lit (1.0).
    let lit = sm.sample_world_position([3.5, 0.0, 3.5], [0.0, 1.0, 0.0]);
    assert!(approx_eq(lit, 1.0, 1e-5), "outside blocker must be lit, got {}", lit);

    // Point on top of the blocker itself -> bias prevents shadow acne (must be lit = 1.0).
    let self_lit = sm.sample_world_position([0.0, 3.0, 0.0], [0.0, 1.0, 0.0]);
    assert!(approx_eq(self_lit, 1.0, 1e-5), "bias must prevent shadow acne on caster, got {}", self_lit);

    // Edge of the shadow: 3x3 PCF yields partial penumbra (0.0 < vis < 1.0).
    let edge = sm.sample_world_position([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    assert!(
        edge > 0.0 && edge < 1.0,
        "PCF 3x3 at shadow boundary must produce soft penumbra, got {}",
        edge
    );

    // Out-of-frustum point defaults to lit (1.0).
    assert_eq!(sm.sample_pcf_3x3([1.5, 0.5], 0.5), 1.0);
    assert_eq!(sm.sample_world_position([50.0, 0.0, 0.0], [0.0, 1.0, 0.0]), 1.0);
}

#[test]
fn wpt_threejs_lights_and_srgb_aces_output_pipeline() {
    // Distance & spot attenuation monotonicity
    let a_near = distance_attenuation(1.0, 10.0, 2.0);
    let a_far = distance_attenuation(5.0, 10.0, 2.0);
    let a_beyond = distance_attenuation(12.0, 10.0, 2.0);
    assert!(a_near > a_far && a_far > 0.0 && approx_eq(a_beyond, 0.0, 1e-6));

    let s_center = spot_attenuation(0.5, 0.3, 1.0);
    let s_outside = spot_attenuation(0.5, 0.3, 0.0);
    assert!(approx_eq(s_center, 1.0, 1e-5));
    assert!(approx_eq(s_outside, 0.0, 1e-5));

    // sRGB <-> Linear round-trip
    let linear_in = [0.05, 0.25, 0.75];
    let srgb = linear_to_srgb(linear_in);
    let linear_rt = srgb_to_linear(srgb);
    for ch in 0..3 {
        assert!(approx_eq(linear_in[ch], linear_rt[ch], 1e-4));
    }

    // Unified shade_surface across Basic, Lambert, Phong, Standard, Physical
    let mut lights = SceneLights::new();
    lights.ambient.push(AmbientLight { color: [1.0, 1.0, 1.0], intensity: 0.1 });
    lights.hemisphere.push(HemisphereLight {
        sky_color: [0.5, 0.7, 1.0],
        ground_color: [0.2, 0.15, 0.1],
        intensity: 0.3,
        ..HemisphereLight::default()
    });
    lights.point.push(PointLight {
        position: [0.0, 3.0, 0.0],
        color: [1.0, 0.9, 0.8],
        intensity: 4.0,
        distance: 15.0,
        decay: 2.0,
        shadow_map: None,
    });
    lights.spot.push(SpotLight {
        position: [0.0, 4.0, 0.0],
        direction: [0.0, -1.0, 0.0],
        color: [0.8, 0.9, 1.0],
        intensity: 2.0,
        distance: 15.0,
        decay: 2.0,
        angle: 0.6,
        penumbra: 0.25,
        shadow_map: None,
    });

    let surface = SurfaceInput::default();
    let cfg = RenderOutputConfig {
        tone_mapping: ToneMapping::AcesFilmicToneMapping,
        exposure: 1.0,
        output_srgb: true,
    };

    let materials = [
        ThreeMaterial::Basic(MeshBasicMaterial::default()),
        ThreeMaterial::Lambert(MeshLambertMaterial::default()),
        ThreeMaterial::Phong(MeshPhongMaterial::default()),
        ThreeMaterial::Standard(MeshStandardMaterial::default()),
        ThreeMaterial::Physical(MeshPhysicalMaterial::default()),
    ];
    for mat in &materials {
        let out = shade_surface(mat, &surface, &lights, &cfg);
        assert!(!out.discarded);
        assert!(out.tone_mapped_rgb.iter().all(|&c| c.is_finite() && (0.0..=1.0).contains(&c)));
        assert!(out.display_rgb.iter().all(|&c| c.is_finite() && (0.0..=1.0).contains(&c)));
        assert_eq!(out.rgba8[3], 255);
    }

    let encoded = encode_output_rgba8([5.0, 2.0, 0.5], 0.5, ToneMapping::AcesFilmicToneMapping, 1.0, true);
    assert!(encoded[0] > encoded[1] && encoded[1] > encoded[2]);
    assert!((encoded[3] as i32 - 128).abs() <= 1);
}

// ============================================================================
// 3. Post-Processing Pipeline (`post_process`)
// ============================================================================

#[test]
fn wpt_post_process_hdr_bloom_threshold_and_kawase_blur() {
    let pipeline = PostProcessPipeline::new(PostProcessConfig {
        bloom_enabled: true,
        bloom_threshold: 1.0,
        bloom_knee: 0.2,
        bloom_intensity: 0.8,
        bloom_passes: 2,
        ..PostProcessConfig::default()
    });

    // Bright-pass threshold verification:
    // [0.2, 0.2, 0.2] is below threshold - knee (0.8) => [0, 0, 0].
    // [5.0, 2.0, 0.0] is well above threshold => positive extracted energy.
    let samples = [[0.2, 0.2, 0.2], [0.95, 0.95, 0.95], [5.0, 2.0, 0.0]];
    let bright = pipeline.extract_bright_pass(&samples);
    assert_eq!(bright[0], [0.0, 0.0, 0.0]);
    assert!(bright[1][0] > 0.0, "soft-knee must smoothly admit near-threshold brightness");
    assert!(bright[2][0] > 3.5 && bright[2][1] > 1.0);

    // Dual-pass Kawase blur: single bright HDR impulse at center of a 16x16 dark image
    // must spread finite positive bloom energy to adjacent neighbors.
    let (w, h) = (16u32, 16u32);
    let mut hdr = vec![[0.0f32; 3]; (w * h) as usize];
    hdr[(8 * w + 8) as usize] = [10.0, 6.0, 2.0];

    let bloom = pipeline.compute_bloom_buffer(w, h, &hdr);
    assert_eq!(bloom.len(), (w * h) as usize);
    assert!(bloom.iter().all(|px| px.iter().all(|&c| c.is_finite() && c >= 0.0)));

    let center_energy = bloom[(8 * w + 8) as usize][0];
    let neighbor_energy = bloom[(8 * w + 9) as usize][0];
    let far_corner = bloom[0][0];
    assert!(center_energy > neighbor_energy);
    assert!(neighbor_energy > 0.05, "Kawase blur must bleed HDR impulse into neighbors");
    assert!(neighbor_energy > far_corner);
}

#[test]
fn wpt_post_process_ssao_concavity_and_fxaa_edge_antialiasing() {
    let pipeline = PostProcessPipeline::new(PostProcessConfig {
        ssao_enabled: true,
        ssao_radius: 3,
        ssao_bias: 0.002,
        ssao_intensity: 1.0,
        ssao_max_range: 0.25,
        fxaa_enabled: true,
        ..PostProcessConfig::default()
    });

    let (w, h) = (16u32, 16u32);

    // 1. Flat depth plane -> zero concavity -> AO == 1.0 everywhere.
    let flat_depth = vec![0.5f32; (w * h) as usize];
    let ao_flat = pipeline.compute_ssao_map(w, h, &flat_depth);
    assert!(ao_flat.iter().all(|&v| approx_eq(v, 1.0, 1e-5)));

    // 2. Concave bowl (center deeper than surrounding rim) -> center AO < 1.0.
    let mut concave_depth = vec![0.35f32; (w * h) as usize];
    concave_depth[(8 * w + 8) as usize] = 0.50;
    let ao_concave = pipeline.compute_ssao_map(w, h, &concave_depth);
    let center_ao = ao_concave[(8 * w + 8) as usize];
    assert!(
        center_ao < 0.85 && center_ao >= 0.0,
        "concave depth crevice must be occluded, got AO = {}",
        center_ao
    );

    // 3. FXAA: uniform image unchanged; diagonal black/white step edge smoothed.
    let uniform = vec![[0.4f32, 0.4, 0.4]; (w * h) as usize];
    let fxaa_uniform = pipeline.apply_fxaa(w, h, &uniform);
    assert_eq!(fxaa_uniform, uniform);

    let mut diag = vec![[0.0f32; 3]; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            if x >= y {
                diag[(y * w + x) as usize] = [1.0, 1.0, 1.0];
            }
        }
    }
    let fxaa_diag = pipeline.apply_fxaa(w, h, &diag);
    assert!(fxaa_diag.iter().all(|px| px.iter().all(|&c| c.is_finite() && (0.0..=1.0).contains(&c))));
    // Pixels along the diagonal boundary should have intermediate blended luma (not strictly 0 or 1).
    let smoothed_edge_pixels = fxaa_diag
        .iter()
        .filter(|px| px[0] > 0.02 && px[0] < 0.98)
        .count();
    assert!(
        smoothed_edge_pixels > 0,
        "FXAA must blend high-contrast diagonal edge pixels"
    );
}

#[test]
fn wpt_post_process_aces_filmic_sanitization_and_full_execute() {
    // Non-finite & negative HDR channel sanitization
    assert_eq!(sanitize_hdr_channel(f32::NAN), 0.0);
    assert_eq!(sanitize_hdr_channel(f32::NEG_INFINITY), 0.0);
    assert_eq!(sanitize_hdr_channel(-5.0), 0.0);
    assert!(sanitize_hdr_channel(f32::INFINITY).is_finite());

    // ACES Filmic safe mapping: always finite and clamped to [0, 1]
    let pathological = [
        [f32::NAN, f32::INFINITY, f32::NEG_INFINITY],
        [-10.0, 0.0, 10000.0],
        [0.5, 1.5, 8.0],
    ];
    for &rgb in &pathological {
        let mapped = aces_filmic_safe(rgb, 1.0);
        for &c in &mapped {
            assert!(c.is_finite() && (0.0..=1.0).contains(&c), "invalid ACES output: {}", c);
        }
    }
    // Non-finite or negative exposure must not produce NaN.
    assert_eq!(aces_filmic_safe([1.0, 1.0, 1.0], f32::NAN), [0.0, 0.0, 0.0]);

    // End-to-end PostProcessPipeline::execute + error validation
    let pipeline = PostProcessPipeline::default();
    assert_eq!(
        pipeline.execute(0, 8, &[], None),
        Err(PostProcessError::ZeroDimensions)
    );
    assert_eq!(
        pipeline.execute(4, 4, &[[0.0; 4]; 3], None),
        Err(PostProcessError::ColorBufferLengthMismatch {
            expected: 16,
            actual: 3,
        })
    );
    assert_eq!(
        pipeline.execute(4, 4, &[[0.0; 4]; 16], Some(&[0.5; 10])),
        Err(PostProcessError::DepthBufferLengthMismatch {
            expected: 16,
            actual: 10,
        })
    );

    let (w, h) = (8u32, 8u32);
    let mut hdr = vec![[0.4, 0.3, 0.2, 0.75]; (w * h) as usize];
    hdr[0] = [f32::NAN, f32::INFINITY, -3.0, 1.0];
    hdr[(4 * w + 4) as usize] = [12.0, 8.0, 4.0, 0.5];
    let depth = vec![0.5f32; (w * h) as usize];

    let rgba8 = pipeline
        .execute(w, h, &hdr, Some(&depth))
        .expect("full post-process execute must succeed");
    assert_eq!(rgba8.len(), (w * h * 4) as usize);
    // Alpha preserved for pixel 0 (1.0 -> 255) and center pixel (0.5 -> ~128)
    assert_eq!(rgba8[3], 255);
    let center_a = rgba8[((4 * w + 4) * 4 + 3) as usize];
    assert!((center_a as i32 - 128).abs() <= 1);
}

// ============================================================================
// 4. WebGL2 Extensions (`webgl2_ext`) & Canvas3dContext (`canvas_gl_bridge`)
// ============================================================================

#[test]
fn wpt_webgl2_vao_instancing_ubo_std140_and_mip_cubemap() {
    // 1. VAO Table + InstancedDrawCall
    let mut vaos = VertexArrayTable::new();
    let vao_id = vaos.create_vertex_array();
    assert!(vaos.is_vertex_array(vao_id));
    assert!(vaos.bind_vertex_array(vao_id));
    assert_eq!(vaos.bound_id(), vao_id);

    assert!(vaos.enable_vertex_attrib_array(0));
    assert!(vaos.vertex_attrib_pointer(0, 10, 3, enums::FLOAT, false, 12, 0));
    assert!(vaos.enable_vertex_attrib_array(1));
    assert!(vaos.vertex_attrib_pointer(1, 11, 4, enums::FLOAT, false, 64, 0));
    assert!(vaos.active_mut().set_divisor(1, 2)); // advance every 2 instances

    let draw = InstancedDrawCall::arrays(0x0004, 0, 36, 4).with_base_instance(2);
    let schedule = draw.plan_all_instances(vaos.active());
    assert_eq!(schedule.len(), 4);
    // effective_instance = 2, 3, 4, 5 -> step = 1, 1, 2, 2 -> byte_offset = 64, 64, 128, 128
    assert_eq!(schedule[0][0].byte_offset, 64);
    assert_eq!(schedule[1][0].byte_offset, 64);
    assert_eq!(schedule[2][0].byte_offset, 128);
    assert_eq!(schedule[3][0].byte_offset, 128);

    // Indexed u16 read helper
    let idx_bytes: Vec<u8> = [0u16, 1, 2, 2, 3, 0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    assert_eq!(
        InstancedDrawCall::read_index(&idx_bytes, enums::UNSIGNED_SHORT, 0, 4),
        Some(3)
    );

    // Deleting bound VAO falls back to default VAO 0
    assert!(vaos.delete_vertex_array(vao_id));
    assert_eq!(vaos.bound_id(), 0);

    // 2. std140 Layout & UboBindingTable
    let mut layout = Std140Layout::new();
    assert_eq!(layout.push(Std140Type::Scalar), 0); // offset 0, cursor 4
    assert_eq!(layout.push(Std140Type::Vec3), 16); // align 16, cursor 28
    assert_eq!(layout.push(Std140Type::Scalar), 28); // fits in trailing 4 bytes!
    assert_eq!(layout.push(Std140Type::Mat4), 32); // align 16, size 64 -> cursor 96
    assert_eq!(layout.finish(), 96);

    let mut ubos = UboBindingTable::default();
    assert!(ubos.bind_buffer_base(0, 42).is_ok());
    assert!(ubos.bind_buffer_range(1, 43, 256, 96).is_ok());
    assert_eq!(ubos.bind_buffer_range(1, 43, 128, 96), Err(UboError::MisalignedOffset));
    assert_eq!(ubos.bind_buffer_range(1, 43, 256, 0), Err(UboError::InvalidSize));
    assert_eq!(ubos.bind_buffer_base(999, 43), Err(UboError::IndexOutOfRange));

    // 3. MipTexture + CubeMapTexture
    let base = MipLevel::solid(4, 4, [0.25, 0.5, 0.75, 1.0]);
    let mut mip_tex = MipTexture::new(base);
    mip_tex.generate_mipmaps();
    assert_eq!(mip_tex.level_count(), 3); // 4x4 -> 2x2 -> 1x1

    let cube = CubeMapTexture::from_solid_faces(
        4,
        [
            [1.0, 0.0, 0.0, 1.0], // +X red
            [0.0, 1.0, 0.0, 1.0], // -X green
            [0.0, 0.0, 1.0, 1.0], // +Y blue
            [1.0, 1.0, 0.0, 1.0], // -Y yellow
            [1.0, 0.0, 1.0, 1.0], // +Z magenta
            [0.0, 1.0, 1.0, 1.0], // -Z cyan
        ],
    );
    let px_pos_x = cube.sample_cubemap([1.0, 0.0, 0.0]);
    let px_neg_y = cube.sample_cubemap([0.0, -1.0, 0.0]);
    assert!(approx_eq(px_pos_x[0], 1.0, 1e-4) && approx_eq(px_pos_x[1], 0.0, 1e-4));
    assert!(approx_eq(px_neg_y[0], 1.0, 1e-4) && approx_eq(px_neg_y[1], 1.0, 1e-4));
    assert_eq!(CubeFace::from_index(0), Some(CubeFace::PositiveX));
}

#[test]
fn wpt_canvas3d_context_viewport_clear_draw_and_framebuffer_readback() {
    // 1. Canvas3dContext WebGL2 creation with DPR = 2.0
    let mut canvas = Canvas3dContext::from_context_id(
        "webgl2",
        16,
        16,
        2.0,
        Canvas3dAttributes::default(),
    )
    .expect("valid dimensions/DPR")
    .expect("webgl2 context id must be recognized");

    assert_eq!(canvas.kind(), CanvasContextKind::WebGl2);
    assert_eq!(canvas.swapchain().backing_size(), (32, 32));
    assert_eq!(canvas.display_surface_view().width, 32);
    assert_eq!(canvas.display_surface_view().height, 32);

    // Full-screen quad in NDC using identity view_proj, restricted to right-half viewport [16, 0, 16, 32].
    let verts = [
        ThreeJsVertex::new([-1.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
        ThreeJsVertex::new([1.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
        ThreeJsVertex::new([1.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        ThreeJsVertex::new([-1.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
    ];
    let indices = [[0, 1, 2], [0, 2, 3]];
    let mesh = ThreeJsMesh::new(
        &verts,
        &indices,
        ThreeMaterial::Basic(MeshBasicMaterial {
            color: [0.0, 1.0, 0.0],
            tone_mapped: false,
            ..MeshBasicMaterial::default()
        }),
    );

    let mut lights = SceneLights::new();
    let params = ThreeJsPassParams {
        view_proj: mat4_identity(),
        camera_position: [0.0, 0.0, 2.0],
        meshes: &[mesh],
        clear_color: Some([10, 20, 30, 255]),
        clear_depth: true,
        update_shadow_maps: false,
        viewport: Some([16, 0, 16, 32]),
    };

    let report = canvas
        .render_threejs_pass(&params, &mut lights)
        .expect("threejs pass must succeed");
    assert_eq!(report.draw_calls, 1);
    assert_eq!(report.triangles, 2);
    assert!(report.fragments_shaded > 0);

    // Present backbuffer to frontbuffer and verify RGBA8 readback.
    assert_eq!(canvas.present(), Ok(true));
    // Left half (outside viewport) must retain clear color [10, 20, 30, 255].
    assert_eq!(canvas.swapchain().front_pixel(4, 16), Some([10, 20, 30, 255]));
    // Right half (inside viewport) must be shaded green (G == 255, R == 0, B == 0).
    let drawn = canvas.swapchain().front_pixel(24, 16).unwrap();
    assert_eq!(drawn[0], 0);
    assert_eq!(drawn[1], 255);
    assert_eq!(drawn[2], 0);
    assert_eq!(drawn[3], 255);

    // 2. Context-loss & recovery state machine
    assert!(canvas.lose_context(ContextLossReason::GpuReset));
    assert!(canvas.is_context_lost());
    assert_eq!(canvas.present(), Err(Canvas3dError::ContextLost));
    assert_eq!(
        canvas.render_threejs_pass(&params, &mut lights),
        Err(Canvas3dError::ContextLost)
    );
    assert!(canvas.restore_context());
    assert!(!canvas.is_context_lost());

    let events = canvas.drain_events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].event_type(), "webglcontextlost");
    assert_eq!(events[1].event_type(), "webglcontextrestored");
    assert!(matches!(
        events[0],
        CanvasLifecycleEvent::ContextLost {
            reason: ContextLossReason::GpuReset,
            generation: 1
        }
    ));

    // 3. Low-level software WebGL Context viewport + scissor + clear framebuffer readback
    let mut gl = Context::new(8, 8);
    gl.viewport(0, 0, 8, 8);
    gl.clear_color([1.0, 0.0, 0.0, 1.0]);
    gl.clear(enums::COLOR_BUFFER_BIT);
    gl.enable(enums::SCISSOR_TEST, true);
    gl.scissor(4, 4, 4, 4);
    gl.clear_color([0.0, 0.0, 1.0, 1.0]);
    gl.clear(enums::COLOR_BUFFER_BIT);
    assert_eq!(gl.get_error(), enums::NO_ERROR);
    // Pixel (1, 1) outside scissor is red; pixel (5, 5) inside scissor is blue.
    assert_eq!(gl.color[1 * 8 + 1] & 0xFF, 255);
    assert_eq!((gl.color[5 * 8 + 5] >> 16) & 0xFF, 255);
}

// ============================================================================
// 5. WebGPU Compute & Render Bundles (`webgpu_compute`)
// ============================================================================

#[test]
fn wpt_webgpu_compute_workgroup_dispatch_and_storage_barriers() {
    // Reject writable storage buffer in vertex stage per WebGPU spec.
    let bad_layout = BindGroupLayout::new(
        99,
        vec![BindGroupLayoutEntry::new(
            0,
            ShaderStage::Vertex,
            BindingType::StorageBuffer { read_only: false },
        )],
    );
    assert_eq!(
        bad_layout,
        Err(WebGpuError::WritableStorageInVertexStage { binding: 0 })
    );

    // Layout A: binding 0 = uniform (read), binding 1 = storage (read_write)
    let layout_write = BindGroupLayout::new(
        1,
        vec![
            BindGroupLayoutEntry::new(0, ShaderStageFlags::COMPUTE, BindingType::UniformBuffer),
            BindGroupLayoutEntry::new(
                1,
                ShaderStageFlags::COMPUTE,
                BindingType::StorageBuffer { read_only: false },
            ),
        ],
    )
    .expect("valid write layout");

    // Layout B: binding 0 = storage (read_only)
    let layout_read = BindGroupLayout::new(
        2,
        vec![BindGroupLayoutEntry::new(
            0,
            ShaderStageFlags::COMPUTE,
            BindingType::StorageBuffer { read_only: true },
        )],
    )
    .expect("valid read layout");

    let bg_write = BindGroup::new(
        10,
        layout_write.clone(),
        vec![
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer {
                    buffer_id: 100,
                    offset: 0,
                    size: 64,
                    usage: BufferUsage::UNIFORM,
                },
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Buffer {
                    buffer_id: 200,
                    offset: 256,
                    size: 1024,
                    usage: BufferUsage::STORAGE,
                },
            },
        ],
    )
    .expect("valid write bind group");

    let bg_read = BindGroup::new(
        11,
        layout_read.clone(),
        vec![BindGroupEntry {
            binding: 0,
            resource: BindingResource::Buffer {
                buffer_id: 200,
                offset: 0,
                size: 1024,
                usage: BufferUsage::STORAGE,
            },
        }],
    )
    .expect("valid read bind group");

    let pipe_write = ComputePipeline::new(1, [8, 8, 1], vec![layout_write.clone()]).unwrap();
    let pipe_read = ComputePipeline::new(2, [64, 1, 1], vec![layout_read]).unwrap();

    let mut pass = ComputePass::new();

    // Dispatch 0: writes storage buffer 200 (no prior hazards)
    pass.set_pipeline(pipe_write.clone());
    pass.set_bind_group(0, bg_write.clone()).unwrap();
    let d0 = pass.dispatch_workgroups(4, 2, 1).unwrap();
    assert_eq!(d0.total_workgroups, 8);
    assert!(d0.barriers_emitted.is_empty());

    // Dispatch 1: reads storage buffer 200 -> emits ReadAfterWrite barrier
    pass.set_pipeline(pipe_read);
    pass.set_bind_group(0, bg_read).unwrap();
    let d1 = pass.dispatch_workgroups(2, 1, 1).unwrap();
    assert_eq!(d1.barriers_emitted.len(), 1);
    assert_eq!(d1.barriers_emitted[0].buffer_id, 200);
    assert_eq!(d1.barriers_emitted[0].kind, HazardKind::ReadAfterWrite);

    // Dispatch 2: writes storage buffer 200 -> emits WriteAfterRead barrier
    pass.set_pipeline(pipe_write.clone());
    pass.set_bind_group(0, bg_write.clone()).unwrap();
    let d2 = pass.dispatch_workgroups(1, 1, 1).unwrap();
    assert_eq!(d2.barriers_emitted.len(), 1);
    assert_eq!(d2.barriers_emitted[0].kind, HazardKind::WriteAfterRead);

    // Dispatch 3: writes storage buffer 200 again -> emits WriteAfterWrite barrier
    let d3 = pass.dispatch_workgroups(1, 1, 1).unwrap();
    assert_eq!(d3.barriers_emitted.len(), 1);
    assert_eq!(d3.barriers_emitted[0].kind, HazardKind::WriteAfterWrite);

    // Workgroup count > 65535 must be rejected
    assert_eq!(
        pass.dispatch_workgroups(MAX_COMPUTE_WORKGROUPS_PER_DIMENSION + 1, 1, 1),
        Err(WebGpuError::WorkgroupCountExceeded {
            axis: WorkgroupAxis::X,
            count: MAX_COMPUTE_WORKGROUPS_PER_DIMENSION + 1,
            max: MAX_COMPUTE_WORKGROUPS_PER_DIMENSION,
        })
    );

    // Intra-dispatch writable storage aliasing hazard must be rejected
    let alias_layout = BindGroupLayout::new(
        3,
        vec![
            BindGroupLayoutEntry::new(
                0,
                ShaderStageFlags::COMPUTE,
                BindingType::StorageBuffer { read_only: true },
            ),
            BindGroupLayoutEntry::new(
                1,
                ShaderStageFlags::COMPUTE,
                BindingType::StorageBuffer { read_only: false },
            ),
        ],
    )
    .unwrap();
    let alias_bg = BindGroup::new(
        12,
        alias_layout.clone(),
        vec![
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer {
                    buffer_id: 200,
                    offset: 0,
                    size: 256,
                    usage: BufferUsage::STORAGE,
                },
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Buffer {
                    buffer_id: 200,
                    offset: 256,
                    size: 256,
                    usage: BufferUsage::STORAGE,
                },
            },
        ],
    )
    .unwrap();
    let alias_pipe = ComputePipeline::new(3, [16, 1, 1], vec![alias_layout]).unwrap();
    pass.set_pipeline(alias_pipe);
    pass.set_bind_group(0, alias_bg).unwrap();
    assert_eq!(
        pass.dispatch_workgroups(1, 1, 1),
        Err(WebGpuError::StorageBufferAliasingHazard { buffer_id: 200 })
    );

    let summary = pass.finish();
    assert_eq!(summary.dispatches.len(), 4);
    assert_eq!(summary.barriers.len(), 3);
}

#[test]
fn wpt_webgpu_render_bundle_recording_and_canvas_bridge_dispatch() {
    let desc = RenderBundleDescriptor::single_color(
        TextureFormat::Rgba8Unorm,
        Some(TextureFormat::Depth24Plus),
    );
    let mut enc = RenderBundleEncoder::new(desc.clone()).expect("valid bundle descriptor");

    // Alignment and pipeline guards
    assert_eq!(enc.draw(3, 0), Err(WebGpuError::NoPipelineBound));
    assert_eq!(
        enc.set_vertex_buffer(0, 1, 2, None),
        Err(WebGpuError::InvalidBufferOffset {
            offset: 2,
            alignment: 4,
        })
    );
    assert_eq!(
        enc.set_bind_group(0, 5, &[128]),
        Err(WebGpuError::DynamicOffsetUnaligned {
            offset: 128,
            alignment: 256,
        })
    );

    enc.set_pipeline(7).unwrap();
    enc.set_bind_group(0, 5, &[256]).unwrap();
    enc.set_vertex_buffer(0, 1, 0, Some(512)).unwrap();
    enc.set_index_buffer(2, IndexFormat::Uint16, 0, Some(128)).unwrap();
    enc.draw_indexed_instanced(36, 4, 0, 0, 0).unwrap();
    let bundle = enc.finish();

    // Dispatch via Canvas3dContext::dispatch_webgpu_bundles
    let mut canvas = Canvas3dContext::new(
        CanvasContextKind::WebGpu,
        16,
        16,
        1.0,
        Canvas3dAttributes::default(),
    )
    .unwrap();

    let report = canvas
        .dispatch_webgpu_bundles(None, Some(&desc), &[&bundle])
        .expect("bundle dispatch must succeed");
    assert_eq!(report.bundles_executed, 1);
    assert_eq!(report.draw_calls, 1);
    assert_eq!(report.triangles_estimated, 48); // (36 / 3) * 4 instances
    assert_eq!(report.last_pipeline_id, Some(7));
}

// ============================================================================
// 6. WebXR Stereo Conformance (`webxr_stereo`)
// ============================================================================

#[test]
fn wpt_webxr_stereo_asymmetric_projection_ipd_and_reference_spaces() {
    // 1. Asymmetric left/right eye projection matrices across all Z modes
    let left_fov = XrFov::default_left_eye();
    let right_fov = XrFov::default_right_eye();

    for z_mode in [
        ProjectionZMode::StandardOpenGl,
        ProjectionZMode::StandardZeroToOne,
        ProjectionZMode::ReverseZ,
        ProjectionZMode::ReverseZInfinite,
    ] {
        let pl = left_fov.projection_matrix(0.1, 100.0, z_mode);
        let pr = right_fov.projection_matrix(0.1, 100.0, z_mode);
        assert!(pl.iter().all(|v| v.is_finite()));
        assert!(pr.iter().all(|v| v.is_finite()));
        // Off-axis horizontal skew (col 2, row 0 -> index 8) must have opposite signs for left vs right eye.
        assert!(
            pl[8] * pr[8] < 0.0,
            "left/right asymmetric frustums must skew oppositely (mode {:?}): L={}, R={}",
            z_mode,
            pl[8],
            pr[8]
        );
        // Perspective divide row (col 2, row 3 -> index 11) is -1.0 for right-handed -Z forward.
        assert!(approx_eq(pl[11], -1.0, 1e-6));
        assert!(approx_eq(pr[11], -1.0, 1e-6));
    }

    // 2. IPD eye separation & reference spaces under rotated 6-DoF head pose
    let mut session = XrSession::new(XrSessionMode::ImmersiveVr);
    session.set_ipd(0.064);
    session.set_floor_height(1.7);
    let head = XrRigidTransform::new(
        [1.0, 0.2, -2.0],
        quat_from_axis_angle([0.0, 1.0, 0.0], 0.5),
    );
    session.set_head_pose(head);

    let local_pose = session
        .get_viewer_pose(XrReferenceSpace::Local)
        .expect("active immersive VR session must yield viewer pose");
    assert_eq!(local_pose.views.len(), 2);
    assert_eq!(local_pose.views[0].eye, XrEye::Left);
    assert_eq!(local_pose.views[1].eye, XrEye::Right);

    let lp = local_pose.views[0].transform.position;
    let rp = local_pose.views[1].transform.position;
    let dx = rp[0] - lp[0];
    let dy = rp[1] - lp[1];
    let dz = rp[2] - lp[2];
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    assert!(
        approx_eq(dist, 0.064, 1e-5),
        "stereo eye separation must equal IPD (0.064 m), got {}",
        dist
    );

    // LocalFloor shifts Y upward by floor_height (1.7 m); Viewer space places viewer at identity.
    let floor_pose = session.get_viewer_pose(XrReferenceSpace::LocalFloor).unwrap();
    assert!(approx_eq(floor_pose.transform.position[1], 1.9, 1e-5));
    let viewer_pose = session.get_viewer_pose(XrReferenceSpace::Viewer).unwrap();
    assert!(approx_eq(viewer_pose.transform.position[0], 0.0, 1e-5));
    assert!(approx_eq(viewer_pose.transform.position[1], 0.0, 1e-5));
    assert!(approx_eq(viewer_pose.transform.position[2], 0.0, 1e-5));

    // 3. Stereo pair rendering through Canvas3dContext with fixed foveation
    let mut canvas = Canvas3dContext::new(
        CanvasContextKind::WebXr,
        32,
        16,
        1.0,
        Canvas3dAttributes::default(),
    )
    .unwrap();
    session.set_head_pose(XrRigidTransform::identity());

    let verts = [
        ThreeJsVertex::new([-0.5, -0.5, -2.0], [0.0, 0.0, 1.0]),
        ThreeJsVertex::new([0.5, -0.5, -2.0], [0.0, 0.0, 1.0]),
        ThreeJsVertex::new([0.0, 0.5, -2.0], [0.0, 0.0, 1.0]),
    ];
    let indices = [[0, 1, 2]];
    let mesh = ThreeJsMesh::new(
        &verts,
        &indices,
        ThreeMaterial::Basic(MeshBasicMaterial {
            color: [0.9, 0.4, 0.2],
            ..MeshBasicMaterial::default()
        }),
    );
    let mut lights = SceneLights::new();

    let stereo_report = canvas
        .render_webxr_stereo_pair(
            &mut session,
            16.67,
            XrReferenceSpace::Local,
            FoveationConfig::default(),
            4,
            &[mesh],
            &mut lights,
            Some([0, 0, 0, 255]),
        )
        .expect("WebXR stereo pair render must succeed");
    assert_eq!(stereo_report.views_rendered, 2);
    assert!(stereo_report.left_viewport.is_some());
    assert!(stereo_report.right_viewport.is_some());
    assert!(stereo_report.fragments_shaded > 0);
}

#[test]
fn wpt_webxr_nan_clamped_pose_resilience_and_foveation_grid() {
    // NaN, infinite, and zero quaternions safely clamp to unit identity [0, 0, 0, 1].
    let identity_q = [0.0, 0.0, 0.0, 1.0];
    assert_eq!(quat_normalize([f32::NAN, 0.0, 0.0, 1.0]), identity_q);
    assert_eq!(quat_normalize([f32::INFINITY, 1.0, 0.0, 0.0]), identity_q);
    assert_eq!(quat_normalize([0.0, 0.0, 0.0, 0.0]), identity_q);
    assert_eq!(quat_from_axis_angle([0.0, 0.0, 0.0], 1.0), identity_q);
    assert_eq!(quat_from_axis_angle([f32::NAN, 1.0, 0.0], 1.0), identity_q);

    // SLERP with NaN t clamps to 0.0 (start orientation) and stays unit-length.
    let q_a = quat_from_axis_angle([0.0, 1.0, 0.0], 0.2);
    let q_b = quat_from_axis_angle([0.0, 1.0, 0.0], 1.2);
    let q_nan = quat_slerp(q_a, q_b, f32::NAN);
    assert!(q_nan.iter().all(|v| v.is_finite()));
    for i in 0..4 {
        assert!(approx_eq(q_nan[i], q_a[i], 1e-5));
    }

    // XrRigidTransform with NaN orientation falls back to identity rotation & finite matrix.
    let pose_nan_q = XrRigidTransform::new([1.0, 2.0, -3.0], [f32::NAN, f32::NEG_INFINITY, 0.0, 0.0]);
    assert_eq!(pose_nan_q.orientation, identity_q);
    let mat = pose_nan_q.to_matrix();
    assert!(mat.iter().all(|v| v.is_finite()));
    let v_out = xr_mat4_mul_vec4(&mat, [0.0, 0.0, 0.0, 1.0]);
    assert!(approx_eq(v_out[0], 1.0, 1e-5));
    assert!(approx_eq(v_out[1], 2.0, 1e-5));
    assert!(approx_eq(v_out[2], -3.0, 1e-5));

    // Exact rigid inverse round-trip: T * T^-1 == identity.
    let t = XrRigidTransform::new(
        [2.5, -1.0, 4.0],
        quat_from_axis_angle([1.0, 2.0, 3.0], 0.9),
    );
    let roundtrip = t.compose(&t.inverse());
    assert!(approx_eq(roundtrip.position[0], 0.0, 1e-4));
    assert!(approx_eq(roundtrip.position[1], 0.0, 1e-4));
    assert!(approx_eq(roundtrip.position[2], 0.0, 1e-4));
    assert!(approx_eq(roundtrip.orientation[3].abs(), 1.0, 1e-4));

    // IPD clamping resilience in XrSession ([0.04, 0.09] m)
    let mut session = XrSession::new(XrSessionMode::ImmersiveVr);
    session.set_ipd(0.001);
    assert!(approx_eq(session.render_state.ipd, 0.04, 1e-6));
    session.set_ipd(0.50);
    assert!(approx_eq(session.render_state.ipd, 0.09, 1e-6));

    // FoveationGrid tier distribution & gaze recentering
    let mut grid = FoveationGrid::generate(64, 64, 8, FoveationConfig::default());
    assert_eq!(grid.tier_at_pixel(32, 32), Some(FoveationTier::Full));
    let cost = grid.estimated_shading_cost_ratio();
    assert!(cost > 0.0 && cost <= 1.0);
    grid.recenter([0.1, 0.1]);
    assert_eq!(grid.tier_at_pixel(6, 6), Some(FoveationTier::Full));
}
