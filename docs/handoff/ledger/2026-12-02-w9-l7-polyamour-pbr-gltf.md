# Wave 9, Lane 7 — Polyamour Blender-Class PBR, Skeletal Armature & glTF 2.0

- **Branch**: `next-wave/w9-l7-polyamour-pbr-gltf`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Write Scope**: `apps/polyamour/src/{pbr.rs,armature.rs,gltf_io.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w9-l7-polyamour-pbr-gltf.md`

## Summary of Changes

1. **Cook-Torrance GGX PBR & ACES Filmic (`apps/polyamour/src/pbr.rs`)**:
   - Implemented pure-Rust metallic-roughness PBR evaluation (`PbrMaterial { base_color, metallic, roughness, emissive, ao }`):
     - Trowbridge-Reitz GGX normal distribution (`D_GGX`), Smith Schlick-GGX geometry shadowing/masking (`G_Smith`, `G_SchlickGGX`), and Fresnel-Schlick reflectance (`F_Schlick`, `F_Schlick_roughness`).
     - Direct directional and inverse-square point light evaluators (`evaluate_direct_light`, `evaluate_point_light`), hemisphere/IBL diffuse+specular ambient approximation (`evaluate_ibl_ambient`, `HemisphereEnv`) modulated by AO, and combined `evaluate_pbr`.
     - Tangent-space normal perturbation (`perturb_normal`, `decode_normal_map`) using orthonormal TBN basis and configurable strength.
     - ACES Filmic tone mapping (`aces_filmic`, `aces_filmic_rgb`), IEC 61966-2-1 sRGB encode/decode (`linear_to_srgb`, `srgb_to_linear`), and `tonemap_and_encode_srgb` + `srgb_to_u32`.
   - Added 6 host unit tests verifying GGX roughness/peak behavior, Smith bounds/monotonicity, Fresnel endpoints, metallic vs dielectric + AO/emissive shading, tangent-space normal perturbation, and ACES + sRGB round-trip accuracy.

2. **Skeletal Armature & Linear-Blend Skinning (`apps/polyamour/src/armature.rs`)**:
   - Implemented glTF-compatible (`[x, y, z, w]` quaternions, column-major `[[f32; 4]; 4]` matrices) skeletal hierarchy (`Skeleton`, `Bone { name, parent, rest_pos, rest_rot, inv_bind_mat }`, `BonePose`).
   - Added cycle-safe hierarchical forward kinematics (`Skeleton::evaluate_pose`), inverse bind matrix computation, and final skinning palette generation (`Skeleton::skinning_matrices`).
   - Implemented shortest-path quaternion SLERP (`quat_slerp`) and keyframe channel evaluators (`RotationChannel`, `TranslationChannel`, `AnimationClip`).
   - Implemented linear-blend vertex skinning (`skin_vertices` over `SkinVertex`) supporting up to 4 bone weights per vertex with automatic weight normalization and zero-weight passthrough.
   - Added 4 host unit tests verifying rest-pose identity skinning, hierarchical 2-joint FK rotation, antipodal shortest-path SLERP midpoints/clamping, and 4-bone normalized LBS deformation.

3. **glTF 2.0 (`.gltf` / `.glb`) Mesh & Material Interchange (`apps/polyamour/src/gltf_io.rs`)**:
   - Implemented a zero-external-crate `.glb` binary container reader/writer (`GLB_MAGIC = 0x46546C67`, `GLB_VERSION = 2`, 4-byte space-padded `JSON` chunk + 4-byte zero-padded `BIN\0` chunk) with an embedded recursive-descent JSON parser.
   - Exports and imports indexed triangle meshes (`POSITION` with spec-required `min`/`max`, optional `NORMAL`, and `INDICES` supporting `UNSIGNED_BYTE`, `UNSIGNED_SHORT`, and `UNSIGNED_INT` on import for Blender/Three.js compatibility) plus `pbrMetallicRoughness` + `emissiveFactor` materials with `PbrMaterial` conversion helpers.
   - Added 4 host unit tests verifying GLB header/chunk alignment, exact bit-for-bit mesh + PBR material round-trip, Blender/Three.js `UNSIGNED_SHORT` index import compatibility, and corrupt input rejection.

4. **Module Wiring (`apps/polyamour/src/lib.rs`)**:
   - Exported `pub mod armature;`, `pub mod gltf_io;`, and `pub mod pbr;`.

## Verification Results

- `cargo test --locked --release -p polyamour --lib`: **PASS** (211 passed, 0 failed, 1 ignored — 0 compiler warnings in `polyamour`, +14 new tests across `pbr`, `armature`, and `gltf_io`).
