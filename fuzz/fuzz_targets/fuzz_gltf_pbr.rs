// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use polyamour::gltf_io::{export_glb, import_glb, GltfDocument, GltfMaterial, GltfMesh};
use polyamour::pbr::{
    aces_filmic, evaluate_ibl_ambient, evaluate_pbr, linear_to_srgb, D_GGX, DirectionalLight,
    F_Schlick, G_Smith, HemisphereEnv, PbrMaterial,
};
use sex_gl::enums::{BYTE, FLOAT, HALF_FLOAT, INT, SHORT, UNSIGNED_BYTE, UNSIGNED_INT, UNSIGNED_SHORT};
use sex_gl::webgl2_ext::{
    InstancedDrawCall, Std140Layout, Std140Type, UboBindingTable, UboError, VertexArrayTable,
};
use sex_gl::MAX_ATTRIBS;

const MAX_INPUT_LEN: usize = 8192;

const DATA_TYPES: [u32; 8] = [
    BYTE,
    UNSIGNED_BYTE,
    SHORT,
    UNSIGNED_SHORT,
    INT,
    UNSIGNED_INT,
    FLOAT,
    HALF_FLOAT,
];

fn read_u16_le(data: &[u8], offset: usize) -> u16 {
    let b0 = data.get(offset).copied().unwrap_or(0);
    let b1 = data.get(offset + 1).copied().unwrap_or(0);
    u16::from_le_bytes([b0, b1])
}

fn read_u32_le(data: &[u8], offset: usize) -> u32 {
    let mut buf = [0u8; 4];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(offset + i).copied().unwrap_or(0);
    }
    u32::from_le_bytes(buf)
}

fn read_f32_le(data: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes(read_u32_le(data, offset).to_le_bytes())
}

fn finite_f32(data: &[u8], offset: usize, scale: f32) -> f32 {
    let raw = i16::from_le_bytes([
        data.get(offset).copied().unwrap_or(0),
        data.get(offset + 1).copied().unwrap_or(0),
    ]);
    (raw as f32 / 32768.0) * scale
}

fn fuzz_gltf_glb(data: &[u8]) {
    // 1. Direct untrusted/corrupted .glb binary container import: must never panic,
    //    and any Ok document must have bounded vertex/index counts relative to input.
    if let Ok(doc) = import_glb(data) {
        for mesh in &doc.meshes {
            assert!(
                mesh.positions.len() <= data.len(),
                "parsed vertex count {} exceeds input size {}",
                mesh.positions.len(),
                data.len()
            );
            assert!(
                mesh.normals.len() <= data.len(),
                "parsed normal count {} exceeds input size {}",
                mesh.normals.len(),
                data.len()
            );
            assert!(
                mesh.indices.len() <= data.len().max(mesh.positions.len()),
                "parsed index count {} exceeds input size {}",
                mesh.indices.len(),
                data.len()
            );
        }
        // Re-exporting a parsed doc with consistent normals must also never panic.
        if doc
            .meshes
            .iter()
            .all(|m| m.normals.is_empty() || m.normals.len() == m.positions.len())
        {
            if let Ok(reexported) = export_glb(&doc) {
                let _ = import_glb(&reexported);
            }
        }
    }

    // 2. Synthesize a valid GltfDocument from fuzz bytes, export to .glb, import back,
    //    verify exact vertex/index bounds and round-trip invariants, then corrupt bytes.
    let vert_count = (usize::from(data[0]) % 12).max(3);
    let mut positions = Vec::with_capacity(vert_count);
    let mut normals = Vec::with_capacity(vert_count);
    for v in 0..vert_count {
        let base = (v * 6) % data.len();
        positions.push([
            finite_f32(data, base, 10.0),
            finite_f32(data, base + 2, 10.0),
            finite_f32(data, base + 4, 10.0),
        ]);
        normals.push([0.0, 1.0, 0.0]);
    }
    let tri_count = (usize::from(data.get(1).copied().unwrap_or(1)) % 8).max(1);
    let mut indices = Vec::with_capacity(tri_count * 3);
    for t in 0..(tri_count * 3) {
        let idx = usize::from(data.get(2 + (t % data.len())).copied().unwrap_or(0)) % vert_count;
        indices.push(idx as u32);
    }

    let doc = GltfDocument {
        meshes: vec![GltfMesh {
            name: String::from("FuzzMesh"),
            positions,
            normals,
            indices,
            material_index: Some(0),
        }],
        materials: vec![GltfMaterial {
            name: String::from("FuzzMat"),
            base_color: [
                (data[0] as f32) / 255.0,
                (data.get(1).copied().unwrap_or(128) as f32) / 255.0,
                (data.get(2).copied().unwrap_or(64) as f32) / 255.0,
                1.0,
            ],
            metallic: (data.get(3).copied().unwrap_or(0) as f32) / 255.0,
            roughness: (data.get(4).copied().unwrap_or(128) as f32) / 255.0,
            emissive: [0.0, 0.0, 0.0],
        }],
    };

    if let Ok(glb) = export_glb(&doc) {
        let imported = import_glb(&glb).expect("freshly exported GLB must import cleanly");
        assert_eq!(imported.meshes.len(), 1);
        let mesh = &imported.meshes[0];
        assert_eq!(mesh.positions.len(), vert_count);
        assert_eq!(mesh.normals.len(), vert_count);
        assert_eq!(mesh.indices.len(), tri_count * 3);
        for &idx in &mesh.indices {
            assert!(
                (idx as usize) < mesh.positions.len(),
                "imported index {idx} out of bounds for {} vertices",
                mesh.positions.len()
            );
        }

        // Mutate a byte or truncate the exported GLB to exercise error paths.
        let mut mutated = glb.clone();
        let pos = usize::from(read_u16_le(data, 5)) % mutated.len();
        mutated[pos] ^= data.get(7).copied().unwrap_or(0xFF).max(1);
        let _ = import_glb(&mutated);

        let cut = usize::from(read_u16_le(data, 8)) % glb.len();
        let _ = import_glb(&glb[..cut]);
    }
}

fn fuzz_pbr(data: &[u8]) {
    for chunk in data.chunks(24).take(16) {
        let b = |i: usize| chunk.get(i).copied().unwrap_or(0);

        // 1. Finite but extreme/out-of-range roughness & metallic (negative, 0, >1, huge).
        let roughness = match b(0) % 6 {
            0 => 0.0,
            1 => -10.0,
            2 => 10.0,
            3 => 1e-9,
            4 => 1.0,
            _ => finite_f32(chunk, 1, 5.0),
        };
        let metallic = match b(3) % 5 {
            0 => 0.0,
            1 => 1.0,
            2 => -5.0,
            3 => 5.0,
            _ => finite_f32(chunk, 4, 4.0),
        };

        let mat = PbrMaterial {
            base_color: [
                finite_f32(chunk, 6, 2.0).abs(),
                finite_f32(chunk, 8, 2.0).abs(),
                finite_f32(chunk, 10, 2.0).abs(),
            ],
            metallic,
            roughness,
            emissive: [
                finite_f32(chunk, 12, 2.0).max(0.0),
                finite_f32(chunk, 14, 2.0).max(0.0),
                finite_f32(chunk, 16, 2.0).max(0.0),
            ],
            ao: finite_f32(chunk, 18, 2.0),
        };

        let normal = [
            finite_f32(chunk, 1, 2.0),
            finite_f32(chunk, 3, 2.0),
            finite_f32(chunk, 5, 2.0),
        ];
        let view_dir = [
            finite_f32(chunk, 7, 2.0),
            finite_f32(chunk, 9, 2.0),
            finite_f32(chunk, 11, 2.0),
        ];
        let lights = [DirectionalLight {
            direction: [
                finite_f32(chunk, 13, 2.0),
                finite_f32(chunk, 15, 2.0),
                finite_f32(chunk, 17, 2.0),
            ],
            color: [1.0, 0.95, 0.9],
            intensity: finite_f32(chunk, 19, 10.0).abs(),
        }];
        let env = HemisphereEnv {
            sky_color: [0.5, 0.7, 1.0],
            ground_color: [0.2, 0.15, 0.1],
            intensity: finite_f32(chunk, 21, 4.0).abs(),
        };

        let out = evaluate_pbr(&mat, normal, view_dir, &lights, &env);
        for ch in out {
            assert!(
                ch.is_finite(),
                "evaluate_pbr produced non-finite channel {out:?} for mat={mat:?}"
            );
        }

        for ch in out {
            let mapped = aces_filmic(ch);
            assert!(mapped.is_finite() && (0.0..=1.0).contains(&mapped));
            let srgb = linear_to_srgb(mapped);
            assert!(srgb.is_finite() && (0.0..=1.0).contains(&srgb));
        }

        let d = D_GGX(finite_f32(chunk, 2, 2.0), roughness);
        let g = G_Smith(
            finite_f32(chunk, 4, 2.0),
            finite_f32(chunk, 6, 2.0),
            roughness,
        );
        let f = F_Schlick(finite_f32(chunk, 8, 2.0), mat.f0());
        assert!(d.is_finite() && d >= 0.0);
        assert!(g.is_finite() && (0.0..=1.0001).contains(&g));
        for ch in f {
            assert!(ch.is_finite());
        }
        let ibl = evaluate_ibl_ambient(&mat, normal, view_dir, &env);
        for ch in ibl {
            assert!(ch.is_finite());
        }

        // 2. Arbitrary raw bit-pattern f32s (including NaN/Inf/subnormals): must never panic.
        let wild_mat = PbrMaterial {
            base_color: [read_f32_le(chunk, 0), read_f32_le(chunk, 4), read_f32_le(chunk, 8)],
            metallic: read_f32_le(chunk, 12),
            roughness: read_f32_le(chunk, 16),
            emissive: [read_f32_le(chunk, 20), 0.0, 0.0],
            ao: read_f32_le(chunk, 0),
        };
        let _ = evaluate_pbr(&wild_mat, normal, view_dir, &lights, &env);
    }
}

fn fuzz_webgl2_tables(data: &[u8]) {
    let mut vao_table = VertexArrayTable::new();
    let max_bindings = usize::from(data[0] % 32).max(1);
    let alignment = match data.get(1).copied().unwrap_or(0) % 4 {
        0 => 16,
        1 => 64,
        2 => 256,
        _ => 0, // tests clamping to >= 1
    };
    let mut ubo_table = UboBindingTable::with_alignment(max_bindings, alignment);
    assert!(ubo_table.offset_alignment() >= 1);

    let mut layout = Std140Layout::new();

    for chunk in data.chunks(10).take(32) {
        let b = |i: usize| chunk.get(i).copied().unwrap_or(0);
        match b(0) % 10 {
            0 => {
                let id = vao_table.create_vertex_array();
                assert!(vao_table.is_vertex_array(id));
                assert!(vao_table.bind_vertex_array(id));
                assert_eq!(vao_table.bound_id(), id);
            }
            1 => {
                let id = u32::from(b(1) % 16);
                let ok = vao_table.create_vertex_array_with_id(id);
                assert_eq!(ok, id != 0);
            }
            2 => {
                let id = u32::from(b(1) % 16);
                let _ = vao_table.bind_vertex_array(id);
                if id == 0 {
                    assert_eq!(vao_table.bound_id(), 0);
                }
            }
            3 => {
                let id = u32::from(b(1) % 16);
                let was_bound = vao_table.bound_id() == id;
                let removed = vao_table.delete_vertex_array(id);
                if id == 0 {
                    assert!(!removed);
                } else if removed && was_bound {
                    assert_eq!(vao_table.bound_id(), 0);
                }
            }
            4 => {
                let idx = u32::from(b(1) % 20);
                let ok = if (b(2) & 1) != 0 {
                    vao_table.enable_vertex_attrib_array(idx)
                } else {
                    vao_table.disable_vertex_attrib_array(idx)
                };
                assert_eq!(ok, (idx as usize) < MAX_ATTRIBS);
            }
            5 => {
                let idx = u32::from(b(1) % 20);
                let size = b(2) % 6;
                let ty = DATA_TYPES[usize::from(b(3)) % DATA_TYPES.len()];
                let stride = u32::from(b(4)) * 4;
                let offset = u32::from(b(5)) * 4;
                let ok = if (b(6) & 1) != 0 {
                    vao_table.vertex_attrib_pointer(
                        idx,
                        u32::from(b(7)),
                        size,
                        ty,
                        (b(8) & 1) != 0,
                        stride,
                        offset,
                    )
                } else {
                    vao_table.vertex_attrib_ipointer(idx, u32::from(b(7)), size, ty, stride, offset)
                };
                assert_eq!(ok, (idx as usize) < MAX_ATTRIBS && (1..=4).contains(&size));
                let _ = vao_table.active_mut().set_divisor(idx, u32::from(b(9) % 4));
            }
            6 => {
                let draw = InstancedDrawCall::arrays(
                    0x0004,
                    u32::from(b(1)),
                    u32::from(b(2) % 32),
                    u32::from(b(3) % 8),
                );
                let schedule = draw.plan_all_instances(vao_table.active());
                assert_eq!(schedule.len(), draw.instance_count as usize);
            }
            7 => {
                let slot = u32::from(b(1) % 40);
                let buf_id = u32::from(b(2) % 8);
                let res = ubo_table.bind_buffer_base(slot, buf_id);
                if (slot as usize) >= ubo_table.max_bindings() {
                    assert_eq!(res, Err(UboError::IndexOutOfRange));
                } else {
                    assert!(res.is_ok());
                    if buf_id == 0 {
                        assert!(ubo_table.get(slot).is_none());
                    } else {
                        assert_eq!(ubo_table.get(slot).unwrap().buffer_id, buf_id);
                    }
                }
            }
            8 => {
                let slot = u32::from(b(1) % 40);
                let buf_id = u32::from(b(2) % 8);
                let off = usize::from(b(3)) * usize::from((b(4) % 4).max(1));
                let sz = usize::from(b(5));
                let res = ubo_table.bind_buffer_range(slot, buf_id, off, sz);
                if (slot as usize) >= ubo_table.max_bindings() {
                    assert_eq!(res, Err(UboError::IndexOutOfRange));
                } else if buf_id != 0 && off % ubo_table.offset_alignment() != 0 {
                    assert_eq!(res, Err(UboError::MisalignedOffset));
                } else if buf_id != 0 && sz == 0 {
                    assert_eq!(res, Err(UboError::InvalidSize));
                } else {
                    assert!(res.is_ok());
                    let _ = ubo_table.resolve_slice(slot, data);
                }
            }
            _ => {
                let prog = u32::from(b(1) % 4);
                let blk = u32::from(b(2) % 4);
                let pt = u32::from(b(3) % 40);
                let _ = ubo_table.set_block_binding(prog, blk, pt);
                let _ = ubo_table.get_block_binding(prog, blk);
                ubo_table.unbind_buffer(u32::from(b(4) % 8));

                let ty = match b(5) % 8 {
                    0 => Std140Type::Scalar,
                    1 => Std140Type::Vec2,
                    2 => Std140Type::Vec3,
                    3 => Std140Type::Vec4,
                    4 => Std140Type::Mat2,
                    5 => Std140Type::Mat3,
                    6 => Std140Type::Mat4,
                    _ => Std140Type::Array {
                        elem_size: usize::from(b(6) % 32).max(4),
                        len: usize::from(b(7) % 8).max(1),
                    },
                };
                let off = layout.push(ty);
                assert_eq!(off % ty.base_alignment(), 0);
                assert_eq!(layout.finish() % 16, 0);
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    fuzz_gltf_glb(data);
    fuzz_pbr(data);
    fuzz_webgl2_tables(data);
});
