# Wave 33 Lane 7 — Three.js / Babylon.js 3D Scene Graph, Frustum Culling, Instancing, PBR Light Packer & Skeletal Skinning

- **Date:** 2026-12-03
- **Lane:** W33-L7
- **Branch:** `next-wave/w33-l7-threejs-webgpu-bridge`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`

## Summary

Implemented `crates/sex-gl/src/threejs_scene_graph.rs` (2,472 lines, pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external crate dependencies) providing a Three.js / Babylon.js-compatible 3D scene runtime targeting both WebGL2 (`OpenGl` `[-1, 1]` clip Z) and WebGPU (`WebGpu` `[0, 1]` clip Z). Per integration guardrails, `crates/sex-gl/src/lib.rs` was **not** modified and is ready for zero-conflict wiring (`pub mod threejs_scene_graph;`).

## Architecture & Implemented Subsystems

| Subsystem | Key Types / Functions | Highlights |
|---|---|---|
| **Pure `no_std` Math** | `Vec3`, `Vec4`, `Quat`, `Mat4`, `sqrt_f32`, `sin_cos_f32`, `tan_f32` | Zero `std` float calls; column-major `Mat4` (TRS composition, full 4×4 adjugate inverse, right-handed `look_at`, GL/WebGPU perspective & orthographic projections). |
| **Transform Hierarchy** | `SceneGraph`, `SceneNode`, `NodeId`, `Transform3D`, `SceneError` | Iterative dirty-flag world-matrix propagation (`update_world_matrices`), subtree visibility inheritance, and self/ancestor cycle rejection (`SceneError::CycleDetected`). |
| **Camera & 6-Plane Frustum Culling** | `Camera`, `Projection`, `DepthRange`, `Frustum`, `Plane`, `Aabb`, `BoundingSphere`, `DrawItem`, `DrawQueue` | Gribb-Hartmann 6 normalized frustum planes (`P * V`) for both OpenGL and WebGPU clip spaces, `intersects_sphere`, p-vertex `intersects_aabb`, Arvo affine AABB transform, front-to-back opaque + back-to-front transparent `DrawQueue`. |
| **Instanced Mesh Batcher** | `InstancedMesh`, `InstanceData`, `InstanceBuffer` | Per-instance world AABB frustum culling + flat std140/WGSL packing (20 `f32` / 80 bytes = 5 × `vec4<f32>` per visible instance: `Mat4` + RGBA color). |
| **PBR Light Packer & 4-Cascade CSM** | `PbrLightList`, `PbrLight`, `PbrLightKind`, `PackedLightBuffer`, `CsmCascade`, `compute_csm_splits` | Packs active `Directional`, `Point`, and `Spot` lights into 16-byte aligned std140 GPU buffers (32-byte header + 64 bytes/light) and computes 4 monotonic Zhang practical-split-scheme shadow cascades with tight light-space orthographic matrices. |
| **Skeletal Skinning & Morph Targets** | `Skeleton`, `Bone`, `compute_skin_matrices`, `pack_skin_matrices_std140`, `skin_vertex`, `MorphTarget`, `blend_morph_targets` | Computes `world_bone * inverse_bind_matrix` joint palette, 4-bone LBS vertex skinning, and validated weighted morph target position + re-normalized normal blending. |

## Verification

1. Standalone strict test build & run (`-D warnings`):
```bash
rustc --edition=2021 --test -D warnings crates/sex-gl/src/threejs_scene_graph.rs -o /tmp/w33_l7_test && /tmp/w33_l7_test
```
- **Warnings:** 0
- **Tests:** 12 passed, 0 failed, 0 ignored (0.00s)
  - `test_parent_child_world_matrix_propagation_and_dirty_flags`
  - `test_scene_graph_cycle_rejection`
  - `test_perspective_frustum_culling_spheres_and_aabbs`
  - `test_orthographic_and_webgpu_depth_range_frustum`
  - `test_draw_queue_sorting_opaque_front_to_back_and_transparent_back_to_front`
  - `test_instanced_mesh_frustum_culling_and_std140_packing`
  - `test_pbr_light_std140_packing`
  - `test_csm_shadow_split_monotonicity_and_containment`
  - `test_skeletal_skinning_palette_and_vertex_lbs`
  - `test_morph_target_blending_positions_normals_and_validation`
  - `test_mat4_inverse_and_quat_rotation_precision`
  - `test_visibility_inheritance_culls_entire_subtree`

2. Pure `#![no_std]` submodule compile check (`-D warnings`):
```bash
printf '#![no_std]\nextern crate alloc;\n#[path = "%s/crates/sex-gl/src/threejs_scene_graph.rs"]\npub mod threejs_scene_graph;\n' "$(pwd)" > /tmp/w33_l7_nostd_check.rs
rustc --edition=2021 --crate-type=lib -D warnings /tmp/w33_l7_nostd_check.rs -o /tmp/libw33_l7_nostd_check.rlib
```
- **Warnings:** 0, exit code 0.

## Files Touched

- `crates/sex-gl/src/threejs_scene_graph.rs` (created — 2,472 lines)
- `docs/handoff/ledger/2026-12-03-w33-l7-threejs-webgpu-bridge.md` (created)
- `crates/sex-gl/src/lib.rs` (untouched per integration guardrail)
