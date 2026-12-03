# Wave 9 Lane 2 — Kaleidoscope WebGL2 & Three.js Core Primitives

- **Date**: 2026-12-02
- **Branch**: `next-wave/w9-l2-webgl2-threejs`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope**: `crates/sex-gl/`

## Summary

Added `#![no_std]` + `alloc` WebGL2 / Three.js core state and sampling primitives in `crates/sex-gl/src/webgl2_ext.rs` and re-exported them from `crates/sex-gl/src/lib.rs`:

1. **VAO (`VertexArrayTable`, `VertexArrayObject`, `VertexAttribBinding`)**:
   - Full VAO lifecycle (`create_vertex_array`, `delete_vertex_array`, `bind_vertex_array`, default VAO `0` fallback), per-attribute bindings (`size`, `data_type`, `normalized`, `stride`, `offset`, `divisor`, `integer`), `element_array_buffer` binding, and buffer deletion cleanup (`unbind_buffer`).
2. **Instanced Draw Planner (`InstancedDrawCall`, `InstancedDrawKind`, `InstanceAttribOffset`)**:
   - Plans `drawArraysInstanced` and `drawElementsInstanced` (with optional `base_instance`), computing per-instance attribute byte offsets for `divisor > 0` (`offset + (instance_id / divisor) * effective_stride`) and element index reads (`UNSIGNED_BYTE`, `UNSIGNED_SHORT`, `UNSIGNED_INT`).
3. **Uniform Buffer Objects (`UboBindingTable`, `UboBinding`, `Std140Layout`, `Std140Type`)**:
   - Indexed binding points (`bind_buffer_base`, `bind_buffer_range` with offset alignment & size validation, `set_block_binding` / `get_block_binding`, `resolve_slice`) and GLSL `std140` block layout calculator.
4. **Mipmap Chain Generator & Trilinear + CubeMap Sampler (`MipLevel`, `MipTexture`, `CubeFace`, `CubeMapTexture`)**:
   - 2x2 box-filter mipmap chain generation down to `1x1` (including NPOT textures), `Repeat` / `ClampToEdge` / `MirroredRepeat` wrap modes, nearest/bilinear/trilinear LOD sampling, and 6-face cube-map direction lookup (`sample_cubemap`, `sample_cubemap_lod`) for Three.js skyboxes & IBL/PMREM.

## Verification

- `cargo test --locked -p sex-gl`: **30 passed, 0 failed**
  - `src/lib.rs` unit tests: **13 passed, 0 failed**
  - `tests/render.rs`: **15 passed, 0 failed**
  - `tests/shaders.rs`: **2 passed, 0 failed**
