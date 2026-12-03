# Wave 11 Lane 1 — Kaleidoscope Three.js Shader/Material & Shadow-Map Engine

- **Date**: 2026-12-02
- **Branch**: `next-wave/w11-l1-threejs-shaders`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Scope**: `crates/sex-gl/`, `docs/handoff/ledger/2026-12-02-w11-l1-threejs-shaders.md`

## Summary

Implemented `#![no_std]` + `alloc` Three.js-compatible material shaders, light rigs, 3x3 PCF shadow mapping, and linear/sRGB + ACES Filmic tone mapping in `crates/sex-gl/src/threejs_materials.rs` and re-exported the full API from `crates/sex-gl/src/lib.rs`:

1. **Three.js Materials (`ThreeMaterial`, `shade_surface`)**:
   - `MeshBasicMaterial`: unlit color with opacity, `alpha_test` discard, AO intensity, and `tone_mapped` toggle.
   - `MeshLambertMaterial`: energy-conserving Lambertian diffuse BRDF (`c_diff / PI`), indirect ambient/hemisphere diffuse, emissive, and AO.
   - `MeshPhongMaterial`: Blinn-Phong specular (`brdf_blinn_phong`, `specular`, `shininess`) combined with Lambertian diffuse.
   - `MeshStandardMaterial`: Cook-Torrance GGX metallic/roughness PBR (`d_ggx`, `v_ggx_smith_correlated`, `f_schlick`, `f_schlick_roughness` IBL, roughness clamped to `>= 0.04`).
   - `MeshPhysicalMaterial`: extends `MeshStandardMaterial` with dielectric `ior`, `specular_intensity`, `specular_color`, and an energy-conserving dual-lobe **clearcoat** layer (`clearcoat`, `clearcoat_roughness`, optional `clearcoat_normal`).
2. **Three.js Lights (`SceneLights`)**:
   - `AmbientLight`, `HemisphereLight` (sky/ground normal blend), `DirectionalLight`, `PointLight` (inverse-square `distance_attenuation` + smooth cutoff), and `SpotLight` (`spot_attenuation` cone/penumbra smoothstep + distance attenuation).
3. **PCF 3x3 Shadow-Map Engine (`ShadowMap2D`)**:
   - 2D depth buffer with `mat4_look_at` / `mat4_ortho` / `mat4_mul` projection helpers, world-space triangle depth rasterizer (`rasterize_world_triangle`), `bias` + `normal_bias`, out-of-frustum guard, and 9-tap `sample_pcf_3x3` / `sample_world_position`.
4. **Linear/sRGB & ACES Filmic Tone Mapping**:
   - Exact IEC 61966-2-1 `srgb_to_linear` / `linear_to_srgb`, `ToneMapping` (`NoToneMapping`, `LinearToneMapping`, `ReinhardToneMapping`, Three.js Stephen Hill RRT+ODT `AcesFilmicToneMapping`), and `encode_output_rgba8` / `pack_rgba8_u32`.

## Verification

- `cargo test --locked -p sex-gl`: **52 passed, 0 failed**
  - `src/lib.rs` unit tests: **35 passed, 0 failed** (12 new `threejs_materials::tests::*` tests)
  - `tests/render.rs`: **15 passed, 0 failed**
  - `tests/shaders.rs`: **2 passed, 0 failed**
