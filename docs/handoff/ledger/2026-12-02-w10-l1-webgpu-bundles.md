# Wave 10 Lane 1 — Kaleidoscope WebGPU Compute & Render-Bundle Engine

- **Date**: 2026-12-02
- **Branch**: `next-wave/w10-l1-webgpu-bundles`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Scope**: `crates/sex-gl/`

## Summary

Added `#![no_std]` + `alloc` WebGPU-spec compute and render-bundle engine primitives in `crates/sex-gl/src/webgpu_compute.rs` and re-exported them from `crates/sex-gl/src/lib.rs`:

1. **`BindGroupLayout` & `BindGroup` (`BindingType`, `BindingResource`, `ShaderStage`, `ShaderStageFlags`, `BufferUsage`)**:
   - Resource types: `UniformBuffer`, `StorageBuffer { read_only }`, `Texture2D`, and `Sampler`.
   - Strict layout & binding validation: duplicate binding rejection, non-empty `ShaderStage::{Vertex, Fragment, Compute}` visibility, WebGPU §6.2.1 prohibition of writable storage buffers in `Vertex` stage, exact 1-to-1 layout/entry matching, buffer usage flags (`UNIFORM` / `STORAGE`), 256-byte offset alignment, 4-byte storage size alignment, `min_binding_size` / max binding size bounds, and per-stage visibility verification (`validate_stage_access`).
2. **`ComputePass`, `ComputePipeline` & `BarrierTracker`**:
   - `dispatch_workgroups(x, y, z)` enforces active pipeline, required bind groups and layout compatibility, and per-axis workgroup bounds (`<= 65535`, with zero-dimension dispatches validated as no-ops).
   - `BarrierTracker` rejects intra-dispatch writable storage-buffer aliasing hazards (within or across bind groups) and tracks inter-dispatch `ReadAfterWrite` (RAW), `WriteAfterRead` (WAR), and `WriteAfterWrite` (WAW) memory barriers.
3. **`RenderBundleEncoder` -> immutable `RenderBundle` (`RenderBundleCommand`, `RenderBundleDescriptor`, `RenderBundleSink`, `execute_render_bundles`)**:
   - Pre-validates and encodes `SetPipeline`, `SetBindGroup` (with 256-byte aligned dynamic offsets), `SetVertexBuffer` (4-byte aligned), `SetIndexBuffer` (`Uint16` / `Uint32` aligned), `Draw`, `DrawIndexed`, `DrawInstanced`, and `DrawIndexedInstanced`.
   - `finish()` seals commands into an immutable `RenderBundle` (`Box<[RenderBundleCommand]>`) replayable across frames/passes with attachment-descriptor compatibility checks and isolated per-bundle replay lifecycle (`begin_bundle` / `execute` / `end_bundle`).

## Verification

- `cargo test --locked -p sex-gl`: **40 passed, 0 failed**
  - `src/lib.rs` unit tests: **23 passed, 0 failed** (13 `webgl2_ext` + 10 new `webgpu_compute` tests)
  - `tests/render.rs`: **15 passed, 0 failed**
  - `tests/shaders.rs`: **2 passed, 0 failed**
