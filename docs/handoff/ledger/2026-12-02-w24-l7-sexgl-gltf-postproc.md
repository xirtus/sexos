# Wave 24 Lane 7 — SexGL Web glTF 2.0 Loader & HDR Post-Processing Pipeline

- **Date**: 2026-12-02
- **Branch**: `next-wave/w24-l7-sexgl-gltf-postproc`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Scope**: `crates/sex-gl/`

## Summary

Added two `#![no_std]` + `alloc` modules to `crates/sex-gl` and re-exported them in `crates/sex-gl/src/lib.rs`:

1. **Zero-dep glTF 2.0 `.glb` Loader & Scene Builder (`crates/sex-gl/src/gltf_loader_web.rs`)**:
   - `parse_glb` validates the 12-byte `glTF` v2 header (`magic`, `version == 2`, total length) and `JSON` / `BIN` chunk headers with overflow-safe bounds checks and a depth-guarded internal `#![no_std]` JSON parser.
   - Extracts `GltfWebScene`, `GltfMesh` / `GltfPrimitive` (`POSITION`, `NORMAL` with flat-normal fallback, `TEXCOORD_0`, and `u8`/`u16`/`u32` `indices`), `GltfPbrMaterial` (mapping directly to `ThreeMaterial::Standard`), `GltfNode` TRS hierarchy with cycle validation and `compute_world_matrices()`, `GltfSkin` (`joints` + `inverseBindMatrices`), and `GltfAnimChannel` (linear / step / quaternion slerp + `apply_animation()`).
   - `GltfWebScene::build_threejs_renderables()` emits `ThreeJsMesh`-ready geometry and materials for `Canvas3dContext::render_threejs_pass`.
2. **Pure-Rust HDR Post-Processing Stack (`crates/sex-gl/src/post_process.rs`)**:
   - `PostProcessPipeline` and `PostProcessConfig` implementing:
     - **SSAO**: 8-direction opposing horizon-pair depth concavity kernel (`compute_ssao_map`) that darkens concave depth corners while leaving flat and linearly slanted planes unoccluded.
     - **Bloom**: soft-knee HDR bright-pass extraction + dual-pass Kawase 5-tap downsample / 8-tap tent upsample pyramid and additive HDR combine.
     - **ACES Filmic + sRGB**: finite-clamped `aces_filmic_safe` (sanitizing `NaN` / `±inf` / negative radiance) + IEC 61966-2-1 linear-to-sRGB encode.
     - **FXAA 3.11-style AA**: perceptual luma contrast detection, Sobel H/V edge orientation, edge span walk, and subpixel blend into RGBA8 (`execute`, `execute_into_swapchain`).

## Verification

- `cargo test --locked -p sex-gl`: **74 passed, 0 failed, 0 new warnings**
  - `src/lib.rs` unit tests: **57 passed, 0 failed** (including 3 new `gltf_loader_web` tests + 4 new `post_process` tests)
  - `tests/render.rs`: **15 passed, 0 failed**
  - `tests/shaders.rs`: **2 passed, 0 failed**
